//! Lossless glTF rewrites and opt-in triangle simplification.

mod asset;
mod mesh;
mod references;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tinker_core::{Access, Change, Changes, Command, Ctx, Effect, Error, Meta, Registry, Render};

use self::asset::Asset;
use self::mesh::{Budget, Geometry};
use crate::model::Model;

pub(crate) fn register(registry: &mut Registry) {
    registry.add(GltfPrune);
    registry.add(GltfSimplify);
}

struct GltfPrune;
struct GltfSimplify;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
struct PruneInput {
    /// The glTF or GLB asset to optimize.
    path: PathBuf,
    /// Create a separate, self-contained GLB file.
    #[arg(long)]
    output: Option<PathBuf>,
}

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
struct SimplifyInput {
    /// The glTF or GLB asset to simplify.
    path: PathBuf,
    /// Target triangle count across the model's mesh definitions.
    #[arg(long)]
    triangles: Option<u64>,
    /// Maximum geometric error relative to each primitive's position extent (0–1).
    #[arg(long)]
    error: Option<f32>,
    /// Generate a separate GLB at this triangle target. Repeat for multiple levels.
    #[arg(long, value_name = "TRIANGLES")]
    #[serde(default)]
    lod: Vec<u64>,
    /// Create a separate, self-contained GLB file for the primary result.
    #[arg(long)]
    output: Option<PathBuf>,
    /// Allow changes to mesh topology. Without this flag, preview the output.
    #[arg(long)]
    #[serde(default)]
    allow_unsafe: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Output {
    results: Vec<Rewrite>,
    #[serde(skip)]
    changes: Changes,
    #[serde(skip)]
    preview: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Rewrite {
    path: String,
    changed: bool,
    triangles_before: u64,
    triangles_after: u64,
    target_triangles: Option<u64>,
    target_met: Option<bool>,
    max_relative_error: Option<f32>,
    objects_removed: usize,
    duplicates_merged: usize,
    primitives_reordered: usize,
    primitives_simplified: usize,
}

impl Render for Output {
    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        for result in &self.results {
            writeln!(
                out,
                "{}: {} -> {} triangles",
                result.path, result.triangles_before, result.triangles_after
            )?;
            if let Some(target_met) = result.target_met {
                let status = if target_met { "met" } else { "could not reach" };
                writeln!(
                    out,
                    "  {status} the {}-triangle target",
                    result.target_triangles.unwrap_or_default()
                )?;
            }
            if let Some(error) = result.max_relative_error {
                writeln!(out, "  maximum relative error {error:.6}")?;
            }
            if result.changed {
                writeln!(
                    out,
                    "  removed {} unused objects, merged {} duplicates, reordered {} primitives, simplified {} primitives",
                    result.objects_removed,
                    result.duplicates_merged,
                    result.primitives_reordered,
                    result.primitives_simplified
                )?;
            } else {
                writeln!(out, "  no changes")?;
            }
        }
        Ok(())
    }

    fn changes(&self) -> Option<&Changes> {
        (!self.changes.0.is_empty()).then_some(&self.changes)
    }

    fn force_preview(&self) -> bool {
        self.preview
    }
}

impl Command for GltfPrune {
    type Input = PruneInput;
    type Output = Output;

    const META: Meta = Meta {
        path: &["gltf", "prune"],
        summary: "Prune unused glTF data, merge duplicates and reorder indexed triangles",
        toolset: None,
        effect: Effect::Writes { destructive: false },
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &[
            "gltf prune scene.glb --dry-run",
            "gltf prune scene.gltf --output optimized.glb",
        ],
    };

    fn run(&self, ctx: &Ctx, input: PruneInput) -> Result<Output, Error> {
        let target = destination(ctx, &input.path, input.output.as_deref())?;
        let model = load(ctx, &input.path)?;
        let (result, change) = plan(ctx, &model, target, None)?;
        Ok(Output {
            results: vec![result],
            changes: Changes(change.into_iter().collect()),
            preview: false,
        })
    }
}

impl Command for GltfSimplify {
    type Input = SimplifyInput;
    type Output = Output;

    const META: Meta = Meta {
        path: &["gltf", "simplify"],
        summary: "Reduce glTF triangles to a target or error bound and generate LODs",
        toolset: None,
        effect: Effect::Writes { destructive: true },
        idempotent: false,
        programs: &[],
        version: 1,
        examples: &[
            "gltf simplify scene.glb --triangles 1000",
            "gltf simplify scene.gltf --error 0.01 --allow-unsafe",
            "gltf simplify scene.glb --lod 1000 --lod 500 --allow-unsafe",
        ],
    };

    fn run(&self, ctx: &Ctx, input: SimplifyInput) -> Result<Output, Error> {
        let targets = simplify_targets(ctx, &input)?;
        let model = load(ctx, &input.path)?;
        let mut output = Output {
            results: Vec::new(),
            changes: Changes::default(),
            // Mutant (`mutant_gltf_unsafe_by_default`): silently apply topology changes.
            preview: !input.allow_unsafe && !cfg!(mutant = "mutant_gltf_unsafe_by_default"),
        };
        for (target, budget) in targets {
            let (result, change) = plan(ctx, &model, target, Some(budget))?;
            output.results.push(result);
            output.changes.0.extend(change);
        }
        // Keep the original mesh available until all separate assets have been written.
        output
            .changes
            .0
            .sort_by_key(|change| matches!(change, Change::ReplaceIfUnchanged { .. }));
        Ok(output)
    }
}

struct Destination {
    path: PathBuf,
    create: bool,
}

fn simplify_targets(ctx: &Ctx, input: &SimplifyInput) -> Result<Vec<(Destination, Budget)>, Error> {
    let primary = input.triangles.is_some()
        || (input.error.is_some() && (input.lod.is_empty() || input.output.is_some()));
    if !primary && input.lod.is_empty() {
        return Err(Error::Usage("specify --triangles, --error or --lod".into()));
    }
    if !primary && input.output.is_some() {
        return Err(Error::Usage(
            "--output requires --triangles or --error".into(),
        ));
    }
    if input.triangles == Some(0) || input.lod.contains(&0) {
        return Err(Error::Usage("triangle targets must be positive".into()));
    }
    let error = input.error.unwrap_or(1.0);
    if !(0.0..=1.0).contains(&error) {
        return Err(Error::Usage(
            "maximum relative error must be between 0 and 1".into(),
        ));
    }
    let mut plans = Vec::new();
    let mut paths = BTreeSet::new();
    if primary {
        let target = destination(ctx, &input.path, input.output.as_deref())?;
        paths.insert(target.path.clone());
        plans.push((
            target,
            Budget {
                triangles: input.triangles,
                error,
            },
        ));
    }
    let stem = input
        .path
        .file_stem()
        .ok_or_else(|| Error::Usage("expected a glTF asset filename".into()))?;
    // Mutant (`mutant_gltf_first_lod_only`): ignore all but the first LOD request.
    let count = if cfg!(mutant = "mutant_gltf_first_lod_only") {
        1
    } else {
        input.lod.len()
    };
    for &triangles in input.lod.iter().take(count) {
        let mut name = stem.to_owned();
        name.push(format!(".lod-{triangles}.glb"));
        let output = input.path.with_file_name(name);
        let target = destination(ctx, &input.path, Some(&output))?;
        if !paths.insert(target.path.clone()) {
            return Err(Error::Usage(format!(
                "duplicate glTF output path {}",
                target.path.display()
            )));
        }
        plans.push((
            target,
            Budget {
                triangles: Some(triangles),
                error,
            },
        ));
    }
    Ok(plans)
}

fn destination(ctx: &Ctx, source: &Path, output: Option<&Path>) -> Result<Destination, Error> {
    let target = output.unwrap_or(source);
    let resolved = ctx.resolve(target, Access::Write)?;
    let root = ctx.resolve(Path::new("."), Access::Read)?;
    let path = resolved
        .strip_prefix(root)
        .map_err(|_| Error::Usage(format!("{} is outside the workspace", target.display())))?
        .to_owned();
    if output.is_some() {
        if !target
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("glb"))
        {
            return Err(Error::Usage(
                "separate glTF output files must have the .glb extension".into(),
            ));
        }
        if ctx.resolve(source, Access::Read)? == resolved {
            return Err(Error::Usage(
                "separate glTF output must differ from the input path".into(),
            ));
        }
        if resolved.exists() {
            return Err(Error::Usage(format!(
                "glTF output {} already exists",
                target.display()
            )));
        }
    }
    Ok(Destination {
        path,
        create: output.is_some(),
    })
}

fn load(ctx: &Ctx, path: &Path) -> Result<Model, Error> {
    let model = Model::load(ctx, path)?;
    if !model.extra_glb_chunks.is_empty() {
        return Err(Error::Usage(
            "cannot rewrite a GLB with application-specific chunks".into(),
        ));
    }
    references::ensure_supported(&model.json)?;
    Ok(model)
}

fn plan(
    ctx: &Ctx,
    model: &Model,
    target: Destination,
    budget: Option<Budget>,
) -> Result<(Rewrite, Option<Change>), Error> {
    let data_bytes = model.buffers.iter().map(Vec::len).sum::<usize>();
    let estimate = (data_bytes as u64)
        .saturating_mul(12)
        .saturating_add(model.original.len() as u64);
    let (geometry, removed, merged, bytes) = ctx.cpu(estimate, || {
        let mut asset = Asset::new(model);
        let mut geometry = mesh::rewrite(&mut asset, ctx, budget)?;
        let changed = geometry.reordered > 0 || geometry.simplified > 0;
        // Mutant (`mutant_gltf_no_dedup`): do not merge identical accessors or materials.
        let merged = if budget.is_none() && !cfg!(mutant = "mutant_gltf_no_dedup") {
            asset.dedup(ctx)?
        } else {
            0
        };
        // Mutant (`mutant_gltf_no_prune`): keep every unreferenced object.
        let removed = if (budget.is_none() || changed) && !cfg!(mutant = "mutant_gltf_no_prune") {
            references::prune(&mut asset.root, budget.is_some())?
        } else {
            0
        };
        let (unused_buffers, uncovered_bytes) = if budget.is_none() {
            asset.unused_buffer_data()?
        } else {
            (0, false)
        };
        geometry.after = mesh::triangle_count(&asset.root)?;
        let bytes = if target.create || changed || merged > 0 || removed > 0 || uncovered_bytes {
            Some(asset.finish(ctx, target.create || model.is_glb, target.create)?)
        } else {
            None
        };
        Ok::<_, Error>((geometry, removed + unused_buffers, merged, bytes))
    })??;
    let Geometry {
        before,
        after,
        reordered,
        simplified,
        error,
    } = geometry;
    let triangles = budget.and_then(|budget| budget.triangles);
    let result = Rewrite {
        path: ctx.relative(&target.path),
        changed: bytes.is_some(),
        triangles_before: before,
        triangles_after: after,
        target_triangles: triangles,
        target_met: triangles.map(|target| after <= target),
        max_relative_error: budget.map(|_| error),
        objects_removed: removed.saturating_sub(merged),
        duplicates_merged: merged,
        primitives_reordered: reordered,
        primitives_simplified: simplified,
    };
    let change = bytes.map(|bytes| {
        if target.create {
            Change::Create {
                path: target.path,
                bytes,
            }
        } else {
            Change::ReplaceIfUnchanged {
                path: target.path,
                expected: model.original.clone().into(),
                bytes,
            }
        }
    });
    Ok((result, change))
}

//! Lossless proposals shared by the optimizer and aggregate image checks.

mod containers;
mod metadata;
#[cfg(test)]
mod tests;

use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;

use base64::{Engine as _, engine::general_purpose::STANDARD_NO_PAD};
use image::metadata::{Cicp, Orientation};
use image::{ColorType, GenericImageView, ImageFormat};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tinker_core::{
    Applicability, Change, Changes, Command, Ctx, Effect, Error, Fix, Meta, Render, Report, Scope,
    Severity, Status,
};

use self::containers::Encoding;
use crate::{finding, raster};

pub(crate) struct ImageOptimize;

#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct Output {
    files: Vec<FileSavings>,
    bytes_saved: u64,
    #[serde(flatten)]
    report: Report,
    #[serde(skip)]
    changes: Changes,
}

#[derive(Debug, Serialize, JsonSchema)]
struct FileSavings {
    path: String,
    before: u64,
    after: u64,
    bytes_saved: u64,
}

impl Render for Output {
    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        self.report.render(out)?;
        for file in &self.files {
            writeln!(
                out,
                "{}: {} -> {} bytes (saved {})",
                file.path, file.before, file.after, file.bytes_saved
            )?;
        }
        writeln!(
            out,
            "{} bytes saved across {} files.",
            self.bytes_saved,
            self.files.len()
        )
    }

    fn status(&self) -> Status {
        self.report.status()
    }

    fn report(&self) -> Option<&Report> {
        Some(&self.report)
    }

    fn changes(&self) -> Option<&Changes> {
        (!self.changes.0.is_empty()).then_some(&self.changes)
    }
}

impl Command for ImageOptimize {
    type Input = Scope;
    type Output = Output;

    const META: Meta = Meta {
        path: &["image", "optimize"],
        summary: "Optimize PNG, JPEG and WebP images without changing their appearance",
        toolset: None,
        effect: Effect::Writes { destructive: false },
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &["image optimize --dry-run", "image optimize assets/icon.png"],
    };

    fn run(&self, ctx: &Ctx, input: Scope) -> Result<Output, Error> {
        let mut output = Output {
            files: Vec::new(),
            bytes_saved: 0,
            report: Report::default(),
            changes: Changes::default(),
        };
        for path in ctx.walk(&input.paths, &[])? {
            if !raster::supported(&path) {
                continue;
            }
            ctx.execution().check()?;
            let name = ctx.relative(&path);
            let prepared = raster::read_bytes(ctx, &path).and_then(|bytes| {
                let visual = raster::inspect(ctx, &bytes, |raster| Visual::capture(&raster))?;
                Ok((bytes, visual))
            });
            let (original, visual) = match prepared {
                Ok(prepared) => prepared,
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(error) => {
                    output.report.diagnostics.push(finding(
                        &name,
                        Severity::Error,
                        "image/decode",
                        error.to_string(),
                    ));
                    continue;
                }
            };
            if let Some(optimized) = optimize(ctx, &original, &visual)? {
                let saved = savings(name, &original, &optimized);
                // Mutant (`mutant_image_optimizer_wrong_savings`): omit each file from the total.
                if !cfg!(mutant = "mutant_image_optimizer_wrong_savings") {
                    output.bytes_saved += saved.bytes_saved;
                }
                output.files.push(saved);
                output.changes.0.push(change(&path, original, optimized));
            }
        }
        Ok(output)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Visual {
    format: ImageFormat,
    orientation: Orientation,
    profile: Option<blake3::Hash>,
    color_space: Cicp,
    dimensions: (u32, u32),
    color_type: ColorType,
    pixels: blake3::Hash,
}

impl Visual {
    pub(crate) fn capture(raster: &raster::Raster) -> Self {
        Self {
            format: raster.format,
            orientation: raster.orientation,
            profile: raster.icc.as_deref().map(blake3::hash),
            color_space: raster.pixels.color_space(),
            dimensions: raster.pixels.dimensions(),
            color_type: raster.pixels.color(),
            pixels: blake3::hash(raster.pixels.as_bytes()),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Cached {
    result: Option<String>,
}

pub(crate) fn optimize(
    ctx: &Ctx,
    original: &[u8],
    visual: &Visual,
) -> Result<Option<Vec<u8>>, Error> {
    let digest = blake3::hash(original).to_hex();
    let key = ctx.cache_key(ImageOptimize::META, &digest.as_str(), &[] as &[&Path])?;
    // Mutant (`mutant_image_optimization_cache_bypassed`): recompute a content cache hit.
    let cached = if cfg!(mutant = "mutant_image_optimization_cache_bypassed") {
        None
    } else {
        ctx.cache_get::<Cached>(key).ok().flatten()
    };
    if cached
        .as_ref()
        .is_some_and(|cached| cached.result.is_none())
    {
        return Ok(None);
    }
    // Budget the verification decoder and the extra encoded buffers during recompression.
    let memory = raster::working_bytes(visual.dimensions, original.len())
        .saturating_add((original.len() as u64).saturating_mul(2))
        .saturating_add(16 * 1024 * 1024);
    let (optimized, update_cache) = ctx.cpu(memory, || encode(original, visual, cached))?;
    ctx.execution().check()?;
    if update_cache && !cfg!(mutant = "mutant_image_optimization_cache_bypassed") {
        // Storage failures leave the verified result usable in a read-only workspace.
        let _ = ctx.cache_store(
            key,
            &Cached {
                result: optimized
                    .as_deref()
                    .map(|bytes| STANDARD_NO_PAD.encode(bytes)),
            },
        );
    }
    Ok(optimized)
}

fn encode(original: &[u8], visual: &Visual, cached: Option<Cached>) -> (Option<Vec<u8>>, bool) {
    let Some(encoding) = Encoding::parse(original, visual.format) else {
        return (None, false);
    };
    if let Some(cached) = cached
        && let Some(encoded) = cached.result
        && encoded.len() <= original.len().div_ceil(3) * 4
        && let Ok(bytes) = STANDARD_NO_PAD.decode(encoded)
        && bytes.len() < original.len()
        && encoding.accepts_cached(&bytes)
        && preserves_visual(&bytes, visual)
    {
        return (Some(bytes), false);
    }
    let optimized = encoding
        .encode()
        .filter(|bytes| bytes.len() < original.len() && preserves_visual(bytes, visual));
    (optimized, true)
}

fn preserves_visual(bytes: &[u8], expected: &Visual) -> bool {
    raster::decode(bytes).is_ok_and(|raster| Visual::capture(&raster) == *expected)
}

fn savings(path: String, original: &[u8], optimized: &[u8]) -> FileSavings {
    let before = original.len() as u64;
    let after = optimized.len() as u64;
    FileSavings {
        path,
        before,
        after,
        bytes_saved: before - after,
    }
}

fn change(path: &Path, original: Vec<u8>, optimized: Vec<u8>) -> Change {
    Change::ReplaceIfUnchanged {
        path: path.into(),
        expected: Arc::from(original),
        bytes: optimized,
    }
}

pub(crate) fn finding_for(
    ctx: &Ctx,
    path: &Path,
    original: Vec<u8>,
    visual: &Visual,
) -> Result<Option<tinker_core::Diagnostic>, Error> {
    let Some(bytes) = optimize(ctx, &original, visual)? else {
        return Ok(None);
    };
    let name = ctx.relative(path);
    let saved = original.len() - bytes.len();
    let mut finding = finding(
        &name,
        Severity::Warning,
        "image/unoptimized",
        format!("lossless optimization can save {saved} bytes"),
    );
    // Mutant (`mutant_image_optimizer_no_aggregate_fix`): report the opportunity without a fix.
    if !cfg!(mutant = "mutant_image_optimizer_no_aggregate_fix") {
        finding.fix = Some(Fix {
            applicability: Applicability::Safe,
            changes: Changes(vec![change(path, original, bytes)]),
        });
    }
    Ok(Some(finding))
}

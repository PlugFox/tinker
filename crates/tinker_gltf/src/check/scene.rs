//! Geometry and draw budgets for the active scene and its MSFT_lod alternatives.

use std::collections::BTreeMap;

use gltf::Semantic;
use serde_json::Value;
use tinker_core::{Ctx, Error, Severity};

use super::{Budget, Findings, Profile, geometry, index};
use crate::model::Model;

pub(super) fn check(
    ctx: &Ctx,
    model: &Model,
    profile: &Profile,
    name: Option<&str>,
    lods: &BTreeMap<usize, &Budget>,
    findings: &mut Findings<'_>,
) -> Result<(), Error> {
    let scene = model
        .document
        .default_scene()
        .or_else(|| model.document.scenes().next());
    let Some(scene) = scene else {
        return Ok(());
    };
    check_roots(&scene, profile, findings);
    let budget = Budget {
        max_vertices: profile.max_vertices,
        max_triangles: profile.max_triangles,
        max_draw_calls: profile.max_draw_calls,
    };
    let pointer = format!("/scenes/{}", scene.index());
    if budget.has_limit() {
        let (counts, _) = count(ctx, model, &scene, 0)?;
        budget.check(counts, &pointer, name, None, findings);
    }
    for (&level, budget) in lods {
        if budget.has_limit() {
            let (counts, present) = count(ctx, model, &scene, level)?;
            if present {
                budget.check(counts, &pointer, name, Some(level), findings);
            }
        }
    }
    Ok(())
}

fn check_roots(scene: &gltf::Scene<'_>, profile: &Profile, findings: &mut Findings<'_>) {
    if !profile.require_y_up && !profile.require_unit_root_scale {
        return;
    }
    // glTF's world axes and units are fixed. A profile can also constrain the
    // authored root transform, without inferring the orientation of the mesh.
    let tolerance = 1e-5_f32;
    for node in scene.nodes() {
        let matrix = node.transform().matrix();
        let scale: [f32; 3] = std::array::from_fn(|i| {
            let [x, y, z, _] = matrix[i];
            x.hypot(y).hypot(z)
        });
        let pointer = format!("/nodes/{}", node.index());
        // Mutant (`mutant_gltf_root_transform_ignored`): skip the requested root transform policy.
        if cfg!(mutant = "mutant_gltf_root_transform_ignored") {
            continue;
        }
        if profile.require_unit_root_scale
            && !scale.iter().all(|length| (length - 1.0).abs() <= tolerance)
        {
            findings.pointer(
                pointer.clone(),
                Severity::Error,
                "root-scale",
                format!(
                    "root transform scale is {:.4}, {:.4}, {:.4}, expected unit scale",
                    scale[0], scale[1], scale[2]
                ),
            );
        }
        if profile.require_y_up {
            let [x, y, z, _] = matrix[1];
            let length = scale[1];
            if !(y > 0.0 && length.is_finite() && x.hypot(z) <= length * tolerance) {
                findings.pointer(
                    pointer,
                    Severity::Error,
                    "up-axis",
                    "root transform does not align local +Y with glTF world +Y".into(),
                );
            }
        }
    }
}

#[derive(Default)]
struct Counts {
    vertices: u64,
    triangles: u64,
    draws: u64,
}

fn count(
    ctx: &Ctx,
    model: &Model,
    scene: &gltf::Scene<'_>,
    level: usize,
) -> Result<(Counts, bool), Error> {
    let nodes: Vec<_> = model.document.nodes().collect();
    let mut visited = vec![false; nodes.len()];
    let mut pending: Vec<_> = scene.nodes().map(|node| node.index()).collect();
    let mut totals = Counts::default();
    let mut present = level == 0;
    while let Some(root) = pending.pop() {
        ctx.execution().check()?;
        let alternatives = lod_ids(&model.json["nodes"][root])
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        present |= level <= alternatives.len();
        // Mutant (`mutant_gltf_lod_ignored`): count the highest detail for every LOD.
        let selected = if cfg!(mutant = "mutant_gltf_lod_ignored") || level == 0 {
            root
        } else {
            alternatives
                .get(
                    level
                        .saturating_sub(1)
                        .min(alternatives.len().saturating_sub(1)),
                )
                .and_then(index)
                .filter(|&index| index < nodes.len())
                .unwrap_or(root)
        };
        if std::mem::replace(&mut visited[selected], true) {
            continue;
        }
        let node = &nodes[selected];
        pending.extend(node.children().map(|child| child.index()));
        let Some(mesh) = node.mesh() else {
            continue;
        };
        let instances = instances(model, selected);
        for primitive in mesh.primitives() {
            let vertices = primitive
                .get(&Semantic::Positions)
                .map_or(0, |accessor| accessor.count());
            let elements = primitive
                .indices()
                .map_or(vertices, |accessor| accessor.count());
            let triangles = geometry::triangle_count(primitive.mode(), elements);
            totals.vertices = totals
                .vertices
                .saturating_add((vertices as u64).saturating_mul(instances));
            totals.triangles = totals
                .triangles
                .saturating_add((triangles as u64).saturating_mul(instances));
            totals.draws = totals.draws.saturating_add(1);
        }
    }
    Ok((totals, present))
}

fn instances(model: &Model, node: usize) -> u64 {
    model.json["nodes"][node]["extensions"]["EXT_mesh_gpu_instancing"]["attributes"]
        .as_object()
        .and_then(|attributes| attributes.values().next())
        .and_then(index)
        .and_then(|index| model.json["accessors"][index]["count"].as_u64())
        .unwrap_or(1)
}

pub(super) fn lod_ids(value: &Value) -> &Value {
    &value["extensions"]["MSFT_lod"]["ids"]
}

impl Budget {
    fn has_limit(&self) -> bool {
        self.max_vertices.is_some() || self.max_triangles.is_some() || self.max_draw_calls.is_some()
    }

    fn check(
        &self,
        counts: Counts,
        pointer: &str,
        name: Option<&str>,
        level: Option<usize>,
        findings: &mut Findings<'_>,
    ) {
        let detail = level.map_or_else(|| "active scene".into(), |level| format!("LOD {level}"));
        for (code, singular, plural, actual, limit) in [
            (
                "vertices",
                "vertex",
                "vertices",
                counts.vertices,
                self.max_vertices,
            ),
            (
                "triangles",
                "triangle",
                "triangles",
                counts.triangles,
                self.max_triangles,
            ),
            (
                "draw-calls",
                "draw call",
                "draw calls",
                counts.draws,
                self.max_draw_calls,
            ),
        ] {
            // Mutant (`mutant_gltf_model_budget_ignored`): skip configured scene budgets.
            if !cfg!(mutant = "mutant_gltf_model_budget_ignored")
                && let Some(limit) = limit.filter(|&limit| actual > limit)
            {
                let metric = if actual == 1 { singular } else { plural };
                findings.pointer(
                    pointer.into(),
                    Severity::Error,
                    &format!("budget-{code}"),
                    format!("{detail} uses {actual} {metric}, exceeding the limit of {limit} for profile `{}`", name.unwrap_or_default()),
                );
            }
        }
    }
}

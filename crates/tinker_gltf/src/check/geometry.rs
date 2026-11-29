//! Primitive quality and skinned vertex policies.

use std::collections::BTreeSet;

use gltf::{Semantic, mesh::Mode};
use serde_json::Value;
use tinker_core::{Ctx, Error, Severity};

use super::{Findings, Profile, index, indices, scene, usage, values};
use crate::model::Model;

pub(super) fn check(
    ctx: &Ctx,
    model: &Model,
    profile: &Profile,
    findings: &mut Findings<'_>,
) -> Result<(), Error> {
    let skinned: BTreeSet<_> = values(&model.json["nodes"])
        .filter(|node| index(&node["skin"]).is_some())
        .filter_map(|node| index(&node["mesh"]))
        .collect();
    for mesh in model.document.meshes() {
        let joint_limit = profile
            .max_joints_per_vertex
            .filter(|_| skinned.contains(&mesh.index()));
        for primitive in mesh.primitives() {
            ctx.execution().check()?;
            let mesh_index = mesh.index();
            let primitive_index = primitive.index();
            let pointer = format!("/meshes/{mesh_index}/primitives/{primitive_index}");
            let json = &model.json["meshes"][mesh_index]["primitives"][primitive_index];
            if primitive.get(&Semantic::Tangents).is_none()
                && has_normal_map(&model.json["materials"], json)
                // Mutant (`mutant_gltf_tangents_ignored`): accept normal maps on primitives without tangents.
                && !cfg!(mutant = "mutant_gltf_tangents_ignored")
            {
                findings.pointer(
                    pointer.clone(),
                    if profile.require_tangents {
                        Severity::Error
                    } else {
                        Severity::Warning
                    },
                    "missing-tangents",
                    "normal-mapped primitive has no TANGENT attribute".into(),
                );
            }
            if matches!(
                primitive.mode(),
                Mode::Triangles | Mode::TriangleStrip | Mode::TriangleFan
            ) {
                let position_bytes = primitive.get(&Semantic::Positions).map_or(0, |accessor| {
                    (accessor.count() as u64).saturating_mul(size_of::<[f32; 3]>() as u64)
                });
                let index_bytes = primitive.indices().map_or(0, |accessor| {
                    (accessor.count() as u64).saturating_mul(size_of::<u32>() as u64)
                });
                let estimate = position_bytes.saturating_add(index_bytes);
                match ctx.cpu(estimate, || degenerate_triangles(ctx, model, &primitive))? {
                    Ok(count) if count > 0 && !cfg!(mutant = "mutant_gltf_degenerate_ignored") => {
                        // Mutant (`mutant_gltf_degenerate_ignored`): never report degenerate faces.
                        findings.pointer(
                            pointer.clone(),
                            Severity::Warning,
                            "degenerate-triangle",
                            format!(
                                "primitive contains {count} zero-area or repeated-index triangle(s)"
                            ),
                        );
                    }
                    Ok(_) => {}
                    Err(Error::Cancelled) => return Err(Error::Cancelled),
                    Err(error) => {
                        let compressed = json["extensions"]["KHR_draco_mesh_compression"]
                            .is_object()
                            || model.document.extensions_used().any(|name| {
                                matches!(
                                    name,
                                    "EXT_meshopt_compression" | "KHR_meshopt_compression"
                                )
                            });
                        findings.pointer(
                            pointer.clone(),
                            if compressed {
                                Severity::Warning
                            } else {
                                Severity::Error
                            },
                            "geometry-unchecked",
                            format!("could not check primitive triangles: {error}"),
                        );
                    }
                }
            }
            if let Some(limit) = joint_limit {
                let vertices = primitive
                    .attributes()
                    .filter(|(semantic, _)| matches!(semantic, Semantic::Weights(_)))
                    .map(|(_, accessor)| accessor.count() as u64)
                    .max()
                    .unwrap_or_default();
                let estimate =
                    vertices.saturating_mul((size_of::<[f32; 4]>() + size_of::<usize>()) as u64);
                ctx.cpu(estimate, || {
                    check_joints(ctx, model, &primitive, pointer, limit, findings)
                })??;
            }
        }
    }
    Ok(())
}

fn has_normal_map(materials: &Value, primitive: &Value) -> bool {
    let mut pending: Vec<_> = usage::primitive_materials(primitive).collect();
    let mut visited = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id) {
            continue;
        }
        let material = &materials[id];
        if material["normalTexture"].is_object()
            || material["extensions"]["KHR_materials_clearcoat"]["clearcoatNormalTexture"]
                .is_object()
        {
            return true;
        }
        pending.extend(indices(scene::lod_ids(material)));
    }
    false
}

fn check_joints(
    ctx: &Ctx,
    model: &Model,
    primitive: &gltf::Primitive<'_>,
    pointer: String,
    limit: usize,
    findings: &mut Findings<'_>,
) -> Result<(), Error> {
    let mut counts = Vec::<usize>::new();
    for (semantic, accessor) in primitive.attributes() {
        let Semantic::Weights(set) = semantic else {
            continue;
        };
        if primitive.get(&Semantic::Joints(set)).is_none() {
            findings.pointer(
                pointer.clone(),
                Severity::Error,
                "joint-weights-unchecked",
                format!("WEIGHTS_{set} has no matching JOINTS_{set} attribute"),
            );
            continue;
        }
        ctx.execution().check()?;
        match model.vertex_weights(accessor) {
            Ok(weights) => {
                counts.resize(counts.len().max(weights.len()), 0);
                for (count, weights) in counts.iter_mut().zip(weights) {
                    *count += weights.iter().filter(|&&weight| weight > 0.0).count();
                }
            }
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(error) => findings.pointer(
                pointer.clone(),
                Severity::Error,
                "joint-weights-unchecked",
                format!("could not check WEIGHTS_{set}: {error}"),
            ),
        }
    }
    // Mutant (`mutant_gltf_joint_budget_ignored`): accept every number of joint influences.
    if !cfg!(mutant = "mutant_gltf_joint_budget_ignored")
        && let Some(maximum) = counts.into_iter().max().filter(|&maximum| maximum > limit)
    {
        findings.pointer(pointer, Severity::Error, "budget-joints-per-vertex", format!("primitive has up to {maximum} nonzero joint influences per vertex, exceeding the limit of {limit}"));
    }
    Ok(())
}

pub(super) fn triangle_count(mode: Mode, elements: usize) -> usize {
    match mode {
        Mode::Triangles => elements / 3,
        Mode::TriangleStrip | Mode::TriangleFan => elements.saturating_sub(2),
        _ => 0,
    }
}

fn degenerate_triangles(
    ctx: &Ctx,
    model: &Model,
    primitive: &gltf::Primitive<'_>,
) -> Result<usize, Error> {
    let positions = model.primitive_positions(primitive)?;
    let indices = model.primitive_indices(primitive)?;
    let element_count = indices.as_ref().map_or(positions.len(), Vec::len);
    let mode = primitive.mode();
    if element_count < 3 || (mode == Mode::Triangles && !element_count.is_multiple_of(3)) {
        return Err(Error::Failed(format!(
            "invalid element count {element_count} for {mode:?}"
        )));
    }
    let mut count = 0;
    for triangle in 0..triangle_count(mode, element_count) {
        if triangle % 4096 == 0 {
            ctx.execution().check()?;
        }
        let corners = match mode {
            Mode::Triangles => [3 * triangle, 3 * triangle + 1, 3 * triangle + 2],
            Mode::TriangleStrip => [triangle, triangle + 1, triangle + 2],
            Mode::TriangleFan => [0, triangle + 1, triangle + 2],
            _ => unreachable!("triangle count is zero for non-triangle modes"),
        };
        let [a, b, c] = corners.map(|corner| {
            let vertex = indices
                .as_ref()
                .map_or(corner, |indices| indices[corner] as usize);
            positions
                .get(vertex)
                .copied()
                .map(|point| point.map(f64::from))
        });
        let (Some(a), Some(b), Some(c)) = (a, b, c) else {
            return Err(Error::Failed(
                "triangle index is outside the POSITION accessor".into(),
            ));
        };
        let [x1, y1, z1] = std::array::from_fn(|i| b[i] - a[i]);
        let [x2, y2, z2] = std::array::from_fn(|i| c[i] - a[i]);
        let cross = [y1 * z2 - z1 * y2, z1 * x2 - x1 * z2, x1 * y2 - y1 * x2];
        if cross.iter().all(|&component| component == 0.0) {
            count += 1;
        }
    }
    Ok(count)
}

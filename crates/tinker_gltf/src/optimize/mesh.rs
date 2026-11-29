//! Change triangle indices and remap every corresponding vertex stream together.

use std::collections::{HashMap, HashSet};

use gltf::mesh::Mode;
use serde_json::{Value, json};
use tinker_core::{Ctx, Error};

use super::asset::{Asset, Layout, has_sparse_metadata};
use super::references::{Kind, index, items};

#[derive(Debug, Default)]
pub(super) struct Geometry {
    pub(super) before: u64,
    pub(super) after: u64,
    pub(super) reordered: usize,
    pub(super) simplified: usize,
    pub(super) error: f32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Budget {
    pub(super) triangles: Option<u64>,
    pub(super) error: f32,
}

struct Part<'a> {
    mesh: usize,
    primitive: gltf::Primitive<'a>,
    triangles: usize,
    vertices: usize,
    simplify: bool,
    remap: bool,
}

pub(super) fn triangle_count(root: &Value) -> Result<u64, Error> {
    let mut triangles = 0;
    for mesh in items(root, Kind::Mesh) {
        for primitive in mesh["primitives"].as_array().into_iter().flatten() {
            let mode = primitive["mode"].as_u64().unwrap_or(4);
            if !(4..=6).contains(&mode) {
                continue;
            }
            let accessor = index(&primitive["indices"])
                .or_else(|| index(&primitive["attributes"]["POSITION"]));
            let count = accessor
                .and_then(|id| root["accessors"][id]["count"].as_u64())
                .ok_or_else(|| {
                    Error::Failed("glTF triangle primitive has no position accessor".into())
                })?;
            triangles += if mode == 4 {
                count / 3
            } else {
                count.saturating_sub(2)
            };
        }
    }
    Ok(triangles)
}

pub(super) fn rewrite(
    asset: &mut Asset<'_>,
    ctx: &Ctx,
    budget: Option<Budget>,
) -> Result<Geometry, Error> {
    let mut result = Geometry::default();
    let details = describe(asset);
    let available = details
        .iter()
        .filter(|part| part.simplify)
        .map(|part| (part.triangles - 1) as u64)
        .sum::<u64>();
    let minimum = details
        .iter()
        .map(|part| {
            if part.simplify {
                1
            } else {
                part.triangles as u64
            }
        })
        .sum::<u64>();
    let allowed = budget
        .and_then(|budget| budget.triangles)
        .unwrap_or(minimum)
        .saturating_sub(minimum)
        .min(available);
    let mut assigned = 0;
    let mut seen = 0;
    for part in details {
        ctx.execution().check()?;
        result.before += part.triangles as u64;
        if !part.remap || (budget.is_none() && part.primitive.indices().is_none()) {
            continue;
        }
        let target = if budget.is_some() && part.simplify && available != 0 {
            seen += (part.triangles - 1) as u64;
            let total =
                u64::try_from(u128::from(seen) * u128::from(allowed) / u128::from(available))
                    .expect("allocation never exceeds the triangle count");
            let target =
                1 + usize::try_from(total - assigned).expect("allocation fits a primitive");
            assigned = total;
            target
        } else {
            part.triangles
        };
        if budget.is_some() && target == part.triangles {
            continue;
        }
        if let Some(changed) = rewrite_primitive(asset, &part, target, budget)? {
            if changed.triangles < part.triangles {
                result.simplified += 1;
                result.error = result.error.max(changed.error);
            } else {
                result.reordered += 1;
            }
        }
    }
    Ok(result)
}

fn describe<'a>(asset: &Asset<'a>) -> Vec<Part<'a>> {
    let skinned: HashSet<_> = items(&asset.root, Kind::Node)
        .iter()
        .filter(|node| !node["skin"].is_null())
        .filter_map(|node| index(&node["mesh"]))
        .collect();
    let mut parts = Vec::new();
    for mesh in asset.model.document.meshes() {
        for primitive in mesh.primitives() {
            let position = primitive.get(&gltf::Semantic::Positions);
            let vertices = position.as_ref().map_or(0, gltf::Accessor::count);
            let element_count = primitive
                .indices()
                .map_or(vertices, |accessor| accessor.count());
            let triangles = match primitive.mode() {
                Mode::Triangles => element_count / 3,
                Mode::TriangleStrip | Mode::TriangleFan => element_count.saturating_sub(2),
                _ => 0,
            };
            let object = &asset.root["meshes"][mesh.index()]["primitives"][primitive.index()];
            let remap = primitive.mode() == Mode::Triangles
                && element_count > 0
                && element_count.is_multiple_of(3)
                && vertices > 0
                && position.is_some_and(|position| {
                    position.view().is_some() || vertices <= 8 * 1024 * 1024
                })
                && stream_indices(object)
                    .chain(index(&object["indices"]))
                    .all(|idx| !has_sparse_metadata(&asset.root["accessors"][idx]));
            let simplify = remap
                && triangles > 1
                && !skinned.contains(&mesh.index())
                && object["targets"].is_null()
                && object["attributes"].as_object().is_some_and(|attributes| {
                    !attributes
                        .keys()
                        .any(|key| key.starts_with("JOINTS_") || key.starts_with("WEIGHTS_"))
                });
            parts.push(Part {
                mesh: mesh.index(),
                primitive,
                triangles,
                vertices,
                simplify,
                remap,
            });
        }
    }
    parts
}

fn stream_indices(primitive: &Value) -> impl Iterator<Item = usize> {
    let base = primitive["attributes"].as_object().into_iter();
    let morphs = primitive["targets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_object);
    base.chain(morphs)
        .flat_map(serde_json::Map::values)
        .filter_map(index)
}

struct Modified {
    triangles: usize,
    error: f32,
}

fn rewrite_primitive(
    asset: &mut Asset<'_>,
    part: &Part<'_>,
    target: usize,
    budget: Option<Budget>,
) -> Result<Option<Modified>, Error> {
    let mut object = asset.root["meshes"][part.mesh]["primitives"][part.primitive.index()].clone();
    let original_indices = asset
        .model
        .primitive_indices(&part.primitive)?
        .map_or_else(
            || {
                u32::try_from(part.vertices)
                    .map(|vertices| (0..vertices).collect())
                    .map_err(|_| Error::Failed("glTF vertex count exceeds the index range".into()))
            },
            Ok,
        )?;
    if original_indices
        .iter()
        .any(|&index| index as usize >= part.vertices)
    {
        return Err(Error::Failed(format!(
            "mesh {} primitive {} contains an out-of-range index",
            part.mesh,
            part.primitive.index()
        )));
    }
    let mut indices = original_indices.clone();
    let mut error = 0.0;
    // Mutant (`mutant_gltf_no_simplification`): retain the original triangles for every budget.
    if let Some(budget) = budget
        && !cfg!(mutant = "mutant_gltf_no_simplification")
    {
        let positions = asset.model.primitive_positions(&part.primitive)?;
        let written = meshoptimizer::simplify(
            &mut indices,
            &original_indices,
            original_indices.len(),
            positions.as_flattened(),
            part.vertices,
            12,
            target * 3,
            budget.error,
            0,
            Some(&mut error),
        )
        .map_err(mesh_error)?;
        if written == 0 || written == original_indices.len() {
            return Ok(None);
        }
        indices.truncate(written);
    } else if budget.is_some() {
        return Ok(None);
    }

    // Mutant (`mutant_gltf_no_cache_reorder`): keep the original triangle order.
    if !has_blended_material(&asset.root, &object) && !cfg!(mutant = "mutant_gltf_no_cache_reorder")
    {
        improve_cache(&mut indices, part.vertices)?;
    }
    let mut remap = vec![u32::MAX; part.vertices];
    let count = meshoptimizer::optimize_vertex_fetch_remap(
        &mut remap,
        &indices,
        indices.len(),
        part.vertices,
    )
    .map_err(mesh_error)?;
    let mut inverse = vec![0; count];
    for (old, &new) in remap.iter().enumerate() {
        if new != u32::MAX {
            inverse[new as usize] = old;
        }
    }
    let remapped =
        count != part.vertices || inverse.iter().enumerate().any(|(new, &old)| new != old);
    if !remapped && indices == original_indices {
        return Ok(None);
    }
    for index in &mut indices {
        *index = remap[*index as usize];
    }
    if remapped {
        let mut generated = HashMap::new();
        let attributes = object
            .get_mut("attributes")
            .expect("glTF primitive attributes");
        remap_streams(asset, attributes, part.vertices, &inverse, &mut generated)?;
        if let Some(targets) = object.get_mut("targets").and_then(Value::as_array_mut) {
            for target in targets {
                remap_streams(asset, target, part.vertices, &inverse, &mut generated)?;
            }
        }
    }
    let accessor = index(&object["indices"]).map(|index| &asset.root["accessors"][index]);
    let index_accessor = write_indices(asset, &indices, accessor.cloned());
    object["indices"] = json!(index_accessor);
    asset.root["meshes"][part.mesh]["primitives"][part.primitive.index()] = object;
    Ok(Some(Modified {
        triangles: indices.len() / 3,
        error,
    }))
}

fn has_blended_material(root: &Value, primitive: &Value) -> bool {
    let variants = primitive["extensions"]["KHR_materials_variants"]["mappings"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|mapping| &mapping["material"]);
    std::iter::once(&primitive["material"])
        .chain(variants)
        .filter_map(index)
        .any(|index| root["materials"][index]["alphaMode"] == "BLEND")
}

fn improve_cache(indices: &mut Vec<u32>, vertices: usize) -> Result<(), Error> {
    let mut candidate = vec![0; indices.len()];
    meshoptimizer::optimize_vertex_cache(&mut candidate, indices, indices.len(), vertices)
        .map_err(mesh_error)?;
    let misses = |indices: &[u32]| {
        meshoptimizer::analyze_vertex_cache(indices, indices.len(), vertices, 16, 0, 0)
            .map(|stats| stats.vertices_transformed)
            .map_err(mesh_error)
    };
    if misses(&candidate)? < misses(indices)? {
        *indices = candidate;
    }
    Ok(())
}

fn remap_streams(
    asset: &mut Asset<'_>,
    streams: &mut Value,
    vertices: usize,
    inverse: &[usize],
    generated: &mut HashMap<usize, usize>,
) -> Result<(), Error> {
    for (name, value) in streams.as_object_mut().into_iter().flatten() {
        let id =
            index(value).ok_or_else(|| Error::Failed("invalid glTF attribute index".into()))?;
        let new = if let Some(&new) = generated.get(&id) {
            new
        } else {
            let accessor = asset.accessor(id)?;
            if accessor.count() != vertices {
                return Err(Error::Failed(format!(
                    "glTF vertex attribute accessor {id} has {} elements, expected {vertices}",
                    accessor.count(),
                )));
            }
            let new = write_stream(asset, accessor, inverse, name == "POSITION")?;
            generated.insert(id, new);
            new
        };
        *value = json!(new);
    }
    Ok(())
}

fn write_stream(
    asset: &mut Asset<'_>,
    accessor: gltf::Accessor<'_>,
    inverse: &[usize],
    position: bool,
) -> Result<usize, Error> {
    let id = accessor.index();
    let mut object = asset.root["accessors"][id].clone();
    let layout = Layout::new(&object)
        .ok_or_else(|| Error::Failed(format!("invalid glTF accessor layout at {id}")))?;
    let elements = asset.model.accessor_elements(accessor)?.collect::<Vec<_>>();
    let stride = layout.size.next_multiple_of(4);
    let mut bytes = vec![0; inverse.len() * stride];
    for (row, &old) in bytes.chunks_exact_mut(stride).zip(inverse) {
        let element = elements.get(old).ok_or_else(|| {
            Error::Failed(format!(
                "glTF vertex attribute accessor {id} has too few elements"
            ))
        })?;
        if let Some(element) = element {
            row[..element.len()].copy_from_slice(element);
        }
    }
    object["count"] = json!(inverse.len());
    if position || !object["min"].is_null() || !object["max"].is_null() {
        set_bounds(&mut object, &bytes, layout, stride, position)?;
    }
    Ok(asset.append_accessor(object, &bytes, layout.size, stride, 34962))
}

fn write_indices(asset: &mut Asset<'_>, indices: &[u32], original: Option<Value>) -> usize {
    let max = indices.iter().copied().max().unwrap_or_default();
    let mut object = original.unwrap_or_else(|| json!({"type": "SCALAR"}));
    let component = object["componentType"].as_u64().unwrap_or_else(|| {
        if max < u32::from(u8::MAX) {
            5121
        } else if max < u32::from(u16::MAX) {
            5123
        } else {
            5125
        }
    });
    object["componentType"] = json!(component);
    object["count"] = json!(indices.len());
    if !object["min"].is_null() {
        object["min"] = json!([indices.iter().copied().min().unwrap_or_default()]);
    }
    if !object["max"].is_null() {
        object["max"] = json!([max]);
    }
    let bytes_per_index = if component == 5121 {
        1
    } else if component == 5123 {
        2
    } else {
        4
    };
    let bytes: Vec<u8> = indices
        .iter()
        .flat_map(|index| index.to_le_bytes().into_iter().take(bytes_per_index))
        .collect();
    asset.append_accessor(object, &bytes, bytes_per_index, bytes_per_index, 34963)
}

fn set_bounds(
    object: &mut Value,
    bytes: &[u8],
    layout: Layout,
    stride: usize,
    required: bool,
) -> Result<(), Error> {
    let mut min = vec![f64::INFINITY; layout.rows * layout.columns];
    let mut max = vec![f64::NEG_INFINITY; min.len()];
    for row in bytes.chunks_exact(stride) {
        for column in 0..layout.columns {
            for component in 0..layout.rows {
                let offset = column * layout.pitch + component * layout.width;
                let scalar = number(layout.component, &row[offset..offset + layout.width]);
                if !scalar.is_finite() {
                    return Err(Error::Failed(
                        "glTF accessor has non-finite vertex values".into(),
                    ));
                }
                let slot = column * layout.rows + component;
                min[slot] = min[slot].min(scalar);
                max[slot] = max[slot].max(scalar);
            }
        }
    }
    let values = |bounds: Vec<f64>| {
        bounds
            .into_iter()
            .map(|value| {
                if layout.component == 5126 {
                    json!(value)
                } else {
                    // Every supported integer or unsigned component is exactly representable as f64.
                    #[expect(clippy::cast_possible_truncation)]
                    let integer = value as i64;
                    json!(integer)
                }
            })
            .collect::<Value>()
    };
    if required || !object["min"].is_null() {
        object["min"] = values(min);
    }
    if required || !object["max"].is_null() {
        object["max"] = values(max);
    }
    Ok(())
}

fn number(kind: u64, bytes: &[u8]) -> f64 {
    match kind {
        5120 => f64::from(i8::from_le_bytes([bytes[0]])),
        5121 => f64::from(bytes[0]),
        5122 => f64::from(i16::from_le_bytes([bytes[0], bytes[1]])),
        5123 => f64::from(u16::from_le_bytes([bytes[0], bytes[1]])),
        5125 => f64::from(u32::from_le_bytes(
            bytes.try_into().expect("four-byte unsigned component"),
        )),
        5126 => f64::from(f32::from_le_bytes(
            bytes.try_into().expect("four-byte float component"),
        )),
        _ => unreachable!("validated glTF component type"),
    }
}

fn mesh_error(error: meshoptimizer::Error) -> Error {
    Error::Failed(format!("could not optimize glTF mesh: {error}"))
}

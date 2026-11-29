//! Incoming references for model definitions that are safe to diagnose as unused.

use std::collections::BTreeSet;

use serde_json::Value;
use tinker_core::Severity;

use super::{Findings, index, indices, scene, values};
use crate::model::{Model, SceneRoots};

pub(super) fn check(model: &Model, active_roots: &SceneRoots<'_>, findings: &mut Findings<'_>) {
    // A proprietary or newly published extension can reference objects beyond the core schema.
    if model
        .document
        .extensions_used()
        .any(|extension| !known_references(extension))
    {
        return;
    }
    let root = &model.json;
    let mut nodes = BTreeSet::new();
    let mut materials = BTreeSet::new();
    let mut accessors = BTreeSet::new();
    if active_roots.index.is_none() {
        nodes.extend(active_roots.nodes.iter().map(gltf::Node::index));
    }
    for scene in values(&root["scenes"]) {
        nodes.extend(indices(&scene["nodes"]));
    }
    for node in values(&root["nodes"]) {
        nodes.extend(indices(&node["children"]));
        nodes.extend(indices(scene::lod_ids(node)));
        accessors.extend(attribute_accessors(
            &node["extensions"]["EXT_mesh_gpu_instancing"]["attributes"],
        ));
    }
    for skin in values(&root["skins"]) {
        nodes.extend(indices(&skin["joints"]));
        nodes.extend(index(&skin["skeleton"]));
        accessors.extend(index(&skin["inverseBindMatrices"]));
    }
    for animation in values(&root["animations"]) {
        for channel in values(&animation["channels"]) {
            let target = &channel["target"];
            nodes.extend(index(&target["node"]));
            let pointer = &target["extensions"]["KHR_animation_pointer"]["pointer"];
            if let Some((collection, item)) = pointer.as_str().and_then(pointer_target) {
                match collection {
                    "nodes" => {
                        nodes.insert(item);
                    }
                    "materials" => {
                        materials.insert(item);
                    }
                    "accessors" => {
                        accessors.insert(item);
                    }
                    _ => {}
                }
            }
        }
        for sampler in values(&animation["samplers"]) {
            accessors.extend(index(&sampler["input"]));
            accessors.extend(index(&sampler["output"]));
        }
    }
    for mesh in values(&root["meshes"]) {
        for primitive in values(&mesh["primitives"]) {
            materials.extend(primitive_materials(primitive));
            accessors.extend(index(&primitive["indices"]));
            accessors.extend(attribute_accessors(&primitive["attributes"]));
            for target in values(&primitive["targets"]) {
                accessors.extend(attribute_accessors(target));
            }
        }
    }
    for material in values(&root["materials"]) {
        materials.extend(indices(scene::lod_ids(material)));
    }
    // Mutant (`mutant_gltf_unused_ignored`): skip definitions without an incoming reference.
    if cfg!(mutant = "mutant_gltf_unused_ignored") {
        return;
    }
    for (collection, singular, used) in [
        ("nodes", "node", nodes),
        ("materials", "material", materials),
        ("accessors", "accessor", accessors),
    ] {
        for item in 0..values(&root[collection]).len() {
            if !used.contains(&item) {
                findings.pointer(
                    format!("/{collection}/{item}"),
                    Severity::Warning,
                    &format!("unused-{singular}"),
                    format!("{singular} {item} has no incoming reference"),
                );
            }
        }
    }
}

fn attribute_accessors(attributes: &Value) -> impl Iterator<Item = usize> {
    attributes
        .as_object()
        .into_iter()
        .flat_map(|attributes| attributes.values())
        .filter_map(index)
}

fn pointer_target(pointer: &str) -> Option<(&str, usize)> {
    let mut path = pointer.strip_prefix('/')?.split('/');
    Some((path.next()?, path.next()?.parse().ok()?))
}

pub(super) fn primitive_materials(primitive: &Value) -> impl Iterator<Item = usize> {
    index(&primitive["material"]).into_iter().chain(
        values(&primitive["extensions"]["KHR_materials_variants"]["mappings"])
            .filter_map(|mapping| index(&mapping["material"])),
    )
}

fn known_references(extension: &str) -> bool {
    matches!(
        extension,
        "EXT_mesh_gpu_instancing"
            | "EXT_meshopt_compression"
            | "EXT_texture_webp"
            | "KHR_animation_pointer"
            | "KHR_draco_mesh_compression"
            | "KHR_lights_punctual"
            | "KHR_materials_anisotropy"
            | "KHR_materials_clearcoat"
            | "KHR_materials_dispersion"
            | "KHR_materials_emissive_strength"
            | "KHR_materials_ior"
            | "KHR_materials_iridescence"
            | "KHR_materials_pbrSpecularGlossiness"
            | "KHR_materials_sheen"
            | "KHR_materials_specular"
            | "KHR_materials_transmission"
            | "KHR_materials_unlit"
            | "KHR_materials_variants"
            | "KHR_materials_volume"
            | "KHR_mesh_quantization"
            | "KHR_meshopt_compression"
            | "KHR_texture_basisu"
            | "KHR_texture_transform"
            | "MSFT_lod"
    )
}

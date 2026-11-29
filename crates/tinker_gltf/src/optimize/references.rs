//! Core glTF object references and reachability.

use serde_json::{Value, json};
use tinker_core::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Scene,
    Node,
    Animation,
    Skin,
    Camera,
    Mesh,
    Material,
    Texture,
    Image,
    Sampler,
    Accessor,
    View,
}

const KINDS: [Kind; 12] = [
    Kind::Scene,
    Kind::Node,
    Kind::Animation,
    Kind::Skin,
    Kind::Camera,
    Kind::Mesh,
    Kind::Material,
    Kind::Texture,
    Kind::Image,
    Kind::Sampler,
    Kind::Accessor,
    Kind::View,
];

impl Kind {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Scene => "scenes",
            Self::Node => "nodes",
            Self::Animation => "animations",
            Self::Skin => "skins",
            Self::Camera => "cameras",
            Self::Mesh => "meshes",
            Self::Material => "materials",
            Self::Texture => "textures",
            Self::Image => "images",
            Self::Sampler => "samplers",
            Self::Accessor => "accessors",
            Self::View => "bufferViews",
        }
    }
}

pub(super) fn items(root: &Value, kind: Kind) -> &[Value] {
    root[kind.key()].as_array().map_or(&[], Vec::as_slice)
}

pub(super) fn index(value: &Value) -> Option<usize> {
    value
        .as_u64()
        .and_then(|number| usize::try_from(number).ok())
}

pub(super) fn ensure_supported(root: &Value) -> Result<(), Error> {
    let allowed = |name: &str| {
        matches!(
            name,
            "KHR_mesh_quantization"
                | "KHR_texture_transform"
                | "KHR_materials_unlit"
                | "KHR_materials_emissive_strength"
                | "KHR_materials_ior"
                | "KHR_materials_dispersion"
                | "KHR_materials_clearcoat"
                | "KHR_materials_specular"
                | "KHR_materials_sheen"
                | "KHR_materials_transmission"
                | "KHR_materials_volume"
                | "KHR_materials_iridescence"
                | "KHR_materials_anisotropy"
                | "KHR_materials_diffuse_transmission"
                | "KHR_materials_pbrSpecularGlossiness"
                | "KHR_texture_basisu"
                | "EXT_texture_webp"
                | "EXT_texture_avif"
                | "KHR_lights_punctual"
                | "KHR_materials_variants"
                | "EXT_mesh_gpu_instancing"
        )
    };
    let mut pending = vec![root];
    while let Some(value) = pending.pop() {
        match value {
            Value::Object(fields) => {
                if let Some(extensions) = value["extensions"].as_object() {
                    for name in extensions.keys() {
                        if !allowed(name) {
                            return unsupported(name);
                        }
                    }
                }
                pending.extend(
                    fields
                        .iter()
                        .filter(|(key, _)| *key != "extras")
                        .map(|(_, value)| value),
                );
            }
            Value::Array(values) => pending.extend(values),
            _ => (),
        }
    }
    for field in ["extensionsUsed", "extensionsRequired"] {
        if let Some(names) = root[field].as_array() {
            for name in names.iter().filter_map(Value::as_str) {
                if !allowed(name) {
                    return unsupported(name);
                }
            }
        }
    }
    Ok(())
}

fn unsupported(name: &str) -> Result<(), Error> {
    Err(Error::Usage(format!(
        "cannot rewrite glTF extension {name}: its references are not supported"
    )))
}

fn field<'a>(object: &'a mut Value, key: &str) -> impl Iterator<Item = &'a mut Value> + use<'a> {
    object
        .get_mut(key)
        .into_iter()
        .filter(|value| !value.is_null())
}

fn array<'a>(object: &'a mut Value, key: &str) -> impl Iterator<Item = &'a mut Value> + use<'a> {
    object
        .get_mut(key)
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
}

fn attributes(object: &mut Value) -> impl Iterator<Item = &mut Value> {
    object
        .as_object_mut()
        .into_iter()
        .flat_map(serde_json::Map::values_mut)
}

fn material_references(material: &mut Value, reference: &mut impl FnMut(Kind, &mut Value)) {
    let mut texture = |info: &mut Value| {
        for idx in field(info, "index") {
            reference(Kind::Texture, idx);
        }
    };
    for key in ["normalTexture", "occlusionTexture", "emissiveTexture"] {
        field(material, key).for_each(&mut texture);
    }
    for pbr in field(material, "pbrMetallicRoughness") {
        for key in ["baseColorTexture", "metallicRoughnessTexture"] {
            field(pbr, key).for_each(&mut texture);
        }
    }
    for extensions in field(material, "extensions") {
        for (name, keys) in [
            (
                "KHR_materials_clearcoat",
                &[
                    "clearcoatTexture",
                    "clearcoatRoughnessTexture",
                    "clearcoatNormalTexture",
                ][..],
            ),
            (
                "KHR_materials_specular",
                &["specularTexture", "specularColorTexture"][..],
            ),
            (
                "KHR_materials_sheen",
                &["sheenColorTexture", "sheenRoughnessTexture"][..],
            ),
            ("KHR_materials_transmission", &["transmissionTexture"][..]),
            ("KHR_materials_volume", &["thicknessTexture"][..]),
            (
                "KHR_materials_iridescence",
                &["iridescenceTexture", "iridescenceThicknessTexture"][..],
            ),
            ("KHR_materials_anisotropy", &["anisotropyTexture"][..]),
            (
                "KHR_materials_diffuse_transmission",
                &[
                    "diffuseTransmissionTexture",
                    "diffuseTransmissionColorTexture",
                ][..],
            ),
            (
                "KHR_materials_pbrSpecularGlossiness",
                &["diffuseTexture", "specularGlossinessTexture"][..],
            ),
        ] {
            for extension in field(extensions, name) {
                for key in keys {
                    field(extension, key).for_each(&mut texture);
                }
            }
        }
    }
}

fn references(kind: Kind, object: &mut Value, mut reference: impl FnMut(Kind, &mut Value)) {
    match kind {
        Kind::Scene => array(object, "nodes").for_each(|value| reference(Kind::Node, value)),
        Kind::Node => {
            array(object, "children").for_each(|value| reference(Kind::Node, value));
            for (key, kind) in [
                ("mesh", Kind::Mesh),
                ("skin", Kind::Skin),
                ("camera", Kind::Camera),
            ] {
                field(object, key).for_each(|value| reference(kind, value));
            }
            for extensions in field(object, "extensions") {
                for instancing in field(extensions, "EXT_mesh_gpu_instancing") {
                    for object in field(instancing, "attributes") {
                        attributes(object).for_each(|value| reference(Kind::Accessor, value));
                    }
                }
            }
        }
        Kind::Animation => {
            for channel in array(object, "channels") {
                for target in field(channel, "target") {
                    field(target, "node").for_each(|value| reference(Kind::Node, value));
                }
            }
            for sampler in array(object, "samplers") {
                for key in ["input", "output"] {
                    field(sampler, key).for_each(|value| reference(Kind::Accessor, value));
                }
            }
        }
        Kind::Skin => {
            field(object, "skeleton").for_each(|value| reference(Kind::Node, value));
            array(object, "joints").for_each(|value| reference(Kind::Node, value));
            field(object, "inverseBindMatrices").for_each(|value| reference(Kind::Accessor, value));
        }
        Kind::Mesh => {
            for primitive in array(object, "primitives") {
                field(primitive, "material").for_each(|value| reference(Kind::Material, value));
                field(primitive, "indices").for_each(|value| reference(Kind::Accessor, value));
                for object in field(primitive, "attributes") {
                    attributes(object).for_each(|value| reference(Kind::Accessor, value));
                }
                for target in array(primitive, "targets") {
                    attributes(target).for_each(|value| reference(Kind::Accessor, value));
                }
                for extensions in field(primitive, "extensions") {
                    for variants in field(extensions, "KHR_materials_variants") {
                        for mapping in array(variants, "mappings") {
                            field(mapping, "material")
                                .for_each(|value| reference(Kind::Material, value));
                        }
                    }
                }
            }
        }
        Kind::Material => material_references(object, &mut reference),
        Kind::Texture => {
            field(object, "sampler").for_each(|value| reference(Kind::Sampler, value));
            field(object, "source").for_each(|value| reference(Kind::Image, value));
            for extensions in field(object, "extensions") {
                for name in ["KHR_texture_basisu", "EXT_texture_webp", "EXT_texture_avif"] {
                    for extension in field(extensions, name) {
                        field(extension, "source").for_each(|value| reference(Kind::Image, value));
                    }
                }
            }
        }
        Kind::Image => field(object, "bufferView").for_each(|value| reference(Kind::View, value)),
        Kind::Accessor => {
            field(object, "bufferView").for_each(|value| reference(Kind::View, value));
            for sparse in field(object, "sparse") {
                for part in ["indices", "values"] {
                    for part in field(sparse, part) {
                        field(part, "bufferView").for_each(|value| reference(Kind::View, value));
                    }
                }
            }
        }
        Kind::Camera | Kind::Sampler | Kind::View => (),
    }
}

/// A shared buffer view must respect the role of the accessor that refers to it.
pub(super) fn accessor_roles(root: &Value) -> Vec<u8> {
    let mut roles = vec![0; items(root, Kind::Accessor).len()];
    let mut set = |value: &Value, role: u8| {
        if let Some(slot) = index(value).and_then(|index| roles.get_mut(index)) {
            *slot |= role;
        }
    };
    for mesh in items(root, Kind::Mesh) {
        for primitive in mesh["primitives"].as_array().into_iter().flatten() {
            set(&primitive["indices"], 1);
            for stream in std::iter::once(&primitive["attributes"])
                .chain(primitive["targets"].as_array().into_iter().flatten())
            {
                for value in stream
                    .as_object()
                    .into_iter()
                    .flat_map(serde_json::Map::values)
                {
                    set(value, 2);
                }
            }
        }
    }
    for animation in items(root, Kind::Animation) {
        for sampler in animation["samplers"].as_array().into_iter().flatten() {
            set(&sampler["input"], 4);
            set(&sampler["output"], 4);
        }
    }
    for skin in items(root, Kind::Skin) {
        set(&skin["inverseBindMatrices"], 8);
    }
    for node in items(root, Kind::Node) {
        for value in node["extensions"]["EXT_mesh_gpu_instancing"]["attributes"]
            .as_object()
            .into_iter()
            .flat_map(serde_json::Map::values)
        {
            set(value, 16);
        }
    }
    roles
}

pub(super) fn replace(root: &mut Value, target: Kind, replacements: &[usize]) {
    for kind in KINDS {
        if let Some(objects) = root.get_mut(kind.key()).and_then(Value::as_array_mut) {
            for object in objects {
                references(kind, object, |kind, value| {
                    if kind == target
                        && let Some(index) = index(value)
                        && let Some(&replacement) = replacements.get(index)
                        && replacement != index
                    {
                        *value = json!(replacement);
                    }
                });
            }
        }
    }
}

pub(super) fn prune(root: &mut Value, preserve_graph: bool) -> Result<usize, Error> {
    let mut needed: [Vec<bool>; KINDS.len()] =
        KINDS.map(|kind| vec![false; items(root, kind).len()]);
    let preserve_graph = preserve_graph || items(root, Kind::Scene).is_empty();
    let roots = if preserve_graph {
        // Scene-less glTF documents may be libraries of reusable objects.
        &KINDS[..]
    } else {
        &[Kind::Scene, Kind::Animation][..]
    };
    let mut pending = Vec::new();
    for &kind in roots {
        if preserve_graph && matches!(kind, Kind::Accessor | Kind::View) {
            continue;
        }
        pending.extend((0..items(root, kind).len()).map(|index| (kind, index)));
    }
    let mut parents = vec![None; items(root, Kind::Node).len()];
    for (parent, node) in items(root, Kind::Node).iter().enumerate() {
        for child in node["children"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(index)
        {
            if let Some(slot) = parents.get_mut(child) {
                *slot = Some(parent);
            }
        }
    }
    while let Some((kind, idx)) = pending.pop() {
        let Some(seen) = needed[kind as usize].get_mut(idx) else {
            return Err(Error::Failed(format!(
                "invalid glTF reference to {}[{idx}]",
                kind.key()
            )));
        };
        if std::mem::replace(seen, true) {
            continue;
        }
        if kind == Kind::Node
            && let Some(parent) = parents[idx]
        {
            pending.push((Kind::Node, parent));
        }
        references(kind, &mut root[kind.key()][idx], |target, value| {
            if let Some(idx) = index(value) {
                pending.push((target, idx));
            }
        });
    }
    let mut removed = 0;
    for kind in KINDS {
        let mut next = 0;
        let mapping: Vec<Option<usize>> = needed[kind as usize]
            .iter()
            .map(|&keep| {
                keep.then(|| {
                    let index = next;
                    next += 1;
                    index
                })
            })
            .collect();
        if let Some(objects) = root.get_mut(kind.key()).and_then(Value::as_array_mut) {
            removed += objects.len() - next;
            let old = std::mem::take(objects);
            objects.extend(
                old.into_iter()
                    .zip(&mapping)
                    .filter_map(|(value, index)| index.map(|_| value)),
            );
            if objects.is_empty() {
                root.as_object_mut()
                    .expect("glTF JSON object")
                    .remove(kind.key());
            }
        }
        // Update each reference to this collection once using its original-to-new mapping.
        for referrer in KINDS {
            let Some(objects) = root.get_mut(referrer.key()).and_then(Value::as_array_mut) else {
                continue;
            };
            for object in objects {
                references(referrer, object, |target, value| {
                    if target == kind
                        && let Some(idx) = index(value)
                        && let Some(Some(next)) = mapping.get(idx)
                    {
                        *value = json!(next);
                    }
                });
            }
        }
        // All scenes are roots; the default scene index always remains the same.
    }
    Ok(removed)
}

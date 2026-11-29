//! Geometry, workspace writes and comparisons with an independent glTF implementation.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as Process;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use tinker_core::{Exit, changes, cli};

use super::*;

fn workspace() -> (tempfile::TempDir, Ctx) {
    let directory = tempfile::tempdir().unwrap();
    let ctx = Ctx::new(directory.path(), vec![]).unwrap();
    (directory, ctx)
}

fn write(ctx: &Ctx, path: &str, object: &Value) {
    fs::write(ctx.root().join(path), serde_json::to_vec(object).unwrap()).unwrap();
}

fn load_test(ctx: &Ctx, path: &str) -> Model {
    Model::load(ctx, Path::new(path)).unwrap()
}

fn prune(ctx: &Ctx, path: &str) -> Output {
    GltfPrune
        .run(
            ctx,
            PruneInput {
                path: path.into(),
                output: None,
            },
        )
        .unwrap()
}

fn prune_and_apply(ctx: &Ctx, path: &str) -> Output {
    let result = prune(ctx, path);
    changes::apply(&result.changes, ctx).unwrap();
    result
}

fn simplify_input(path: &str) -> SimplifyInput {
    SimplifyInput {
        path: path.into(),
        triangles: None,
        error: None,
        lod: vec![],
        output: None,
        allow_unsafe: false,
    }
}

fn grid(scrambled: bool) -> Value {
    let mut data = Vec::new();
    for y in 0_u16..9 {
        for x in 0_u16..9 {
            let x = f32::from(x);
            let y = f32::from(y);
            for value in [x, y, 0., x / 8., y / 8.] {
                data.extend_from_slice(&value.to_le_bytes());
            }
        }
    }
    let index_offset = data.len();
    let mut triangles = Vec::new();
    for row in 0_u16..8 {
        for column in 0_u16..8 {
            let a = row * 9 + column;
            triangles.extend([[a, a + 1, a + 10], [a, a + 10, a + 9]]);
        }
    }
    for iteration in 0..triangles.len() {
        let index = if scrambled {
            iteration * 47 % triangles.len()
        } else {
            iteration
        };
        for vertex in triangles[index] {
            data.extend_from_slice(&vertex.to_le_bytes());
        }
    }
    json!({
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "TEXCOORD_0": 1}, "indices": 2}]}],
        "buffers": [{"byteLength": data.len(), "uri": format!("data:application/octet-stream;base64,{}", STANDARD.encode(&data))}],
        "bufferViews": [
            {"buffer": 0, "byteLength": index_offset, "byteStride": 20, "target": 34962},
            {"buffer": 0, "byteOffset": index_offset, "byteLength": data.len() - index_offset, "target": 34963}
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 81, "type": "VEC3", "min": [0,0,0], "max": [8,8,0]},
            {"bufferView": 0, "byteOffset": 12, "componentType": 5126, "count": 81, "type": "VEC2"},
            {"bufferView": 1, "componentType": 5123, "count": 384, "type": "SCALAR"}
        ]
    })
}

fn ordered_triangles(model: &Model) -> Vec<[Vec<u8>; 3]> {
    let primitive = model
        .document
        .meshes()
        .next()
        .unwrap()
        .primitives()
        .next()
        .unwrap();
    let mut vertices = vec![Vec::new(); primitive.get(&gltf::Semantic::Positions).unwrap().count()];
    for (_, accessor) in primitive.attributes() {
        let size = accessor.size();
        for (vertex, element) in vertices
            .iter_mut()
            .zip(model.accessor_elements(accessor).unwrap())
        {
            vertex.extend_from_slice(element.unwrap_or(&[0; 64][..size]));
        }
    }
    for target in primitive.morph_targets() {
        if let Some(accessor) = target.positions() {
            for (vertex, element) in vertices
                .iter_mut()
                .zip(model.accessor_elements(accessor).unwrap())
            {
                vertex.extend_from_slice(element.unwrap_or(&[0; 12]));
            }
        }
    }
    let indices = model.primitive_indices(&primitive).unwrap().unwrap();
    indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|ids| ids.map(|id| vertices[id as usize].clone()))
        .collect()
}

fn misses(model: &Model) -> u32 {
    let primitive = model
        .document
        .meshes()
        .next()
        .unwrap()
        .primitives()
        .next()
        .unwrap();
    let indices = model.primitive_indices(&primitive).unwrap().unwrap();
    let vertices = primitive.get(&gltf::Semantic::Positions).unwrap().count();
    meshoptimizer::analyze_vertex_cache(&indices, indices.len(), vertices, 16, 0, 0)
        .unwrap()
        .vertices_transformed
}

#[test]
fn pruning_keeps_scene_animation_and_skin_references() {
    let (_directory, ctx) = workspace();
    let mut object = grid(false);
    object["nodes"] = json!([
        {"mesh": 0, "skin": 1},
        {"name": "Unused"},
        {"name": "Joint"},
        {"name": "Animated"},
        {"name": "Animated parent", "children": [3]}
    ]);
    object["skins"] = json!([{"joints": [1]}, {"joints": [2], "skeleton": 2}]);
    object["animations"] = json!([{
        "channels": [{"sampler": 0, "target": {"node": 3, "path": "translation"}}],
        "samplers": [{"input": 3, "output": 4}]
    }]);
    object["accessors"].as_array_mut().unwrap().extend([
        json!({"componentType": 5126, "count": 1, "type": "SCALAR", "min": [0], "max": [0]}),
        json!({"componentType": 5126, "count": 1, "type": "VEC3"}),
    ]);
    object["scenes"][0]["name"] = json!("Scene");
    object["extras"] = json!({"source": "synthetic"});
    write(&ctx, "mesh.gltf", &object);
    let result = prune_and_apply(&ctx, "mesh.gltf");
    assert!(result.results[0].objects_removed >= 2);
    let model = load_test(&ctx, "mesh.gltf");
    assert_eq!(model.json["nodes"].as_array().unwrap().len(), 4);
    assert_eq!(model.json["nodes"][0]["skin"], 0);
    assert_eq!(model.json["skins"][0]["joints"], json!([1]));
    assert_eq!(model.json["skins"][0]["skeleton"], 1);
    assert_eq!(model.json["nodes"][1]["name"], "Joint");
    assert_eq!(model.json["nodes"][3]["children"], json!([2]));
    assert_eq!(
        model.json["animations"][0]["channels"][0]["target"]["node"],
        2
    );
    assert_eq!(model.json["extras"]["source"], "synthetic");
}

#[test]
fn dedup_merges_accessors_and_materials_with_identical_values() {
    let (_directory, ctx) = workspace();
    let mut object = grid(true);
    let accessor = object["accessors"][0].clone();
    let mut primitive = object["meshes"][0]["primitives"][0].clone();
    object["meshes"][0]["primitives"][0]["material"] = json!(0);
    primitive["material"] = json!(1);
    primitive["attributes"]["POSITION"] = json!(3);
    object["accessors"].as_array_mut().unwrap().push(accessor);
    object["meshes"][0]["primitives"]
        .as_array_mut()
        .unwrap()
        .push(primitive);
    object["materials"] = json!([{"name": "Shared"}, {"name": "Shared"}]);
    write(&ctx, "mesh.gltf", &object);
    let output = prune_and_apply(&ctx, "mesh.gltf");
    assert!(output.results[0].duplicates_merged >= 2);
    let model = load_test(&ctx, "mesh.gltf");
    let parts = model.json["meshes"][0]["primitives"].as_array().unwrap();
    assert_eq!(
        parts[0]["attributes"]["POSITION"],
        parts[1]["attributes"]["POSITION"]
    );
    assert_eq!(parts[0]["material"], parts[1]["material"]);
    assert_eq!(model.json["materials"].as_array().unwrap().len(), 1);
}

#[test]
fn cache_reorder_improves_locality_and_preserves_all_vertex_streams() {
    let (_directory, ctx) = workspace();
    let mut object = grid(true);
    // The existing POSITION payload also serves as a nonzero synthetic sparse morph.
    let mut extras = STANDARD
        .decode(
            object["buffers"][0]["uri"]
                .as_str()
                .unwrap()
                .split_once(',')
                .unwrap()
                .1,
        )
        .unwrap();
    let data_offset = extras.len();
    extras.extend_from_slice(&[78, 0, 0, 0]);
    for component in [0.75_f32, -0.5, 1.25] {
        extras.extend_from_slice(&component.to_le_bytes());
    }
    object["bufferViews"].as_array_mut().unwrap().extend([
        json!({"buffer": 0, "byteOffset": data_offset, "byteLength": 1}),
        json!({"buffer": 0, "byteOffset": data_offset + 4, "byteLength": 12}),
    ]);
    object["buffers"][0]["byteLength"] = json!(extras.len());
    object["buffers"][0]["uri"] = json!(format!(
        "data:application/octet-stream;base64,{}",
        STANDARD.encode(&extras)
    ));
    object["accessors"].as_array_mut().unwrap().push(json!({
        "componentType": 5126, "count": 81, "type": "VEC3", "min": [0.0,-0.5,0.0], "max": [0.75,0.0,1.25],
        "sparse": {"count": 1, "indices": {"bufferView": 2, "componentType": 5121}, "values": {"bufferView": 3}}
    }));
    object["meshes"][0]["primitives"][0]["targets"] = json!([{"POSITION": 3}]);
    write(&ctx, "mesh.gltf", &object);
    let original = load_test(&ctx, "mesh.gltf");
    let original_misses = misses(&original);
    let mut expected = ordered_triangles(&original);
    expected.sort_unstable();
    let first = prune_and_apply(&ctx, "mesh.gltf");
    assert_eq!(first.results[0].primitives_reordered, 1);
    let optimized = load_test(&ctx, "mesh.gltf");
    let mut actual = ordered_triangles(&optimized);
    actual.sort_unstable();
    assert_eq!(expected, actual);
    assert!(misses(&optimized) < original_misses);
    assert!(!prune(&ctx, "mesh.gltf").results[0].changed);
}

#[test]
fn blend_triangle_order_is_preserved_while_vertices_are_reordered() {
    let (_directory, ctx) = workspace();
    let mut object = grid(true);
    object["materials"] = json!([{"alphaMode": "BLEND"}]);
    object["meshes"][0]["primitives"][0]["material"] = json!(0);
    write(&ctx, "mesh.gltf", &object);
    let expected = ordered_triangles(&load_test(&ctx, "mesh.gltf"));
    let output = prune_and_apply(&ctx, "mesh.gltf");
    assert_eq!(output.results[0].primitives_reordered, 1);
    assert_eq!(expected, ordered_triangles(&load_test(&ctx, "mesh.gltf")));
}

#[test]
fn simplification_obeys_triangle_and_error_budgets() {
    let (_directory, ctx) = workspace();
    write(&ctx, "mesh.gltf", &grid(false));
    let output = GltfSimplify
        .run(
            &ctx,
            SimplifyInput {
                triangles: Some(64),
                error: Some(0.01),
                ..simplify_input("mesh.gltf")
            },
        )
        .unwrap();
    assert_eq!(output.results[0].triangles_before, 128);
    assert_eq!(output.results[0].target_met, Some(true));
    assert!(output.results[0].max_relative_error.unwrap() <= 0.01);
    changes::apply(&output.changes, &ctx).unwrap();
    let model = load_test(&ctx, "mesh.gltf");
    assert_eq!(
        ordered_triangles(&model).len() as u64,
        output.results[0].triangles_after
    );
    let topology_floor = GltfSimplify
        .run(
            &ctx,
            SimplifyInput {
                triangles: Some(1),
                error: Some(0.0),
                ..simplify_input("mesh.gltf")
            },
        )
        .unwrap();
    assert!(topology_floor.results[0].triangles_after > 1);
    assert_eq!(topology_floor.results[0].target_met, Some(false));
}

#[test]
fn lod_outputs_are_independent_self_contained_assets() {
    let (_directory, ctx) = workspace();
    write(&ctx, "mesh.gltf", &grid(false));
    let output = GltfSimplify
        .run(
            &ctx,
            SimplifyInput {
                lod: vec![64, 32],
                error: Some(0.01),
                allow_unsafe: true,
                ..simplify_input("mesh.gltf")
            },
        )
        .unwrap();
    assert_eq!(output.results.len(), 2);
    assert!(!output.force_preview());
    for result in &output.results {
        assert_eq!(result.triangles_before, 128);
        assert_eq!(result.target_met, Some(true));
    }
    changes::apply(&output.changes, &ctx).unwrap();
    assert_eq!(ordered_triangles(&load_test(&ctx, "mesh.gltf")).len(), 128);
    for target in [32, 64] {
        let model = load_test(&ctx, &format!("mesh.lod-{target}.glb"));
        assert!(model.is_glb);
        assert!(model.json["buffers"][0]["uri"].is_null());
        let triangles = ordered_triangles(&model).len();
        assert!((1..=target).contains(&triangles), "{triangles}");
    }
}

#[test]
fn cli_simplification_previews_unless_unsafe_writes_are_allowed() {
    let (directory, ctx) = workspace();
    write(&ctx, "mesh.gltf", &grid(false));
    let original = fs::read(ctx.root().join("mesh.gltf")).unwrap();
    let registry = tinker_testkit::registry(register);
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let args = [
        "tinker",
        "--root",
        directory.path().to_str().unwrap(),
        "gltf",
        "simplify",
        "mesh.gltf",
        "--triangles",
        "64",
    ];
    let status = cli::run(&registry, args, &mut stdout, &mut stderr);
    assert!(matches!(status, Exit::Success));
    assert_eq!(fs::read(ctx.root().join("mesh.gltf")).unwrap(), original);
    let status = cli::run(
        &registry,
        args.into_iter().chain(["--allow-unsafe"]),
        &mut stdout,
        &mut stderr,
    );
    assert!(matches!(status, Exit::Success));
    assert_ne!(fs::read(ctx.root().join("mesh.gltf")).unwrap(), original);
}

#[test]
fn unknown_extensions_and_existing_outputs_are_refused() {
    let (_directory, ctx) = workspace();
    let mut object = grid(false);
    object["extensionsUsed"] = json!(["TEST_reference"]);
    object["extensions"] = json!({"TEST_reference": {"accessor": 1}});
    write(&ctx, "mesh.gltf", &object);
    let error = GltfPrune
        .run(
            &ctx,
            PruneInput {
                path: "mesh.gltf".into(),
                output: None,
            },
        )
        .unwrap_err();
    assert!(error.to_string().contains("TEST_reference"));

    write(&ctx, "mesh.gltf", &grid(false));
    let existing = ctx.root().join("existing.glb");
    fs::write(&existing, "existing file").unwrap();
    for rejected in [existing, PathBuf::from("../outside.glb")] {
        let result = GltfPrune.run(
            &ctx,
            PruneInput {
                path: "mesh.gltf".into(),
                output: Some(rejected),
            },
        );
        assert!(result.is_err());
    }
}

#[test]
fn standalone_glb_embeds_external_buffers_and_images() {
    let (_directory, ctx) = workspace();
    let mut object = grid(true);
    let buffer = STANDARD
        .decode(
            object["buffers"][0]["uri"]
                .as_str()
                .unwrap()
                .split_once(',')
                .unwrap()
                .1,
        )
        .unwrap();
    let png = STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+j8X8AAAAASUVORK5CYII=").unwrap();
    object["buffers"][0]["uri"] = json!("mesh%20data.bin");
    object["images"] = json!([{"uri": "mesh%20texture.png"}]);
    object["textures"] = json!([{"source": 0}]);
    object["materials"] = json!([{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}]);
    object["meshes"][0]["primitives"][0]["material"] = json!(0);
    let mesh_data = ctx.root().join("mesh data.bin");
    let texture = ctx.root().join("mesh texture.png");
    fs::write(&mesh_data, &buffer).unwrap();
    fs::write(&texture, &png).unwrap();
    fs::create_dir(ctx.root().join("build")).unwrap();
    write(&ctx, "mesh.gltf", &object);
    let output = GltfPrune
        .run(
            &ctx,
            PruneInput {
                path: "mesh.gltf".into(),
                output: Some("build/mesh.glb".into()),
            },
        )
        .unwrap();
    changes::apply(&output.changes, &ctx).unwrap();
    assert_eq!(fs::read(&mesh_data).unwrap(), buffer);
    assert_eq!(fs::read(&texture).unwrap(), png);
    fs::remove_file(mesh_data).unwrap();
    fs::remove_file(texture).unwrap();
    let standalone = load_test(&ctx, "build/mesh.glb");
    let image = standalone.document.images().next().unwrap();
    let gltf::image::Source::View { view, mime_type } = image.source() else {
        panic!("standalone image is not embedded")
    };
    assert_eq!(mime_type, "image/png");
    assert_eq!(standalone.view_bytes(view).unwrap(), png);
    assert_eq!(ordered_triangles(&standalone).len(), 128);
}

#[test]
fn primary_replacements_check_the_source_before_any_lod_is_written() {
    let (_directory, ctx) = workspace();
    write(&ctx, "mesh.gltf", &grid(false));
    let output = GltfSimplify
        .run(
            &ctx,
            SimplifyInput {
                triangles: Some(64),
                lod: vec![32],
                allow_unsafe: true,
                ..simplify_input("mesh.gltf")
            },
        )
        .unwrap();
    assert!(matches!(
        output.changes.0.as_slice(),
        [Change::Create { .. }, Change::ReplaceIfUnchanged { .. }]
    ));
    let source = ctx.root().join("mesh.gltf");
    fs::write(&source, "newer contents").unwrap();
    let error = changes::apply(&output.changes, &ctx).unwrap_err();
    assert!(error.to_string().contains("changed since planning"));
    assert_eq!(fs::read_to_string(source).unwrap(), "newer contents");
    assert!(!ctx.root().join("mesh.lod-32.glb").exists());
}

#[test]
fn unused_buffer_ranges_are_removed_without_touching_external_files() {
    let (_directory, ctx) = workspace();
    let mut object = grid(false);
    let mut buffer = STANDARD
        .decode(
            object["buffers"][0]["uri"]
                .as_str()
                .unwrap()
                .split_once(',')
                .unwrap()
                .1,
        )
        .unwrap();
    let used = buffer.len();
    buffer.extend_from_slice(b"unused region");
    object["meshes"][0]["primitives"][0]["mode"] = json!(5);
    object["buffers"] = json!([
        {"uri": "sidecar.bin", "byteLength": buffer.len(), "name": "Geometry"},
        {"uri": "data:application/octet-stream;base64,AQIDBA==", "byteLength": 4}
    ]);
    let path = ctx.root().join("sidecar.bin");
    fs::write(&path, &buffer).unwrap();
    write(&ctx, "mesh.gltf", &object);
    assert!(prune_and_apply(&ctx, "mesh.gltf").results[0].changed);
    let model = load_test(&ctx, "mesh.gltf");
    assert_eq!(model.buffers, [buffer[..used].to_vec()]);
    assert_eq!(model.json["buffers"][0]["name"], "Geometry");
    assert_eq!(fs::read(path).unwrap(), buffer);
    assert!(!prune(&ctx, "mesh.gltf").results[0].changed);
}

#[test]
fn remapping_checks_stream_lengths_before_expanding_implicit_zeroes() {
    let (_directory, ctx) = workspace();
    let mut object = grid(true);
    object["accessors"][1] = json!({"count": u32::MAX, "componentType": 5126, "type": "VEC2"});
    write(&ctx, "mesh.gltf", &object);
    let error = GltfPrune
        .run(
            &ctx,
            PruneInput {
                path: "mesh.gltf".into(),
                output: None,
            },
        )
        .unwrap_err();
    assert!(error.to_string().contains("expected 81"), "{error}");
}

fn transform(ctx: &Ctx, operation: &str, input: &str, output: &str, args: &[&str]) {
    let mut command = if let Some(program) = std::env::var_os("GLTF_TRANSFORM") {
        Process::new(program)
    } else if cfg!(windows) {
        // Package managers can expose an npm binary as a .cmd wrapper on Windows.
        let mut runner = Process::new("cmd.exe");
        runner.args(["/D", "/C", "gltf-transform"]);
        runner
    } else {
        Process::new("gltf-transform")
    };
    let output = command
        .current_dir(ctx.root())
        .args([operation, input, output])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "requires the independent glTF Transform CLI"]
fn gltf_transform_agrees_on_removing_unused_objects_and_merging_duplicates() {
    let (_directory, ctx) = workspace();
    let mut object = grid(true);
    object["nodes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "Unused"}));
    object["materials"] = json!([
        {"pbrMetallicRoughness": {"baseColorFactor": [0.5, 0.25, 0.25, 1.0]}},
        {"pbrMetallicRoughness": {"baseColorFactor": [0.5, 0.25, 0.25, 1.0]}}
    ]);
    let mut duplicate = object["meshes"][0]["primitives"][0].clone();
    duplicate["material"] = json!(1);
    duplicate["attributes"]["POSITION"] = json!(3);
    object["meshes"][0]["primitives"][0]["material"] = json!(0);
    object["meshes"][0]["primitives"]
        .as_array_mut()
        .unwrap()
        .push(duplicate);
    let position = object["accessors"][0].clone();
    object["accessors"].as_array_mut().unwrap().push(position);
    write(&ctx, "mesh.gltf", &object);

    transform(&ctx, "dedup", "mesh.gltf", "dedup.glb", &[]);
    transform(
        &ctx,
        "prune",
        "dedup.glb",
        "reference.glb",
        &["--keep-attributes", "true"],
    );
    prune_and_apply(&ctx, "mesh.gltf");
    let expected = load_test(&ctx, "reference.glb");
    let actual = load_test(&ctx, "mesh.gltf");
    for collection in ["nodes", "materials", "accessors"] {
        let size = |model: &Model| model.json[collection].as_array().unwrap().len();
        assert_eq!(size(&actual), size(&expected), "{collection}");
    }
}

#[test]
#[ignore = "requires the independent glTF Transform CLI"]
fn gltf_transform_agrees_on_reorder_and_planar_simplification() {
    let (_directory, ctx) = workspace();
    write(&ctx, "mesh.gltf", &grid(true));
    transform(&ctx, "reorder", "mesh.gltf", "reference-reorder.glb", &[]);
    transform(
        &ctx,
        "simplify",
        "mesh.gltf",
        "reference-simplify.glb",
        &["--ratio", "0.5", "--error", "0.01"],
    );
    let reordered = GltfPrune
        .run(
            &ctx,
            PruneInput {
                path: "mesh.gltf".into(),
                output: Some("reorder.glb".into()),
            },
        )
        .unwrap();
    changes::apply(&reordered.changes, &ctx).unwrap();
    let simplified = GltfSimplify
        .run(
            &ctx,
            SimplifyInput {
                triangles: Some(64),
                error: Some(0.01),
                output: Some("simplify.glb".into()),
                ..simplify_input("mesh.gltf")
            },
        )
        .unwrap();
    changes::apply(&simplified.changes, &ctx).unwrap();
    let mut actual = ordered_triangles(&load_test(&ctx, "reorder.glb"));
    let mut expected = ordered_triangles(&load_test(&ctx, "reference-reorder.glb"));
    for triangles in [&mut actual, &mut expected] {
        triangles.sort_unstable();
    }
    assert_eq!(actual, expected);
    let actual = ordered_triangles(&load_test(&ctx, "simplify.glb")).len();
    let expected = ordered_triangles(&load_test(&ctx, "reference-simplify.glb")).len();
    assert_eq!(actual, expected);
}

use std::fs;
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::json;
use tinker_core::Exit;

use super::*;

#[test]
fn active_scene_and_lod_profiles_count_instances_and_topology() {
    let mut model = document();
    model["extensionsUsed"] = json!(["MSFT_lod", "EXT_mesh_gpu_instancing"]);
    model["scenes"] = json!([{"nodes": [3]}, {"nodes": [0, 2]}]);
    model["scene"] = json!(1);
    model["nodes"] = json!([
        {"mesh": 0, "extensions": {"MSFT_lod": {"ids": [1]}}},
        {"mesh": 1},
        {"mesh": 0, "extensions": {"EXT_mesh_gpu_instancing": {"attributes": {"TRANSLATION": 2}}}},
        {"mesh": 0}
    ]);
    append(
        &mut model["meshes"],
        json!({"primitives":[{"attributes":{"POSITION":1}}]}),
    );
    model["accessors"] = json!([position(4), position(3), position(2)]);
    let root = fixture(
        &model,
        r#"
        [gltf.check]
        profile = "preview"
        [gltf.check.profiles.preview]
        max_vertices = 11
        max_triangles = 5
        max_draw_calls = 1
        [gltf.check.profiles.preview.lods."1"]
        max_vertices = 10
        max_triangles = 4
        max_draw_calls = 2
        [gltf.check.profiles.preview.lods."2"]
        max_vertices = 1
        [gltf.check.profiles.review]
        max_vertices = 12
    "#,
    );
    let (exit, report) = cli(root.path(), &["gltf", "check"]);
    assert_eq!(exit, Exit::Findings, "{report}");
    for expected in [
        "#/scenes/1: error[gltf/budget-vertices]: active scene uses 12 vertices",
        "#/scenes/1: error[gltf/budget-triangles]: active scene uses 6 triangles",
        "#/scenes/1: error[gltf/budget-draw-calls]: active scene uses 2 draw calls",
        "#/scenes/1: error[gltf/budget-vertices]: LOD 1 uses 11 vertices",
        "#/scenes/1: error[gltf/budget-triangles]: LOD 1 uses 5 triangles",
    ] {
        assert!(
            report.contains(expected),
            "missing {expected} from {report}"
        );
    }
    assert!(!report.contains("LOD 1 uses 2 draw calls"), "{report}");
    assert!(!report.contains("LOD 2"), "{report}");
    let (exit, report) = cli(root.path(), &["gltf", "check", "--profile", "review"]);
    assert_eq!(exit, Exit::Success, "{report}");
    let (exit, report) = cli(root.path(), &["gltf", "check", "--profile", "missing"]);
    assert_eq!(exit, Exit::Usage, "{report}");
    assert!(
        report.contains("unknown glTF check profile `missing`"),
        "{report}"
    );
    let (exit, report) = cli(root.path(), &["check", "model.gltf"]);
    assert_eq!(exit, Exit::Findings, "{report}");
    assert!(report.contains("active scene uses 12 vertices"), "{report}");
}

#[test]
fn scene_less_models_use_hierarchy_roots_for_budgets_and_scale() {
    let mut model = document();
    let fields = model.as_object_mut().unwrap();
    fields.remove("scene");
    fields.remove("scenes");
    model["nodes"] = json!([
        {"children": [1, 2], "scale": [2, 2, 2]},
        {"mesh": 0},
        {"mesh": 0}
    ]);
    let root = fixture(
        &model,
        r#"
        [gltf.check]
        profile = "preview"
        [gltf.check.profiles.preview]
        max_vertices = 7
        max_triangles = 3
        max_draw_calls = 1
        require_unit_root_scale = true
        "#,
    );
    let (exit, report) = cli(root.path(), &["gltf", "check"]);
    assert_eq!(exit, Exit::Findings, "{report}");
    for expected in [
        "#/nodes: error[gltf/budget-vertices]: active scene uses 8 vertices",
        "#/nodes: error[gltf/budget-triangles]: active scene uses 4 triangles",
        "#/nodes: error[gltf/budget-draw-calls]: active scene uses 2 draw calls",
        "#/nodes/0: error[gltf/root-scale]",
    ] {
        assert!(
            report.contains(expected),
            "missing {expected} from {report}"
        );
    }
    assert!(!report.contains("gltf/unused-node"), "{report}");

    let (exit, report) = cli(
        root.path(),
        &["gltf", "density", "model.gltf", "--format", "json"],
    );
    assert_eq!(exit, Exit::Success, "{report}");
    let report: Value = serde_json::from_str(&report).unwrap();
    assert_eq!(report["scene"], Value::Null);
    assert_eq!(report["total_triangles"], 4);
}

#[test]
fn invalid_core_hierarchies_and_non_affine_matrices_are_rejected() {
    let mut model = document();
    // A root may appear in multiple scenes, but only once within each scene.
    model["scenes"] = json!([{"nodes": [0]}, {"nodes": [0]}]);
    let root = fixture(&model, "");
    let (exit, report) = cli(root.path(), &["gltf", "check"]);
    assert_eq!(exit, Exit::Success, "{report}");

    for (nodes, scenes, expected) in [
        (
            json!([{"mesh": 0}, {"children": [2]}, {"children": [1]}]),
            json!([{"nodes": [0]}]),
            "node hierarchy contains a cycle",
        ),
        (
            json!([{"children": [2]}, {"children": [2]}, {"mesh": 0}]),
            json!([{"nodes": [0, 1]}]),
            "node 2 occurs more than once in the node hierarchy",
        ),
        (
            json!([{"mesh": 0}]),
            json!([{"nodes": [0, 0]}]),
            "scene 0 lists root node 0 more than once",
        ),
        (
            json!([{"children": [1]}, {"mesh": 0}]),
            json!([{"nodes": [0]}, {"nodes": [1]}]),
            "scene 1 root node 1 is also a child node",
        ),
        (
            json!([{"mesh": 0, "matrix": [1, 0, 0, 1, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]}]),
            json!([{"nodes": [0]}]),
            "node 0 has a non-affine or non-finite matrix",
        ),
    ] {
        model["nodes"] = nodes;
        model["scenes"] = scenes;
        let root = fixture(&model, "");
        let (exit, report) = cli(root.path(), &["gltf", "check"]);
        assert_eq!(exit, Exit::Findings, "{report}");
        assert!(report.contains("error[gltf/read-model]"), "{report}");
        assert!(
            report.contains(expected),
            "missing {expected} from {report}"
        );
        let (exit, report) = cli(root.path(), &["gltf", "density", "model.gltf"]);
        assert_eq!(exit, Exit::Failure, "{report}");
        assert!(
            report.contains(expected),
            "missing {expected} from {report}"
        );
    }
}

#[test]
fn unused_definitions_respect_core_and_known_extension_references() {
    let mut model = document();
    model["extensionsUsed"] = json!([
        "MSFT_lod",
        "EXT_mesh_gpu_instancing",
        "KHR_materials_variants"
    ]);
    model["extensions"] = json!({"KHR_materials_variants": {"variants":[{"name":"other"}]}});
    model["nodes"] = json!([
        {"mesh": 0, "children": [1], "extensions": {"MSFT_lod": {"ids": [2]}, "EXT_mesh_gpu_instancing": {"attributes": {"TRANSLATION": 1}}}},
        {}, {}, {}
    ]);
    model["materials"] = json!([{}, {"extensions":{"MSFT_lod":{"ids":[2]}}}, {}, {}]);
    model["meshes"][0]["primitives"][0]["material"] = json!(0);
    model["meshes"][0]["primitives"][0]["extensions"] = json!({
        "KHR_materials_variants": {"mappings": [{"material": 1, "variants": [0]}]}
    });
    model["accessors"] = json!([position(4), position(1), position(1)]);
    let root = fixture(&model, "");
    let (exit, report) = cli(root.path(), &["gltf", "check"]);
    assert_eq!(exit, Exit::Success, "{report}");
    for (pointer, code) in [
        ("/nodes/3", "unused-node"),
        ("/materials/3", "unused-material"),
        ("/accessors/2", "unused-accessor"),
    ] {
        assert!(
            report.contains(&format!("#{pointer}: warning[gltf/{code}]")),
            "{report}"
        );
    }
    assert_eq!(
        report.matches("warning[gltf/unused-").count(),
        3,
        "{report}"
    );
}

#[test]
fn tangent_and_root_policies_apply_only_as_configured() {
    let mut model = document();
    model["nodes"][0]["scale"] = json!([2, 2, 2]);
    model["nodes"][0]["rotation"] = json!([
        std::f64::consts::FRAC_1_SQRT_2,
        0,
        0,
        std::f64::consts::FRAC_1_SQRT_2
    ]);
    add_ktx2_texture(&mut model);
    model["materials"] = json!([{"normalTexture":{"index":0}}]);
    model["meshes"][0]["primitives"][0]["material"] = json!(0);
    let config = r"
        [gltf.check.profiles.target]
        require_tangents = true
        require_unit_root_scale = true
        require_y_up = true
    ";
    let root = fixture(&model, config);
    let (exit, report) = cli(root.path(), &["gltf", "check"]);
    assert_eq!(exit, Exit::Success, "{report}");
    assert!(
        report.contains("warning[gltf/missing-tangents]"),
        "{report}"
    );
    assert!(
        !report.contains("root-scale") && !report.contains("up-axis"),
        "{report}"
    );
    let (exit, report) = cli(root.path(), &["gltf", "check", "--profile", "target"]);
    assert_eq!(exit, Exit::Findings, "{report}");
    for code in ["missing-tangents", "root-scale", "up-axis"] {
        assert!(report.contains(&format!("error[gltf/{code}]")), "{report}");
    }
}

#[test]
fn triangle_lists_strips_and_fans_report_exact_degenerate_counts() {
    let mut model = document();
    let mut data = positions();
    data.extend([0, 1, 2, 0, 0, 1]);
    model["buffers"][0] = data_buffer(&data);
    append(
        &mut model["bufferViews"],
        json!({"buffer":0,"byteOffset":48,"byteLength":6}),
    );
    append(
        &mut model["accessors"],
        json!({"bufferView":1,"componentType":5121,"count":6,"type":"SCALAR"}),
    );
    model["meshes"][0]["primitives"] = json!([
        {"attributes":{"POSITION":0},"indices":1},
        {"attributes":{"POSITION":0},"mode":5},
        {"attributes":{"POSITION":0},"mode":6},
        {"attributes":{"POSITION":0},"mode":1}
    ]);
    let root = fixture(&model, "");
    let (exit, report) = cli(root.path(), &["gltf", "check"]);
    assert_eq!(exit, Exit::Success, "{report}");
    for primitive in 0..3 {
        assert!(report.contains(&format!("#/meshes/0/primitives/{primitive}: warning[gltf/degenerate-triangle]: primitive contains 1")), "{report}");
    }
    assert!(!report.contains("#/meshes/0/primitives/3"), "{report}");
}

#[test]
fn texture_profiles_read_alternate_sources_and_required_extensions() {
    use image::{ExtendedColorType, ImageEncoder as _, codecs::webp::WebPEncoder};

    let mut model = document();
    add_ktx2_texture(&mut model);
    append(&mut model["extensionsUsed"], json!("EXT_texture_webp"));
    append(&mut model["images"], json!({"uri":"texture.webp"}));
    append(
        &mut model["textures"],
        json!({"extensions":{"EXT_texture_webp":{"source":1}}}),
    );
    let root = fixture(
        &model,
        r#"
        [gltf.check]
        profile = "target"
        [gltf.check.profiles.target]
        max_texture_width = 128
        max_texture_height = 64
        texture_formats = ["webp"]
        supported_required_extensions = []
    "#,
    );
    let mut webp = Vec::new();
    WebPEncoder::new_lossless(&mut webp)
        .write_image(&[0_u8; 129 * 4], 129, 1, ExtendedColorType::Rgba8)
        .unwrap();
    fs::write(root.path().join("texture.webp"), webp).unwrap();
    let (exit, report) = cli(root.path(), &["gltf", "check"]);
    assert_eq!(exit, Exit::Findings, "{report}");
    for expected in [
        "#/images/0: error[gltf/budget-texture-width]: texture width of 256 px",
        "#/images/0: error[gltf/budget-texture-height]: texture height of 128 px",
        "#/images/0: error[gltf/texture-format]: encoded texture format ktx2",
        "#/images/1: error[gltf/budget-texture-width]: texture width of 129 px",
        "#/extensionsRequired/0: error[gltf/required-extension]: target profile does not support required extension KHR_texture_basisu",
    ] {
        assert!(
            report.contains(expected),
            "missing {expected} from {report}"
        );
    }
    assert!(
        !report.contains("#/images/1: error[gltf/texture-format]"),
        "{report}"
    );
}

#[test]
fn malformed_texture_sources_are_diagnostics() {
    let mut model = document();
    model["images"] =
        json!([{}, {"bufferView": 0}, {"bufferView": 0, "mimeType":"image/png", "uri":"both.png"}]);
    model["textures"] = json!([{"source":0}, {"source":1}, {"source":2}]);
    let root = fixture(&model, "");
    let (exit, report) = cli(root.path(), &["gltf", "check"]);
    assert_eq!(exit, Exit::Findings, "{report}");
    for index in 0..3 {
        assert!(
            report.contains(&format!("#/images/{index}: error[gltf/read-texture]")),
            "{report}"
        );
    }
}

#[test]
fn joint_budget_counts_nonzero_influences_from_each_joint_set() {
    let mut model = document();
    model["nodes"][0]["skin"] = json!(0);
    model["skins"] = json!([{"joints":[1,2,3,4,5,6,7,8]}]);
    for _ in 1..=8 {
        append(&mut model["nodes"], json!({}));
    }
    let mut data = positions();
    for (slot, components) in [[0, 1, 2, 3], [127, 64, 0, 0], [4, 5, 6, 7], [64, 0, 0, 0]]
        .into_iter()
        .enumerate()
    {
        append(
            &mut model["bufferViews"],
            json!({"buffer":0,"byteOffset":data.len(),"byteLength":16}),
        );
        for _ in 0..4 {
            data.extend(components);
        }
        let mut accessor =
            json!({"bufferView":slot + 1,"componentType":5121,"count":4,"type":"VEC4"});
        if slot % 2 == 1 {
            accessor["normalized"] = json!(true);
        }
        append(&mut model["accessors"], accessor);
    }
    model["buffers"][0] = data_buffer(&data);
    model["meshes"][0]["primitives"][0]["attributes"] =
        json!({"POSITION":0,"JOINTS_0":1,"WEIGHTS_0":2,"JOINTS_1":3,"WEIGHTS_1":4});
    let root = fixture(
        &model,
        r#"
        [gltf.check]
        profile = "two"
        [gltf.check.profiles.two]
        max_joints_per_vertex = 2
        [gltf.check.profiles.three]
        max_joints_per_vertex = 3
    "#,
    );
    let (exit, report) = cli(root.path(), &["gltf", "check"]);
    assert_eq!(exit, Exit::Findings, "{report}");
    assert!(
        report.contains(
            "error[gltf/budget-joints-per-vertex]: primitive has up to 3 nonzero joint influences"
        ),
        "{report}"
    );
    let (exit, report) = cli(root.path(), &["gltf", "check", "--profile", "three"]);
    assert_eq!(exit, Exit::Success, "{report}");
}

#[cfg(unix)]
#[test]
fn validator_findings_preserve_pointers_and_staging_contains_resources() {
    use std::os::unix::fs::PermissionsExt as _;

    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("workspace");
    fs::create_dir_all(root.join("models")).unwrap();
    fs::write(root.join("texture.png"), b"approved resource").unwrap();
    fs::write(temporary.path().join("outside.png"), b"outside workspace").unwrap();
    let asset = Path::new("models/model.gltf");
    let mut model = document();
    model["images"] = json!([{"uri":"../texture.png"}, {"uri":"../../outside.png"}]);
    fs::write(root.join(asset), serde_json::to_vec(&model).unwrap()).unwrap();
    let validator = temporary.path().join("gltf_validator");
    fs::write(&validator, r#"#!/bin/sh
        set -eu
        test "$1" = "--stdout"
        case "$4" in
            --no-validate-resources)
                grep -Fq '../../outside.png' "$5"
                printf '%s\n' '{"issues":{"numErrors":0,"messages":[]}}'
                ;;
            --validate-resources)
                grep -Fq 'images-1.png' "$5"
                ! grep -Fq 'outside.png' "$5"
                test ! -e images-1.png
                test "$(cat images-0.png)" = 'approved resource'
                printf '%s\n' '{"issues":{"numErrors":1,"messages":[{"code":"INVALID_IMAGE","severity":0,"message":"invalid image bytes","pointer":"/images/0"}]}}'
                exit 1
                ;;
            *) exit 2 ;;
        esac
    "#).unwrap();
    fs::set_permissions(&validator, fs::Permissions::from_mode(0o755)).unwrap();
    let ctx = Ctx::new(&root, Vec::new()).unwrap();
    let model = Model::load(&ctx, asset).unwrap();
    let mut report = Report::default();
    let mut findings = Findings {
        path: "models/model.gltf",
        diagnostics: &mut report.diagnostics,
    };
    validator::check(&ctx, &validator, asset, Some(&model), &mut findings).unwrap();
    assert!(report.diagnostics.iter().any(|finding| finding.code == "gltf/validator/INVALID_IMAGE"
        && finding.severity == Severity::Error
        && matches!(&finding.location, Location::Pointer { path, pointer } if path == "models/model.gltf" && pointer == "/images/0")), "{report:?}");
    assert!(report.diagnostics.iter().any(|finding| finding.code == "gltf/validator-resource"
        && matches!(&finding.location, Location::Pointer { pointer, .. } if pointer == "/images/1/uri")));
    assert_eq!(fs::read_dir(root.join("models")).unwrap().count(), 1);
}

fn fixture(model: &Value, settings: &str) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("model.gltf"),
        serde_json::to_vec(model).unwrap(),
    )
    .unwrap();
    fs::write(root.path().join("tinker.toml"), settings).unwrap();
    root
}

fn append(array: &mut Value, value: Value) {
    array.as_array_mut().unwrap().push(value);
}

fn document() -> Value {
    json!({
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "mode": 5}]}],
        "buffers": [data_buffer(&positions())],
        "bufferViews": [{"buffer": 0, "byteLength": 48}],
        "accessors": [position(4)]
    })
}

fn position(count: usize) -> Value {
    json!({"bufferView":0, "componentType":5126, "count":count, "type":"VEC3", "min":[0,0,0], "max":[1,1,0]})
}

fn positions() -> Vec<u8> {
    [0_f32, 0., 0., 1., 0., 0., 0., 1., 0., 0., 1., 0.]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect()
}

fn data_buffer(bytes: &[u8]) -> Value {
    json!({"byteLength":bytes.len(), "uri":format!("data:application/octet-stream;base64,{}", STANDARD.encode(bytes))})
}

fn add_ktx2_texture(model: &mut Value) {
    let mut bytes = [0; 80];
    bytes[..12].copy_from_slice(b"\xABKTX 20\xBB\r\n\x1A\n");
    bytes[20..24].copy_from_slice(&256_u32.to_le_bytes());
    bytes[24..28].copy_from_slice(&128_u32.to_le_bytes());
    model["extensionsUsed"] = json!(["KHR_texture_basisu"]);
    model["extensionsRequired"] = json!(["KHR_texture_basisu"]);
    model["images"] = json!([{"uri":format!("data:image/ktx2;base64,{}", STANDARD.encode(bytes))}]);
    model["textures"] = json!([{"extensions":{"KHR_texture_basisu":{"source":0}}}]);
}

fn cli(root: &Path, args: &[&str]) -> (Exit, String) {
    let registry = tinker_testkit::registry(crate::register);
    let mut output = Vec::new();
    let mut errors = Vec::new();
    let command = ["tinker", "--root", root.to_str().unwrap()]
        .into_iter()
        .chain(args.iter().copied());
    let exit = tinker_core::cli::run(&registry, command, &mut output, &mut errors);
    output.extend(errors);
    (exit, String::from_utf8(output).unwrap())
}

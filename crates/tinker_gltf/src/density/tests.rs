use std::fs;
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;

const FIXTURE: &[u8] = include_bytes!("../../tests/fixtures/gltf-density/scaled/model.gltf");

fn source() -> Value {
    serde_json::from_slice(FIXTURE).unwrap()
}

fn workspace() -> (TempDir, Ctx) {
    let workspace = tempfile::tempdir().unwrap();
    let ctx = Ctx::new(workspace.path(), Vec::new()).unwrap();
    (workspace, ctx)
}

fn analyze_source(source: &Value, scene: Option<usize>) -> Result<Output, Error> {
    let (workspace, ctx) = workspace();
    fs::write(workspace.path().join("model.gltf"), source.to_string()).unwrap();
    Density.run(
        &ctx,
        Input {
            model: "model.gltf".into(),
            scene,
            voxel_resolution: 4,
        },
    )
}

fn approximately(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= 1e-10,
        "expected {expected}, got {actual}"
    );
}

#[test]
fn node_instances_inherit_parent_transforms_and_rank_by_triangle_share() {
    let mut source = source();
    source["accessors"].as_array_mut().unwrap().push(json!({"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [0, 0, 0], "max": [3, 4, 0]}));
    source["meshes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"primitives": [{"attributes": {"POSITION": 1}, "mode": 5}]}));
    source["nodes"] = json!([
        {"translation": [10, 20, 30], "scale": [2, 3, 1], "children": [1]},
        {"mesh": 0, "scale": [1, 2, 1]},
        {"mesh": 1},
        {"mesh": 0},
        {"mesh": 0}
    ]);
    source["scenes"] = json!([{"nodes": [4]}, {"nodes": [0, 2, 3]}]);
    source["scene"] = json!(1);

    let output = analyze_source(&source, None).unwrap();
    assert_eq!(output.scene, Some(1));
    assert_eq!(output.total_triangles, 4);
    assert_eq!(
        output
            .nodes
            .iter()
            .map(|node| node.node)
            .collect::<Vec<_>>(),
        [2, 1, 3]
    );
    approximately(output.nodes[0].triangle_share, 0.5);
    approximately(output.nodes[1].triangle_share, 0.25);
    let bounds = output.nodes[1].stats.bounds.unwrap();
    assert_eq!(bounds.min, [10.0, 20.0, 30.0]);
    assert_eq!(bounds.max, [16.0, 44.0, 30.0]);
    approximately(output.nodes[1].stats.surface_area, 72.0);
    approximately(output.nodes[2].stats.surface_area, 6.0);
    approximately(output.meshes[0].stats.surface_area, 6.0);

    let alternate = analyze_source(&source, Some(0)).unwrap();
    assert_eq!(alternate.total_triangles, 1);
    assert_eq!(alternate.nodes[0].node, 4);
    assert_eq!(alternate.meshes.len(), 2);
    source.as_object_mut().unwrap().remove("scene");
    assert_eq!(analyze_source(&source, None).unwrap().scene, Some(0));
}

#[test]
fn bounding_box_area_surface_area_and_edge_distribution_are_independent() {
    let stats = &analyze_source(&source(), None).unwrap().meshes[0].stats;
    assert_eq!(stats.triangles, 1);
    approximately(stats.bounding_box_area, 24.0);
    approximately(stats.surface_area, 6.0);
    approximately(stats.triangles_per_bounding_box_area.unwrap(), 1.0 / 24.0);
    approximately(stats.triangles_per_surface_area.unwrap(), 1.0 / 6.0);
    let edges = stats.edge_lengths.as_ref().unwrap();
    approximately(edges.minimum, 3.0);
    approximately(edges.maximum, 5.0);
    approximately(edges.mean, 4.0);
    assert_eq!(edges.histogram, [1, 0, 0, 0, 1, 0, 0, 1]);
}

#[test]
fn rotating_an_offset_mesh_preserves_small_edges_and_surface_area() {
    let mut source = source();
    let positions = [[0.0_f32, 1e20, 0.0], [1.0, 1e20, 0.0], [0.0, 1e20, 1.0]];
    let bytes: Vec<u8> = positions
        .into_iter()
        .flatten()
        .flat_map(f32::to_le_bytes)
        .collect();
    source["buffers"][0] = json!({"byteLength": bytes.len(), "uri": format!("data:application/octet-stream;base64,{}", STANDARD.encode(bytes))});
    source["bufferViews"][0]["byteLength"] = json!(36);
    source["accessors"][0]["min"] = json!([0.0_f32, 1e20, 0.0]);
    source["accessors"][0]["max"] = json!([1.0_f32, 1e20, 1.0]);
    source["nodes"][0] = json!({"mesh": 0, "matrix": [
         0.5, 0.5, 0, 0,
        -0.5, 0.5, 0, 0,
           0,   0, 1, 0,
           0,   0, 0, 1
    ]});

    let output = analyze_source(&source, None).unwrap();
    let stats = &output.nodes[0].stats;
    assert_eq!(stats.degenerate_triangles, 0);
    approximately(stats.surface_area, 0.5_f64.sqrt() / 2.0);
    approximately(stats.bounding_box_area, 2.5);
    approximately(stats.edge_lengths.as_ref().unwrap().minimum, 0.5_f64.sqrt());
}

#[test]
fn strips_and_fans_expand_to_triangles_and_lines_are_skipped() {
    let mut source = source();
    source["accessors"][0]["count"] = json!(4);
    source["meshes"][0]["primitives"] = json!([
        {"attributes": {"POSITION": 0}, "mode": 5},
        {"attributes": {"POSITION": 0}, "mode": 6},
        {"attributes": {"POSITION": 0}, "mode": 1}
    ]);
    let output = analyze_source(&source, None).unwrap();
    let mesh = &output.meshes[0].stats;
    assert_eq!(mesh.triangles, 4);
    approximately(mesh.surface_area, 24.0);
    assert_eq!(
        mesh.edge_lengths
            .as_ref()
            .unwrap()
            .histogram
            .iter()
            .sum::<u64>(),
        12
    );
    assert_eq!(
        mesh.voxel_clusters
            .iter()
            .map(|cluster| cluster.triangles)
            .sum::<usize>(),
        4
    );
}

#[test]
fn the_voxel_grid_joins_face_neighbors_and_preserves_separate_clusters() {
    let mut grid = VoxelGrid::new(8);
    for cell in [[0, 0, 0], [1, 0, 0], [1, 0, 0], [2, 1, 0]] {
        grid.insert(cell);
    }
    let clusters = grid.clusters();
    assert_eq!(clusters.len(), 2);
    assert_eq!(clusters[0].min_cell, [0, 0, 0]);
    assert_eq!(clusters[0].max_cell, [1, 0, 0]);
    assert_eq!(clusters[0].voxels, 2);
    assert_eq!(clusters[0].triangles, 3);
    assert_eq!(clusters[0].peak_cell_triangles, 2);
    assert_eq!(clusters[1].min_cell, [2, 1, 0]);
}

#[test]
fn degenerate_triangles_are_counted_with_null_densities() {
    let mut source = source();
    source["nodes"][0]["scale"] = json!([0, 0, 0]);
    source.as_object_mut().unwrap().remove("scenes");
    source.as_object_mut().unwrap().remove("scene");
    let output = analyze_source(&source, None).unwrap();
    assert_eq!(output.scene, None);
    let stats = &output.nodes[0].stats;
    assert_eq!(stats.triangles, 1);
    assert_eq!(stats.degenerate_triangles, 1);
    assert!(stats.triangles_per_bounding_box_area.is_none());
    assert!(stats.triangles_per_surface_area.is_none());
    assert_eq!(
        stats.edge_lengths.as_ref().unwrap().histogram,
        [3, 0, 0, 0, 0, 0, 0, 0]
    );
    assert_eq!(stats.voxel_clusters[0].min_cell, [0, 0, 0]);
}

#[test]
fn invalid_references_and_short_accessors_fail_without_panicking() {
    let mut source = source();
    source["meshes"][0]["primitives"][0]["attributes"]["POSITION"] = json!(19);
    assert!(
        analyze_source(&source, None)
            .unwrap_err()
            .to_string()
            .contains("index out of bounds")
    );

    source["meshes"][0]["primitives"][0]["attributes"]["POSITION"] = json!(0);
    source["bufferViews"][0]["byteLength"] = json!(35);
    assert!(
        analyze_source(&source, None)
            .unwrap_err()
            .to_string()
            .contains("extends beyond its buffer view")
    );
}

#[test]
fn out_of_range_indices_and_primitive_restart_values_fail() {
    let mut source = source();
    source["buffers"]
        .as_array_mut()
        .unwrap()
        .push(json!({"byteLength": 3, "uri": "data:application/octet-stream;base64,AAED"}));
    source["bufferViews"]
        .as_array_mut()
        .unwrap()
        .push(json!({"buffer": 1, "byteLength": 3}));
    source["accessors"]
        .as_array_mut()
        .unwrap()
        .push(json!({"bufferView": 1, "componentType": 5121, "count": 3, "type": "SCALAR"}));
    source["meshes"][0]["primitives"][0]["indices"] = json!(1);
    assert!(
        analyze_source(&source, None)
            .unwrap_err()
            .to_string()
            .contains("vertex index outside POSITION")
    );

    source["buffers"][1]["uri"] = json!("data:application/octet-stream;base64,AAH/");
    source["accessors"][0]
        .as_object_mut()
        .unwrap()
        .remove("bufferView");
    source["accessors"][0]["count"] = json!(256);
    assert!(
        analyze_source(&source, None)
            .unwrap_err()
            .to_string()
            .contains("primitive restart index")
    );
}

#[test]
fn interleaved_positions_and_sparse_overrides_use_the_declared_layout() {
    let mut source = source();
    let mut bytes = Vec::new();
    for row in [
        [0.0f32, 0.0, 0.0, 99.0],
        [3.0, 0.0, 0.0, 99.0],
        [0.0, 1.0, 0.0, 99.0],
    ] {
        bytes.extend(row.into_iter().flat_map(f32::to_le_bytes));
    }
    bytes.extend([2, 0, 0, 0]);
    bytes.extend([0.0f32, 4.0, 0.0].into_iter().flat_map(f32::to_le_bytes));
    let uri = format!(
        "data:application/octet-stream;base64,{}",
        STANDARD.encode(&bytes)
    );
    source["buffers"][0] = json!({"byteLength": bytes.len(), "uri": uri});
    source["bufferViews"] = json!([
        {"buffer": 0, "byteLength": 48, "byteStride": 16},
        {"buffer": 0, "byteOffset": 48, "byteLength": 1},
        {"buffer": 0, "byteOffset": 52, "byteLength": 12}
    ]);
    source["accessors"][0]["sparse"] = json!({"count": 1, "indices": {"bufferView": 1, "componentType": 5121}, "values": {"bufferView": 2}});
    let output = analyze_source(&source, None).unwrap();
    approximately(output.meshes[0].stats.surface_area, 6.0);

    bytes[48] = 3;
    source["buffers"][0]["uri"] = json!(format!(
        "data:application/octet-stream;base64,{}",
        STANDARD.encode(&bytes)
    ));
    assert!(
        analyze_source(&source, None)
            .unwrap_err()
            .to_string()
            .contains("sparse indices must be increasing and in range")
    );
}

#[test]
fn resources_resolve_against_the_model_directory_inside_the_workspace() {
    let (workspace, ctx) = workspace();
    let directory = workspace.path().join("models");
    fs::create_dir(&directory).unwrap();
    fs::write(directory.join("model.gltf"), FIXTURE).unwrap();
    fs::write(workspace.path().join("mesh bytes.bin"), b"geometry").unwrap();
    let model = Model::load(&ctx, &directory.join("model.gltf")).unwrap();
    assert_eq!(
        model.resource(&ctx, "../mesh%20bytes.bin").unwrap(),
        b"geometry"
    );
    assert_eq!(
        model
            .resource(&ctx, "data:application/octet-stream,%00%ff+")
            .unwrap(),
        [0, 255, b'+']
    );
    for uri in [
        "https://example.com/mesh.bin",
        "/mesh.bin",
        "%5Cmesh.bin",
        "data:;base64,**",
    ] {
        assert!(
            model.resource(&ctx, uri).is_err(),
            "URI {uri} should be rejected"
        );
    }
}

#[test]
fn model_resources_cannot_escape_the_workspace() {
    let temporary = tempfile::tempdir().unwrap();
    let workspace = temporary.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    fs::write(temporary.path().join("outside.bin"), b"external").unwrap();
    fs::write(workspace.join("model.gltf"), FIXTURE).unwrap();
    let ctx = Ctx::new(&workspace, Vec::new()).unwrap();
    let model = Model::load(&ctx, Path::new("model.gltf")).unwrap();
    assert!(model.resource(&ctx, "..%2Foutside.bin").is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            temporary.path().join("outside.bin"),
            workspace.join("link.bin"),
        )
        .unwrap();
        assert!(model.resource(&ctx, "link.bin").is_err());
    }
}

#[test]
fn glb_geometry_is_read_with_its_optional_unknown_chunks() {
    let (workspace, ctx) = workspace();
    let mut source = source();
    let uri = source["buffers"][0]
        .as_object_mut()
        .unwrap()
        .remove("uri")
        .unwrap();
    let binary = STANDARD
        .decode(uri.as_str().unwrap().split_once(',').unwrap().1)
        .unwrap();
    let mut json = source.to_string().into_bytes();
    json.resize(json.len().next_multiple_of(4), b' ');
    let mut glb = b"glTF\x02\x00\x00\x00".to_vec();
    let length = u32::try_from(12 + 8 + json.len() + 8 + binary.len() + 8 + 4).unwrap();
    glb.extend(length.to_le_bytes());
    for (kind, chunk) in [
        (b"JSON", json.as_slice()),
        (b"BIN\0", binary.as_slice()),
        (b"TEST", b"data".as_slice()),
    ] {
        glb.extend(u32::try_from(chunk.len()).unwrap().to_le_bytes());
        glb.extend(kind);
        glb.extend(chunk);
    }
    let path = Path::new("packed.glb");
    fs::write(workspace.path().join(path), &glb).unwrap();
    let model = Model::load(&ctx, path).unwrap();
    assert!(model.is_glb);
    assert_eq!(model.json, source);
    assert_eq!(model.original, glb);
    let (kind, range) = &model.extra_glb_chunks[0];
    assert_eq!(kind, b"TEST");
    assert_eq!(&model.original[range.clone()], b"data");
    assert_eq!(
        analyze(&ctx, &model, "packed.glb".into(), None, 4)
            .unwrap()
            .total_triangles,
        1
    );
    fs::write(
        workspace.path().join(path),
        b"glTF\x02\x00\x00\x00\x07\x00\x00\x00",
    )
    .unwrap();
    assert!(Model::load(&ctx, path).is_err());
}

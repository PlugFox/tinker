use std::fs;
use std::path::{Path, PathBuf};

use image::{ExtendedColorType, ImageFormat, Rgba, RgbaImage};
use serde_json::{Value, json};
use tinker_core::{Exit, changes, cli};

use crate::tests::{encode_png, registry, write};

fn png(pixels: &RgbaImage) -> Vec<u8> {
    encode_png(
        pixels.as_raw(),
        pixels.width(),
        pixels.height(),
        ExtendedColorType::Rgba8,
        None,
        None,
    )
}

fn solid(root: &Path, path: &str, width: u32, height: u32, color: [u8; 4]) {
    write(
        root,
        path,
        &png(&RgbaImage::from_pixel(width, height, Rgba(color))),
    );
}

fn invoke(root: &Path, arguments: &[&str]) -> (Exit, String, String) {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let exit = cli::run(
        &registry(),
        ["tinker", "--root", root.to_str().unwrap(), "image", "atlas"]
            .into_iter()
            .chain(arguments.iter().copied()),
        &mut out,
        &mut err,
    );
    (
        exit,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

fn manifest(root: &Path, output: &str) -> Value {
    serde_json::from_slice(&fs::read(root.join(output).join("atlas.json")).unwrap()).unwrap()
}

#[test]
fn atlas_previews_both_files_and_applies_through_cli() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/image-atlas/preview");
    let preview = tinker_testkit::cli(crate::register, &fixture);
    assert_eq!(preview.exit, Exit::Success, "{}", preview.stderr);
    assert!(preview.stdout.contains("create output/page-0-"));
    assert!(preview.stdout.contains("+++ b/output/atlas.json"));
    assert!(preview.files.is_empty());

    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    write(
        root,
        "sprites/spark.png",
        &fs::read(fixture.join("sprites/spark.png")).unwrap(),
    );
    let args = [
        "sprites",
        "--output",
        "output",
        "--max-size",
        "12",
        "--format",
        "json",
    ];
    let (exit, stdout, stderr) = invoke(root, &args);
    assert_eq!(exit, Exit::Success, "{stderr}");
    let value: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(value["manifest_path"], "output/atlas.json");
    assert_eq!(value["manifest"], manifest(root, "output"));
    let page = value["manifest"]["pages"][0]["file"].as_str().unwrap();
    assert!(root.join("output").join(page).is_file());
    assert!(stderr.contains(&format!("wrote output/{page}")));
    assert!(stderr.contains("wrote output/atlas.json"));
}

#[test]
fn atlas_packs_unrotated_shelves_and_keeps_stable_workspace_sprite_ids() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    solid(root, "sprites/a/shape.png", 4, 3, [0, 0, 255, 255]);
    solid(root, "sprites/m/shape.png", 4, 3, [0, 255, 0, 255]);
    solid(root, "sprites/z/shape.png", 5, 5, [255, 0, 0, 255]);
    let options = [
        "--output",
        "sprites/output",
        "--max-size",
        "10",
        "--padding",
        "0",
        "--extrude",
        "0",
    ];
    let run = |paths: &[&str]| {
        let args = paths.iter().copied().chain(options).collect::<Vec<_>>();
        let (exit, _, stderr) = invoke(root, &args);
        assert_eq!(exit, Exit::Success, "{stderr}");
    };
    run(&["sprites/m", "sprites/z", "sprites/a"]);
    let value = manifest(root, "sprites/output");
    let file = value["pages"][0]["file"].as_str().unwrap();
    let page = fs::read(root.join("sprites/output").join(file)).unwrap();
    assert_eq!(value["version"], 1);
    assert_eq!(value["format"], "png");
    assert_eq!(
        value["pages"],
        json!([{"file": file, "width": 9, "height": 8}])
    );
    assert_eq!(
        value["sprites"],
        json!([
            {"id": "sprites/a/shape.png", "page": 0, "x": 5, "y": 0, "width": 4, "height": 3},
            {"id": "sprites/m/shape.png", "page": 0, "x": 0, "y": 5, "width": 4, "height": 3},
            {"id": "sprites/z/shape.png", "page": 0, "x": 0, "y": 0, "width": 5, "height": 5},
        ])
    );
    run(&["sprites"]);
    assert_eq!(manifest(root, "sprites/output"), value);
    assert_eq!(
        fs::read(root.join("sprites/output").join(file)).unwrap(),
        page
    );
    assert_eq!(
        fs::read_dir(root.join("sprites/output")).unwrap().count(),
        2
    );
}

#[test]
fn atlas_extracts_rgba_and_extrudes_edges_without_filling_padding() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let sprite = RgbaImage::from_fn(3, 2, |x, y| {
        let x = u8::try_from(x).unwrap();
        let y = u8::try_from(y).unwrap();
        Rgba([21 + x * 15, 51 + y * 23, 133, x * 70 + y * 31])
    });
    write(root, "scene.png", &png(&sprite));
    for (format, image_format) in [("png", ImageFormat::Png), ("webp", ImageFormat::WebP)] {
        let (exit, _, stderr) = invoke(
            root,
            &[
                "scene.png",
                "--output",
                format,
                "--page-format",
                format,
                "--padding",
                "2",
                "--extrude",
                "2",
            ],
        );
        assert_eq!(exit, Exit::Success, "{stderr}");
        let manifest = manifest(root, format);
        assert_eq!(manifest["format"], format);
        assert_eq!(
            manifest["sprites"],
            json!([
                {"id": "scene.png", "page": 0, "x": 4, "y": 4, "width": 3, "height": 2},
            ])
        );
        let file = manifest["pages"][0]["file"].as_str().unwrap();
        assert!(Path::new(file).parent().unwrap().as_os_str().is_empty());
        assert!(file.ends_with(&format!(".{format}")));
        let bytes = fs::read(root.join(format).join(file)).unwrap();
        assert_eq!(image::guess_format(&bytes).unwrap(), image_format);
        if image_format == ImageFormat::WebP {
            assert_eq!(&bytes[12..16], b"VP8L");
        }
        let page = image::load_from_memory(&bytes).unwrap().into_rgba8();
        assert_eq!(page.dimensions(), (11, 10));
        for (x, y, pixel) in page.enumerate_pixels() {
            let expected = if (2..9).contains(&x) && (2..8).contains(&y) {
                *sprite.get_pixel(x.saturating_sub(4).min(2), y.saturating_sub(4).min(1))
            } else {
                Rgba([0, 0, 0, 0])
            };
            assert_eq!(*pixel, expected, "{format} page pixel at ({x}, {y})");
        }
    }
}

#[test]
fn atlas_caps_pages_and_rounds_within_a_non_power_of_two_limit() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    solid(root, "sprites/north.png", 5, 3, [255, 255, 0, 255]);
    solid(root, "sprites/south.png", 5, 3, [0, 255, 255, 255]);
    let options = [
        "sprites",
        "--padding",
        "1",
        "--extrude",
        "0",
        "--power-of-two",
    ];
    let run = |output, limit| {
        let args = options
            .into_iter()
            .chain(["-o", output, "--max-size", limit])
            .collect::<Vec<_>>();
        invoke(root, &args)
    };
    let (exit, _, stderr) = run("output", "10");
    assert_eq!(exit, Exit::Success, "{stderr}");
    let value = manifest(root, "output");
    let pages = value["pages"].as_array().unwrap();
    assert_eq!(pages.len(), 2);
    for page in pages {
        assert_eq!(page["width"], 8);
        assert_eq!(page["height"], 8);
        let file = page["file"].as_str().unwrap();
        let image = image::open(root.join("output").join(file)).unwrap();
        assert_eq!((image.width(), image.height()), (8, 8));
    }
    assert_eq!(value["sprites"][0]["page"], 0);
    assert_eq!(value["sprites"][1]["page"], 1);
    let (exit, _, stderr) = run("refused", "7");
    assert_eq!(exit, Exit::Usage, "{stderr}");
    assert!(stderr.contains("does not fit a 4×4 page"), "{stderr}");
    assert!(!root.join("refused").exists());
}

#[test]
fn atlas_bounds_total_page_pixels_before_encoding() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    solid(root, "sprites/a.png", 3, 4095, [14, 18, 34, 255]);
    solid(root, "sprites/b.png", 4096, 1, [68, 72, 34, 255]);
    solid(root, "sprites/c.png", 4096, 1, [35, 69, 87, 255]);
    let (exit, _, stderr) = invoke(
        root,
        &[
            "sprites",
            "-o",
            "output",
            "--max-size",
            "4096",
            "--padding",
            "0",
            "--extrude",
            "0",
        ],
    );
    assert_eq!(exit, Exit::Usage, "{stderr}");
    assert!(stderr.contains("combined 16 Mi-pixel limit"), "{stderr}");
    assert!(!root.join("output").exists());
}

#[test]
fn atlas_shares_typed_config_defaults_with_cli_and_json_frontends() {
    tinker_testkit::contract(crate::register);
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    solid(root, "sprite.png", 3, 2, [88, 62, 91, 255]);
    write(
        root,
        "tinker.toml",
        br#"
[image.atlas]
page_format = "webp"
max_size = 10
padding = 0
extrude = 0
power_of_two = true
"#,
    );
    let registry = registry();
    let command = registry.get(&["image", "atlas"]).unwrap();
    let context = registry.context(root).unwrap();
    assert_eq!(
        command.meta().effect,
        tinker_core::Effect::Writes { destructive: false }
    );
    let schema = command.input_schema();
    assert_eq!(schema["properties"]["max_size"]["maximum"], 4096);
    let raw = json!({"paths": ["sprite.png"], "output": "output"});
    let reported = command.run_json(&context, raw).unwrap();
    assert!(!root.join("output").exists());
    let json = reported.json().unwrap();
    assert_eq!(json["manifest"]["format"], "webp");
    assert_eq!(json["manifest"]["pages"][0]["width"], 4);
    assert_eq!(json["manifest"]["sprites"][0]["x"], 0);
    let (exit, stdout, stderr) = invoke(
        root,
        &[
            "sprite.png",
            "-o",
            "output",
            "--dry-run",
            "--format",
            "json",
        ],
    );
    assert_eq!(exit, Exit::Success, "{stderr}");
    assert_eq!(serde_json::from_str::<Value>(&stdout).unwrap(), json);
    let (exit, stdout, stderr) = invoke(
        root,
        &[
            "sprite.png",
            "-o",
            "output",
            "--page-format",
            "png",
            "--padding",
            "1",
            "--power-of-two=false",
            "--format",
            "json",
            "--dry-run",
        ],
    );
    assert_eq!(exit, Exit::Success, "{stderr}");
    let explicit: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(explicit["manifest"]["format"], "png");
    assert_eq!(explicit["manifest"]["sprites"][0]["x"], 1);
    assert_eq!(explicit["manifest"]["pages"][0]["width"], 5);
    for invalid in [
        json!({"paths": [], "output": "output"}),
        json!({"paths": ["sprite.png"], "output": "output", "max_size": 0}),
    ] {
        assert!(matches!(
            command.run_json(&context, invalid),
            Err(tinker_core::Error::Usage(_))
        ));
    }
}

#[test]
fn atlas_publishes_new_pages_before_the_manifest_and_retries_unchanged() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let registry = registry();
    let context = registry.context(root).unwrap();
    let command = registry.get(&["image", "atlas"]).unwrap();
    let input = json!({"paths": ["sprite.png"], "output": "output"});
    let generate = |color| {
        solid(root, "sprite.png", 1, 1, color);
        command.run_json(&context, input.clone()).unwrap()
    };
    let first = generate([6, 4, 110, 207]);
    let preview = first.changes().unwrap().preview(&context).unwrap();
    assert_eq!(preview.len(), 2);
    assert!(preview[0].path.starts_with("output/page-0-"));
    assert_eq!(preview[1].path, "output/atlas.json");
    assert!(!root.join("output").exists());
    changes::apply(first.changes().unwrap(), &context).unwrap();
    let previous = fs::read(root.join(&preview[0].path)).unwrap();
    let second = generate([88, 92, 115, 123]);
    let proposed = second.changes().unwrap().preview(&context).unwrap();
    assert_eq!(proposed.len(), 2);
    assert_ne!(proposed[0].path, preview[0].path);
    assert_eq!(
        proposed[1].before.as_deref(),
        Some(preview[1].after.as_slice())
    );
    changes::apply(second.changes().unwrap(), &context).unwrap();
    assert_eq!(fs::read(root.join(&preview[0].path)).unwrap(), previous);
    let unchanged = command.run_json(&context, input).unwrap();
    assert!(
        unchanged
            .changes()
            .unwrap()
            .preview(&context)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn atlas_refuses_foreign_manifests_corrupt_inputs_and_outside_outputs() {
    let temporary = tempfile::tempdir().unwrap();
    let root: PathBuf = temporary.path().join("workspace");
    fs::create_dir(&root).unwrap();
    solid(&root, "sprite.png", 3, 2, [88, 62, 91, 255]);
    write(&root, "foreign/atlas.json", b"{\"name\":\"other data\"}");
    let (exit, _, stderr) = invoke(&root, &["sprite.png", "-o", "foreign"]);
    assert_eq!(exit, Exit::Usage, "{stderr}");
    assert!(
        stderr.contains("is not a version 1 atlas manifest"),
        "{stderr}"
    );
    assert_eq!(fs::read_dir(root.join("foreign")).unwrap().count(), 1);

    let (exit, _, stderr) = invoke(&root, &["sprite.png", "-o", "../outside"]);
    assert_eq!(exit, Exit::Usage, "{stderr}");
    assert!(!temporary.path().join("outside").exists());

    write(&root, "broken.png", b"unreadable image");
    let (exit, _, stderr) = invoke(&root, &["sprite.png", "broken.png", "-o", "output"]);
    assert_eq!(exit, Exit::Failure, "{stderr}");
    assert!(stderr.contains("could not decode broken.png"), "{stderr}");
    assert!(!root.join("output").exists());
}

#[test]
fn atlas_rejects_animated_png_sprites() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let still = png(&RgbaImage::from_pixel(1, 1, Rgba([34, 24, 81, 132])));
    let mut animated = still[..33].to_vec();
    let mut chunk = |name: &[u8; 4], data: &[u8]| {
        animated.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
        let offset = animated.len();
        animated.extend_from_slice(name);
        animated.extend_from_slice(data);
        animated.extend_from_slice(&crc32fast::hash(&animated[offset..]).to_be_bytes());
    };
    chunk(b"acTL", &[0, 0, 0, 1, 0, 0, 0, 0]);
    let mut frame = [0; 26];
    frame[7] = 1;
    frame[11] = 1;
    chunk(b"fcTL", &frame);
    animated.extend_from_slice(&still[33..]);
    write(root, "animated.png", &animated);
    let (exit, _, stderr) = invoke(root, &["animated.png", "-o", "output"]);
    assert_eq!(exit, Exit::Usage, "{stderr}");
    assert!(stderr.contains("sprites must be static images"), "{stderr}");
    assert!(!root.join("output").exists());
}

#[test]
fn atlas_rejects_an_explicit_unsupported_file_with_other_valid_inputs() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    solid(root, "sprites/shape.png", 1, 2, [14, 31, 186, 244]);
    write(root, "sprites/notes.txt", b"generic notes");
    let (exit, _, stderr) = invoke(root, &["sprites", "-o", "output", "--dry-run"]);
    assert_eq!(exit, Exit::Success, "{stderr}");
    let (exit, _, stderr) = invoke(root, &["sprites", "sprites/notes.txt", "-o", "output"]);
    assert_eq!(exit, Exit::Usage, "{stderr}");
    assert!(
        stderr.contains("notes.txt: expected a PNG, JPEG or WebP sprite"),
        "{stderr}"
    );
    assert!(!root.join("output").exists());
}

#[test]
fn atlas_rejects_sprites_that_cannot_fit_losslessly_into_eight_bit_channels() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let raw = [131_u16, 702, 4971, 52217]
        .into_iter()
        .flat_map(u16::to_ne_bytes)
        .collect::<Vec<_>>();
    write(
        root,
        "wide-samples.png",
        &encode_png(&raw, 1, 1, ExtendedColorType::Rgba16, None, None),
    );
    let (exit, _, stderr) = invoke(root, &["wide-samples.png", "-o", "output"]);
    assert_eq!(exit, Exit::Usage, "{stderr}");
    assert!(
        stderr.contains("wide-samples.png: atlas sprites require at most 8 bits per channel"),
        "{stderr}"
    );
    assert!(!root.join("output").exists());
}

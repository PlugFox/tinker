use std::fs;
use std::path::Path;

use image::codecs::{jpeg::JpegEncoder, png::PngEncoder};
use image::{ExtendedColorType, ImageEncoder, Rgb, RgbImage, Rgba, RgbaImage};
use moxcms::ColorProfile;
use serde_json::{Value, json};
use tempfile::TempDir;
use tinker_core::{Exit, GROUPS, Registry, builtin, cli};

pub(super) fn registry() -> Registry {
    let mut registry = Registry::new(GROUPS);
    builtin::register(&mut registry);
    crate::register(&mut registry);
    registry
}

fn report(workspace: &TempDir, command: &[&str], paths: &[&str]) -> Value {
    let registry = registry();
    let context = registry.context(workspace.path()).unwrap();
    registry
        .get(command)
        .unwrap()
        .run_json(&context, json!({"paths": paths}))
        .unwrap()
        .json()
        .unwrap()
}

fn codes(value: &Value, code: &str) -> Vec<String> {
    value["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|diagnostic| diagnostic["code"] == code)
        .map(|diagnostic| diagnostic["location"]["path"].as_str().unwrap().into())
        .collect()
}

pub(super) fn write(root: &Path, path: &str, bytes: &[u8]) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, bytes).unwrap();
}

fn solid(root: &Path, path: &str, width: u32, height: u32) {
    let pixels = RgbImage::from_pixel(width, height, Rgb([128, 170, 88]));
    let image = encode_png(
        pixels.as_raw(),
        width,
        height,
        ExtendedColorType::Rgb8,
        None,
        None,
    );
    write(root, path, &image);
}

pub(super) fn encode_png(
    bytes: &[u8],
    width: u32,
    height: u32,
    color: ExtendedColorType,
    icc: Option<Vec<u8>>,
    exif: Option<Vec<u8>>,
) -> Vec<u8> {
    let mut data = Vec::new();
    let mut encoder = PngEncoder::new(&mut data);
    if let Some(icc) = icc {
        encoder.set_icc_profile(icc).unwrap();
    }
    if let Some(exif) = exif {
        encoder.set_exif_metadata(exif).unwrap();
    }
    encoder.write_image(bytes, width, height, color).unwrap();
    data
}

pub(super) fn location_metadata() -> Vec<u8> {
    let mut bytes = b"II\x2a\x00\x08\x00\x00\x00".to_vec();
    bytes.extend_from_slice(&2u16.to_le_bytes());
    // The primary IFD contains Orientation=6 and a pointer to the GPS IFD.
    bytes.extend_from_slice(&[0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0]);
    bytes.extend_from_slice(&[0x25, 0x88, 4, 0, 1, 0, 0, 0, 38, 0, 0, 0]);
    bytes.extend_from_slice(&[0; 4]);
    bytes.extend_from_slice(&[1, 0, 2, 0, 5, 0, 3, 0, 0, 0, 56, 0, 0, 0]);
    bytes.extend_from_slice(&[0; 4]);
    for value in [1u32, 1, 2, 1, 3, 1] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

#[test]
fn budgets_follow_workspace_relative_globs() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    solid(root, "media/nested/a.png", 20, 12);
    solid(root, "media/b.png", 20, 12);
    solid(root, "examples/nested/a.png", 20, 12);
    write(
        root,
        "tinker.toml",
        br#"
[[image.check.budgets]]
glob = "media/**/*.png"
max_bytes = 1
max_width = 16
[[image.check.budgets]]
glob = "media/*.png"
max_height = 8
"#,
    );
    let registry = registry();
    let args = [
        "tinker",
        "--root",
        root.to_str().unwrap(),
        "image",
        "check",
        "--format",
        "json",
    ];
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let exit = cli::run(&registry, args, &mut stdout, &mut stderr);
    assert_eq!(exit, Exit::Findings, "{}", String::from_utf8_lossy(&stderr));
    let value = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(
        codes(&value, "image/budget-bytes"),
        ["media/b.png", "media/nested/a.png"]
    );
    assert_eq!(
        codes(&value, "image/budget-width"),
        ["media/b.png", "media/nested/a.png"]
    );
    assert_eq!(codes(&value, "image/budget-height"), ["media/b.png"]);
}

#[test]
fn deeply_nested_vector_groups_inherit_their_outer_transform() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    write(
        root,
        "tinker.toml",
        b"[image.check]\nadaptive_foregrounds = [\"layers/*.xml\"]\n",
    );
    let opens = "<group>".repeat(8192);
    let closes = "</group>".repeat(8192);
    let layer = |x| {
        format!(
            r##"<vector xmlns:android="http://schemas.android.com/apk/res/android" android:viewportWidth="100" android:viewportHeight="100">
<group android:translateX="{x}">{opens}<path android:pathData="M40,40 L55,40 L55,55 Z" android:fillColor="#ffffff"/>{closes}</group></vector>"##
        )
    };
    write(root, "layers/within.xml", layer(0).as_bytes());
    write(root, "layers/outside.xml", layer(30).as_bytes());
    let findings = report(&workspace, &["image", "check"], &[]);
    assert_eq!(
        codes(&findings, "image/adaptive-safe-zone"),
        ["layers/outside.xml"]
    );
}

#[test]
fn photo_rule_distinguishes_detailed_imagery_from_flat_art() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let photo = RgbImage::from_fn(96, 96, |x, y| {
        let sample = |x: u32, y: u32| u8::try_from((5 * x + 7 * y + (x * y / 31)) % 256).unwrap();
        Rgb([sample(x, y), sample(y, x + 19), sample(x + 40, y + 13)])
    });
    let data = encode_png(photo.as_raw(), 96, 96, ExtendedColorType::Rgb8, None, None);
    write(root, "photo.png", &data);
    solid(root, "mark.png", 96, 96);
    let report = report(&workspace, &["image", "check"], &[]);
    assert_eq!(codes(&report, "image/photo-png"), ["photo.png"]);
}

#[test]
fn alpha_profile_and_gps_are_checked_from_decoded_metadata() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let opaque = RgbaImage::from_pixel(8, 5, Rgba([255, 80, 0, 255]));
    let alpha = RgbaImage::from_pixel(8, 5, Rgba([255, 80, 0, 50]));
    let data = encode_png(
        opaque.as_raw(),
        8,
        5,
        ExtendedColorType::Rgba8,
        Some(ColorProfile::new_display_p3().encode().unwrap()),
        Some(location_metadata()),
    );
    write(root, "photo.png", &data);
    let data = encode_png(
        alpha.as_raw(),
        8,
        5,
        ExtendedColorType::Rgba8,
        Some(ColorProfile::new_srgb().encode().unwrap()),
        None,
    );
    write(root, "logo.png", &data);
    let report = report(&workspace, &["image", "check"], &[]);
    assert_eq!(codes(&report, "image/opaque-alpha"), ["photo.png"]);
    assert_eq!(codes(&report, "image/non-srgb"), ["photo.png"]);
    assert_eq!(codes(&report, "image/exif-gps"), ["photo.png"]);
}

#[test]
fn perceptual_matches_cross_format_and_size_but_skip_density_siblings() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let picture = |width, height| {
        RgbImage::from_fn(width, height, |x, y| {
            let rgb = if x < width / 2 && y < height / 2 {
                [245, 245, 245]
            } else if x >= width / 2 && y >= height / 2 {
                [0, 0, 0]
            } else {
                [100, 100, 100]
            };
            Rgb(rgb)
        })
    };
    let large = picture(80, 60);
    let data = encode_png(large.as_raw(), 80, 60, ExtendedColorType::Rgb8, None, None);
    write(root, "assets/2.0x/diagram.png", &data);
    let small = picture(40, 30);
    let data = encode_png(small.as_raw(), 40, 30, ExtendedColorType::Rgb8, None, None);
    write(root, "assets/diagram.png", &data);
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 95)
        .write_image(large.as_raw(), 80, 60, ExtendedColorType::Rgb8)
        .unwrap();
    write(root, "copy.jpg", &jpeg);
    solid(root, "unrelated.png", 80, 60);
    let report = report(&workspace, &["image", "check"], &[]);
    assert_eq!(codes(&report, "image/perceptual-duplicate"), ["copy.jpg"]);
}

#[test]
fn native_catalogs_find_custom_icons_and_enforce_store_constraints() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let invalid = RgbaImage::from_pixel(64, 64, Rgba([1, 2, 3, 255]));
    let data = encode_png(
        invalid.as_raw(),
        64,
        64,
        ExtendedColorType::Rgba8,
        None,
        None,
    );
    write(
        root,
        "ios/Design.xcassets/Artwork.appiconset/submission.png",
        &data,
    );
    write(
        root,
        "ios/Design.xcassets/Artwork.appiconset/Contents.json",
        br#"
{"images":[{"idiom":"universal","platform":"ios","size":"1024x1024","filename":"submission.png"}]}
"#,
    );
    let bad = RgbaImage::from_fn(108, 108, |x, y| {
        Rgba([
            44,
            120,
            180,
            if (x < 3 && y < 3) || (x == 55 && y == 55) {
                255
            } else {
                0
            },
        ])
    });
    let data = encode_png(bad.as_raw(), 108, 108, ExtendedColorType::Rgba8, None, None);
    write(
        root,
        "android/module/src/debug/res/drawable-xhdpi/front_layer.png",
        &data,
    );
    write(
        root,
        "android/module/src/debug/res/mipmap-anydpi-v26/alternate.xml",
        br#"
<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">
  <background android:drawable="@drawable/background"/>
  <foreground android:drawable="@drawable/front_layer"/>
  <monochrome android:drawable="@drawable/shaped"/>
</adaptive-icon>
"#,
    );
    solid(
        root,
        "android/module/src/debug/res/drawable/background.png",
        108,
        108,
    );
    write(
        root,
        "android/module/src/debug/res/drawable/shaped.xml",
        br##"
<vector xmlns:android="http://schemas.android.com/apk/res/android"
        android:viewportWidth="108" android:viewportHeight="108">
  <group android:translateX="26">
    <path android:fillColor="#333333" android:pathData="M 35 35 L 70 35 L 70 60 Z"/>
  </group>
</vector>
"##,
    );
    let report = report(&workspace, &["image", "check"], &[]);
    let apple = "ios/Design.xcassets/Artwork.appiconset/submission.png";
    assert_eq!(codes(&report, "image/app-store-size"), [apple]);
    assert_eq!(codes(&report, "image/app-store-alpha"), [apple]);
    assert_eq!(
        codes(&report, "image/adaptive-safe-zone"),
        [
            "android/module/src/debug/res/drawable-xhdpi/front_layer.png",
            "android/module/src/debug/res/drawable/shaped.xml",
        ]
    );
}

#[test]
fn flutter_checks_local_references_and_exact_density_with_variant_only_fallback() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let app = "packages/example";
    write(
        root,
        &format!("{app}/pubspec.yaml"),
        br"
name: example
dependencies:
  flutter: {sdk: flutter}
flutter:
  assets:
    - media/
    - path: media/vanished.png
      flavors: [release]
    - path: media/nobase.png
      platforms: [ios]
",
    );
    for (file, width, height) in [
        ("media/custom.png", 4, 3),
        ("media/2x/custom.png", 8, 6),
        ("media/3.0x/custom.png", 13, 9),
        ("media/2.00x/nobase.png", 8, 6),
        ("media/3x/nobase.png", 12, 9),
        ("media/unused.png", 4, 3),
        ("media/nested/something.png", 8, 8),
    ] {
        solid(root, &format!("{app}/{file}"), width, height);
    }
    write(
        root,
        &format!("{app}/ui/view.dart"),
        br"
void main() {
  Image.asset('media/' 'custom.png');
  final fallback = r'media/nobase.png';
  Image.asset('media/nested/something.png');
  Image.asset('foreign.png', package: 'external');
  rootBundle.load('packages/external/config.json');
  // Image.asset('media/unused.png');
}
",
    );
    let report = report(&workspace, &["flutter", "assets", "check"], &[app]);
    assert_eq!(
        codes(&report, "flutter/asset-undeclared"),
        [format!("{app}/ui/view.dart")]
    );
    assert_eq!(
        codes(&report, "flutter/asset-missing"),
        [format!("{app}/pubspec.yaml")]
    );
    assert_eq!(
        codes(&report, "flutter/asset-unreferenced"),
        [format!("{app}/media/unused.png")]
    );
    assert_eq!(
        codes(&report, "flutter/variant-missing"),
        vec![format!("{app}/media/unused.png"); 2]
    );
    assert_eq!(
        codes(&report, "flutter/variant-size"),
        [format!("{app}/media/3.0x/custom.png")]
    );
}

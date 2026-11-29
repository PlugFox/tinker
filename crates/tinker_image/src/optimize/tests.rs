use std::fs;
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD_NO_PAD};
use image::codecs::{
    jpeg::JpegEncoder,
    png::{CompressionType, FilterType, PngEncoder},
    webp::WebPEncoder,
};
use image::metadata::Orientation;
use image::{ExtendedColorType, ImageEncoder, Rgb, RgbImage};
use moxcms::ColorProfile;
use serde_json::{Value, json};
use tinker_core::{Ctx, Exit, cli};

use crate::raster;
use crate::tests::{encode_png, location_metadata, registry, write};

use super::{ImageOptimize, Visual, optimize};

fn optimize_bytes(ctx: &Ctx, input: &[u8]) -> Option<Vec<u8>> {
    let visual = Visual::capture(&raster::decode(input).unwrap());
    optimize(ctx, input, &visual).unwrap()
}

fn uncompressed_png(value: u8) -> Vec<u8> {
    let mut bytes = Vec::new();
    let encoder = PngEncoder::new_with_quality(
        &mut bytes,
        CompressionType::Uncompressed,
        FilterType::NoFilter,
    );
    let pixels = RgbImage::from_fn(64, 48, |x, y| {
        Rgb([
            value,
            u8::try_from((x % 8) * 3).unwrap(),
            u8::try_from((y % 8) * 3).unwrap(),
        ])
    });
    encoder
        .write_image(pixels.as_raw(), 64, 48, ExtendedColorType::Rgb8)
        .unwrap();
    bytes
}

fn metadata_images() -> [(&'static str, Vec<u8>); 3] {
    let pixels = RgbImage::from_fn(17, 11, |x, y| {
        Rgb([
            u8::try_from(x * 12).unwrap(),
            u8::try_from(y * 16).unwrap(),
            80,
        ])
    });
    let profile = ColorProfile::new_display_p3().encode().unwrap();
    let exif = location_metadata();
    let png = encode_png(
        pixels.as_raw(),
        17,
        11,
        ExtendedColorType::Rgb8,
        Some(profile.clone()),
        Some(exif.clone()),
    );
    let mut jpeg = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, 89);
    encoder.set_icc_profile(profile.clone()).unwrap();
    encoder.set_exif_metadata(exif.clone()).unwrap();
    encoder
        .write_image(pixels.as_raw(), 17, 11, ExtendedColorType::Rgb8)
        .unwrap();
    let mut webp = Vec::new();
    let mut encoder = WebPEncoder::new_lossless(&mut webp);
    encoder.set_icc_profile(profile).unwrap();
    encoder.set_exif_metadata(exif).unwrap();
    encoder
        .write_image(pixels.as_raw(), 17, 11, ExtendedColorType::Rgb8)
        .unwrap();
    [
        ("first.png", png),
        ("second.jpg", jpeg),
        ("third.webp", webp),
    ]
}

#[test]
fn png_recompression_shrinks_an_uncompressed_image_without_changing_pixels() {
    let workspace = tempfile::tempdir().unwrap();
    let ctx = Ctx::new(workspace.path(), vec![]).unwrap();
    let original = uncompressed_png(123);
    let optimized = optimize_bytes(&ctx, &original).expect("PNG should compress");
    assert!(optimized.len() < original.len() / 2);
    assert_eq!(
        Visual::capture(&raster::decode(&optimized).unwrap()),
        Visual::capture(&raster::decode(&original).unwrap()),
    );
}

#[test]
fn metadata_strips_gps_and_keeps_orientation_profiles_and_pixels_in_all_formats() {
    let workspace = tempfile::tempdir().unwrap();
    let ctx = Ctx::new(workspace.path(), vec![]).unwrap();
    for (path, original) in metadata_images() {
        let parsed = raster::decode(&original).unwrap();
        assert_eq!(parsed.orientation, Orientation::Rotate90, "{path}");
        assert!(parsed.has_gps(), "{path}");
        let before = Visual::capture(&parsed);
        let rewritten =
            optimize_bytes(&ctx, &original).unwrap_or_else(|| panic!("{path} should shrink"));
        let after = raster::decode(&rewritten).unwrap();
        assert!(!after.has_gps(), "{path}");
        assert_eq!(after.orientation, Orientation::Rotate90, "{path}");
        assert_eq!(after.icc, parsed.icc, "{path}");
        assert_eq!(Visual::capture(&after), before, "{path}");
    }
}

#[test]
fn jpeg_keeps_xmp_display_properties_and_removes_descriptive_packets() {
    let workspace = tempfile::tempdir().unwrap();
    let ctx = Ctx::new(workspace.path(), vec![]).unwrap();
    let pixels = RgbImage::from_pixel(8, 11, Rgb([90, 155, 40]));
    let mut original = Vec::new();
    JpegEncoder::new(&mut original)
        .write_image(pixels.as_raw(), 8, 11, ExtendedColorType::Rgb8)
        .unwrap();
    let prefix = b"http://ns.adobe.com/xap/1.0/\0";
    let with_packet = |packet: &str| {
        let mut bytes = original[..2].to_vec();
        bytes.extend_from_slice(&[0xff, 0xe1]);
        let len = u16::try_from(2 + prefix.len() + packet.len()).unwrap();
        bytes.extend_from_slice(&len.to_be_bytes());
        bytes.extend_from_slice(prefix);
        bytes.extend_from_slice(packet.as_bytes());
        bytes.extend_from_slice(b"\xff\xfe\x00\x06note");
        bytes.extend_from_slice(&original[2..]);
        bytes
    };
    let packet = |attrs: &str| {
        format!(
            r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
           <rdf:Description {attrs}/>
           </rdf:RDF>"#,
        )
    };
    let descriptive = packet(r#"xmlns:dc="http://purl.org/dc/elements/1.1/" dc:title="Example""#);
    let display = packet(r#"xmlns:tiff="http://ns.adobe.com/tiff/1.0/" tiff:Orientation="6""#);
    assert_eq!(
        optimize_bytes(&ctx, &with_packet(&descriptive)).as_deref(),
        Some(original.as_slice()),
    );
    let retained = optimize_bytes(&ctx, &with_packet(&display)).unwrap();
    assert!(
        retained
            .windows(display.len())
            .any(|window| window == display.as_bytes())
    );
    assert!(!retained.windows(4).any(|window| window == b"note"));
}

#[test]
fn content_cache_shares_identical_inputs_and_rejects_different_pixels() {
    let workspace = tempfile::tempdir().unwrap();
    let ctx = Ctx::new(workspace.path(), vec![]).unwrap();
    let original = uncompressed_png(96);
    let optimized = optimize_bytes(&ctx, &original).unwrap();
    let cache = workspace.path().join(".tinker/cache");
    assert_eq!(fs::read_dir(&cache).unwrap().count(), 1);
    assert_eq!(optimize_bytes(&ctx, &original), Some(optimized.clone()));
    assert_eq!(fs::read_dir(&cache).unwrap().count(), 1);

    let different = uncompressed_png(97);
    let poison = optimize_bytes(&ctx, &different).unwrap();
    assert_eq!(fs::read_dir(&cache).unwrap().count(), 2);
    let digest = blake3::hash(&original).to_hex();
    let key = ctx
        .cache_key(
            <ImageOptimize as tinker_core::Command>::META,
            &digest.as_str(),
            &[] as &[&Path],
        )
        .unwrap();
    let attack = json!({"result": STANDARD_NO_PAD.encode(poison)});
    ctx.cache_store(key, &attack).unwrap();
    assert_eq!(optimize_bytes(&ctx, &original), Some(optimized));
}

#[test]
fn optimize_previews_reports_and_applies_totals_under_normal_cli_dispatch() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let files = metadata_images();
    for (file, data) in &files {
        write(root, file, data);
    }
    let registry = registry();
    let run = |dry_run| {
        let mut args = vec![
            "tinker",
            "--root",
            root.to_str().unwrap(),
            "image",
            "optimize",
            "--format",
            "json",
        ];
        if dry_run {
            args.push("--dry-run");
        }
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(
            cli::run(&registry, args, &mut out, &mut err),
            Exit::Success,
            "{}",
            String::from_utf8_lossy(&err)
        );
        serde_json::from_slice::<Value>(&out).unwrap()
    };
    let preview = run(true);
    let lines = preview["files"].as_array().unwrap();
    assert_eq!(lines.len(), files.len());
    for (line, (file, input)) in lines.iter().zip(&files) {
        assert_eq!(line["path"], *file);
        assert_eq!(line["before"], input.len());
        assert_eq!(
            line["before"].as_u64().unwrap() - line["after"].as_u64().unwrap(),
            line["bytes_saved"].as_u64().unwrap()
        );
        assert_eq!(fs::read(root.join(file)).unwrap(), *input);
    }
    let expected_total: u64 = lines
        .iter()
        .map(|line| line["bytes_saved"].as_u64().unwrap())
        .sum();
    assert!(expected_total > 0);
    assert_eq!(preview["bytes_saved"], expected_total);
    assert_eq!(run(false), preview);
    for (line, (file, _)) in lines.iter().zip(&files) {
        assert_eq!(
            fs::metadata(root.join(file)).unwrap().len(),
            line["after"].as_u64().unwrap()
        );
    }
}

#[test]
fn aggregate_safe_fixes_respect_the_selected_paths_and_preview() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let first = uncompressed_png(67);
    let untouched = uncompressed_png(68);
    write(root, "selected.png", &first);
    write(root, "other.png", &untouched);
    let registry = registry();
    let run = |mode| {
        let args = [
            "tinker",
            "--root",
            root.to_str().unwrap(),
            "check",
            mode,
            "selected.png",
        ];
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(
            cli::run(&registry, args, &mut out, &mut err),
            Exit::Success,
            "{}",
            String::from_utf8_lossy(&err)
        );
        String::from_utf8(out).unwrap()
    };
    let preview = run("--diff");
    assert!(preview.contains("image/unoptimized"), "{preview}");
    assert!(preview.contains("replace selected.png"), "{preview}");
    assert_eq!(fs::read(root.join("selected.png")).unwrap(), first);
    let applied = run("--fix");
    assert!(applied.contains("wrote selected.png"), "{applied}");
    assert!(fs::metadata(root.join("selected.png")).unwrap().len() < first.len() as u64);
    assert_eq!(fs::read(root.join("other.png")).unwrap(), untouched);
}

use std::ffi::OsString;
use std::io::Cursor;

use image_webp::WebPDecoder;
use tinker_core::{Exit, cli};

use super::*;

fn invoke(root: &Path, args: &[&str]) -> (Exit, String) {
    let registry = tinker_testkit::registry(crate::register);
    let arguments = [OsString::from("tinker"), "--root".into(), root.into()]
        .into_iter()
        .chain(["svg", "generate", "badge"].into_iter().map(OsString::from))
        .chain(args.iter().map(OsString::from));
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let status = cli::run(&registry, arguments, &mut stdout, &mut stderr);
    stdout.extend(stderr);
    (status, String::from_utf8(stdout).unwrap())
}

fn write_badge(root: &Path, args: &[&str]) {
    let (exit, output) = invoke(root, args);
    assert_eq!(exit, Exit::Success, "{output}");
}

#[test]
fn badge_outlines_use_actual_glyph_widths() {
    let (_, narrow) = text::badge("iii", "1", "#43687e").unwrap();
    let (svg, wide) = text::badge("WWW", "1", "#43687e").unwrap();
    assert!(wide > narrow + 15);
    let document = roxmltree::Document::parse(&svg).unwrap();
    assert_eq!(
        document
            .descendants()
            .filter(|node| node.has_tag_name("path"))
            .count(),
        2
    );
    assert!(text::badge("تغطية 90", "معرّف 4", "#43687e").is_ok());
}

#[test]
fn badge_title_preserves_text_and_does_not_create_elements() {
    let (svg, _) = text::badge("Runs <x> & state", "100%", "#43687e").unwrap();
    let document = roxmltree::Document::parse(&svg).unwrap();
    assert_eq!(document.root_element().attribute("role"), Some("img"));
    let title = document
        .descendants()
        .find(|node| node.has_tag_name("title"))
        .unwrap();
    assert_eq!(title.text(), Some("Runs <x> & state: 100%"));
    assert!(title.first_element_child().is_none());
}

#[test]
fn badge_threshold_colors_include_the_boundary_values() {
    let warning = Some(70.0);
    let pass = Some(90.0);
    assert_eq!(color(Some(69.0), warning, pass).unwrap(), "#ad3535");
    assert_eq!(color(Some(70.0), warning, pass).unwrap(), "#986400");
    assert_eq!(color(Some(90.0), warning, pass).unwrap(), "#25804c");
    assert!(color(None, warning, pass).is_err());
    assert!(color(Some(70.0), pass, warning).is_err());
    assert!(color(Some(f64::NAN), pass, warning).is_err());
}

#[test]
fn badge_reads_a_numeric_pointer_from_a_report() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("report.json"),
        r#"{"group/summary":{"~percent":90}}"#,
    )
    .unwrap();
    write_badge(
        root.path(),
        &[
            "Coverage",
            "--from-report",
            "report.json",
            "--pointer",
            "/group~1summary/~0percent",
            "--suffix",
            "%",
            "--pass",
            "90",
            "-o",
            "badge.svg",
        ],
    );
    let svg = fs::read_to_string(root.path().join("badge.svg")).unwrap();
    assert!(svg.contains("Coverage: 90%"));
    assert!(svg.contains("#25804c"));
    assert_eq!(
        invoke(
            root.path(),
            &[
                "Coverage",
                "--from-report",
                "report.json",
                "--pointer",
                "/missing",
                "-o",
                "bad.svg"
            ]
        )
        .0,
        Exit::Usage
    );
    assert!(!root.path().join("bad.svg").exists());
}

#[test]
fn badge_png_and_lossless_webp_decode_to_the_same_pixels() {
    let root = tempfile::tempdir().unwrap();
    write_badge(
        root.path(),
        &["Build", "--value", "ready", "-o", "badge.png"],
    );
    write_badge(
        root.path(),
        &["Build", "--value", "ready", "-o", "badge.webp"],
    );
    let png = Pixmap::decode_png(&fs::read(root.path().join("badge.png")).unwrap()).unwrap();
    let webp = fs::read(root.path().join("badge.webp")).unwrap();
    assert_eq!(&webp[..4], b"RIFF");
    assert_eq!(&webp[8..16], b"WEBPVP8L");
    let mut decoder = WebPDecoder::new(Cursor::new(webp)).unwrap();
    assert_eq!(decoder.dimensions(), (png.width(), png.height()));
    let mut bytes = vec![0; decoder.output_buffer_size().unwrap()];
    decoder.read_image(&mut bytes).unwrap();
    assert!(bytes[3] < 255, "rounded corners must retain their alpha");
    assert!(png.pixels().iter().any(|pixel| pixel.alpha() == 255));
    for (index, pixel) in png.pixels().iter().enumerate() {
        let color = pixel.demultiply();
        assert_eq!(
            bytes[index * 4..index * 4 + 4],
            [color.red(), color.green(), color.blue(), color.alpha()]
        );
    }
}

#[test]
fn badge_preview_leaves_the_destination_untouched() {
    let root = tempfile::tempdir().unwrap();
    let output = root.path().join("badge.svg");
    fs::write(&output, "previous").unwrap();
    let (exit, summary) = invoke(
        root.path(),
        &["Build", "--value", "ready", "-o", "badge.svg", "--dry-run"],
    );
    assert_eq!(exit, Exit::Success, "{summary}");
    assert!(summary.contains("+  <title id=\"title\">Build: ready</title>"));
    assert_eq!(fs::read_to_string(&output).unwrap(), "previous");
}

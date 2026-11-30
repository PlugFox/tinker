//! Test the command, the safe diagnostic fix and representative glyph geometry.

use std::ffi::OsString;

use serde_json::Value;
use tinker_core::Exit;

use super::*;

const LINE: &str = include_str!("../../tests/fixtures/svg-outline/check-only/line.svg");
const GEOMETRY: &str = include_str!("../../tests/fixtures/svg-outline/geometry/icons/stroke.svg");

fn svg(shapes: &str) -> String {
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">{shapes}</svg>"#)
}

fn outline(shapes: &str) -> String {
    Source::parse(svg(shapes).as_bytes())
        .unwrap()
        .convert(Color::default(), 4, true)
        .unwrap()
}

fn run(root: &Path, args: &[&str]) -> (Exit, String) {
    let registry = tinker_testkit::registry(crate::register);
    let command = [
        OsString::from("tinker"),
        OsString::from("--root"),
        root.into(),
    ]
    .into_iter()
    .chain(args.iter().map(OsString::from));
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let exit = tinker_core::cli::run(&registry, command, &mut stdout, &mut stderr);
    assert!(
        stderr.is_empty() || exit != Exit::Success,
        "{}",
        String::from_utf8_lossy(&stderr)
    );
    (exit, String::from_utf8(stdout).unwrap())
}

fn raster(svg: &str, side: u16) -> resvg::tiny_skia::Pixmap {
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).unwrap();
    verify::rasterize(&tree, side).unwrap()
}

#[test]
fn cap_join_dash_and_arc_geometry_matches_a_golden_raster() {
    let source = Source::parse(GEOMETRY.as_bytes()).unwrap();
    let output = source
        .convert(source.source_color().unwrap(), 4, true)
        .unwrap();
    let raster = raster(&output, 48);
    let mut diagram = String::new();
    for row in raster.pixels().chunks(raster.width() as usize) {
        diagram.extend(
            row.iter()
                .map(|pixel| if pixel.alpha() >= 128 { '#' } else { '.' }),
        );
        diagram.push('\n');
    }
    insta::assert_snapshot!(diagram);
}

#[test]
fn the_viewport_and_nonuniform_transforms_survive_outlining() {
    let source = Source::parse(GEOMETRY.as_bytes()).unwrap();
    let color = source.source_color().unwrap();
    let result = source.convert(color, 4, true).unwrap();
    assert!(result.contains(
        r#"width="128" height="80" viewBox="-4 2 64 64" preserveAspectRatio="xMaxYMid meet""#
    ));
    assert!(!result.contains("transform="));
    let once = Source::parse(result.as_bytes()).unwrap();
    assert_eq!(once.convert(color, 4, true).unwrap(), result);
}

#[test]
fn even_odd_holes_become_oppositely_wound_closed_paths() {
    let output = outline(r#"<path fill-rule="evenodd" d="M1 1H15V15H1M4 4H12V12H4"/>"#);
    assert!(!output.contains("evenodd"));
    assert_eq!(output.matches('Z').count(), 2);
    let pixels = raster(&output, 16);
    assert_eq!(pixels.pixel(2, 2).unwrap().alpha(), 255);
    assert_eq!(pixels.pixel(6, 6).unwrap().alpha(), 0);
}

#[test]
fn overlapping_strokes_and_fills_share_one_boundary() {
    let output = outline(
        r#"
        <path d="M2 8H14" fill="none" stroke="black" stroke-width="4"/>
        <path d="M8 2V14" fill="none" stroke="black" stroke-width="4"/>
        <rect x="3" y="7" width="6" height="5"/>
    "#,
    );
    assert_eq!(output.matches('M').count(), 1);
    assert_eq!(output.matches('Z').count(), 1);
    assert!(!output.contains("stroke"));
}

#[test]
fn nonzero_subpaths_respect_winding_and_close_explicitly() {
    let output = outline(r#"<path d="M1 1H15V15H1M4 4V12H12V4"/>"#);
    let pixels = raster(&output, 16);
    assert_eq!(pixels.pixel(2, 2).unwrap().alpha(), 255);
    assert_eq!(pixels.pixel(6, 6).unwrap().alpha(), 0);
    assert_eq!(output.matches('Z').count(), 2);
}

#[test]
fn visible_geometry_lost_by_rounding_is_refused() {
    let fixture = include_str!("../../tests/fixtures/svg-outline/refused/precision.svg");
    let failure = Source::parse(fixture.as_bytes())
        .unwrap()
        .convert(Color::default(), 0, false)
        .unwrap_err();
    assert_eq!(failure.code, "svg/outline-mismatch");
}

#[test]
fn gradients_opacity_masks_and_filters_are_reported() {
    let source = include_str!("../../tests/fixtures/svg-outline/refused/gradient.svg");
    let opacity = svg(r#"<g opacity=".5"><path d="M2 8H14" stroke="black"/></g>"#);
    let mask = svg(
        r#"<defs><mask id="m"><rect width="16" height="16" fill="white"/></mask></defs><rect width="10" height="10" mask="url(#m)"/>"#,
    );
    let filter = svg(
        r#"<defs><filter id="f"><feGaussianBlur stdDeviation="2"/></filter></defs><rect width="10" height="10" filter="url(#f)"/>"#,
    );
    for (original, reason) in [
        (source, "gradients"),
        (&opacity, "opacity"),
        (&mask, "masks"),
        (&filter, "filters"),
    ] {
        let failure = Source::parse(original.as_bytes())
            .unwrap()
            .convert(Color::default(), 4, false)
            .unwrap_err();
        assert_eq!(failure.code, "svg/outline-unsupported");
        assert!(failure.message.contains(reason), "{failure:?}");
    }
}

#[test]
fn batch_output_retains_directories_and_can_be_previewed() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    for directory in ["icons/first", "icons/second"] {
        fs::create_dir_all(root.join(directory)).unwrap();
        fs::write(root.join(directory).join("line.svg"), LINE).unwrap();
    }
    let (exit, preview) = run(
        root,
        &[
            "svg",
            "outline",
            "icons/**/*.svg",
            "-o",
            "glyphs",
            "--dry-run",
        ],
    );
    assert_eq!(exit, Exit::Success);
    assert!(preview.contains("glyphs/icons/first/line.svg"), "{preview}");
    assert!(!root.join("glyphs").exists());
    assert_eq!(
        run(root, &["svg", "outline", "icons/**/*.svg", "-o", "glyphs"]).0,
        Exit::Success
    );
    for dir in ["icons/first", "icons/second"] {
        let original = root.join(dir).join("line.svg");
        let converted = root.join("glyphs").join(dir).join("line.svg");
        assert_eq!(fs::read_to_string(original).unwrap(), LINE);
        assert!(!fs::read_to_string(converted).unwrap().contains("stroke="));
    }
    assert_ne!(
        run(root, &["svg", "outline", "icons", "-o", "../escaped"]).0,
        Exit::Success
    );
}

#[test]
fn check_mode_reports_strokes_without_writing() {
    let workspace = tempfile::tempdir().unwrap();
    let file = workspace.path().join("line.svg");
    fs::write(&file, LINE).unwrap();
    let gradient = include_str!("../../tests/fixtures/svg-outline/refused/gradient.svg");
    fs::write(workspace.path().join("gradient.svg"), gradient).unwrap();
    let (exit, report) = run(workspace.path(), &["svg", "outline", ".", "--check"]);
    assert_eq!(exit, Exit::Findings);
    assert!(report.contains("svg/icon-stroke"), "{report}");
    assert!(report.contains("svg/outline-unsupported"), "{report}");
    assert_eq!(fs::read_to_string(file).unwrap(), LINE);
}

#[test]
fn icon_check_offers_only_verified_appearance_preserving_fixes() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    fs::write(
        root.join("single.svg"),
        svg(r##"<path d="M2 8H14" stroke="#123456" stroke-width="2"/>"##),
    )
    .unwrap();
    fs::write(
        root.join("themed.svg"),
        svg(r#"<path d="M2 8H14" stroke="currentColor" stroke-width="2"/>"#),
    )
    .unwrap();
    fs::write(root.join("mixed.svg"), svg(r#"<path d="M2 8H14" stroke="currentColor" stroke-width="2"/><rect x="1" y="1" width="3" height="3" fill="black"/>"#)).unwrap();
    let (exit, result) = run(root, &["svg", "check", ".", "--icon", "--format", "json"]);
    assert_eq!(exit, Exit::Findings);
    let result: Value = serde_json::from_str(&result).unwrap();
    let diagnostics = result["diagnostics"].as_array().unwrap();
    for (name, fill) in [("single.svg", "#123456"), ("themed.svg", "currentColor")] {
        let stroke = diagnostics
            .iter()
            .find(|diagnostic| {
                diagnostic["code"] == "svg/icon-stroke" && diagnostic["location"]["path"] == name
            })
            .unwrap();
        assert_eq!(stroke["fix"]["applicability"], "safe", "{stroke}");
        let fixed = stroke["fix"]["changes"][0]["bytes"].as_str().unwrap();
        assert!(fixed.contains(&format!("fill=\"{fill}\"")));
        assert!(!fixed.contains("stroke="));
    }
    assert!(
        diagnostics
            .iter()
            .filter(|diagnostic| diagnostic["location"]["path"] == "mixed.svg")
            .all(|diagnostic| diagnostic["fix"].is_null())
    );
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic["location"]["path"] == "mixed.svg"
            && diagnostic["code"] == "svg/outline-mismatch"
    }));

    fs::write(root.join("tinker.toml"), "[svg.check]\nicon = true\n").unwrap();
    let (exit, preview) = run(root, &["check", "single.svg", "--diff"]);
    assert_eq!(exit, Exit::Findings);
    assert!(
        preview.contains(r##"+  <path fill="#123456""##),
        "{preview}"
    );
    assert_eq!(
        run(root, &["check", "single.svg", "--fix"]).0,
        Exit::Success
    );
    let applied = fs::read_to_string(root.join("single.svg")).unwrap();
    assert!(applied.contains(r##"fill="#123456""##));
    assert!(!applied.contains("stroke="));
}

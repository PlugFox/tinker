//! Analyze all generated Dart files in an isolated Flutter package.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use tinker_svg::FLUTTER;
use tinker_testkit::{FileContent, slow};

const CASES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/flutter-generate-svg2canvas"
);

fn main() {
    slow::main(vec![slow::trial(
        "generated_dart_passes_flutter_analyze",
        generated_dart_passes_flutter_analyze,
    )]);
}

fn generated_dart_passes_flutter_analyze() -> Result<(), String> {
    let flutter = slow::tool(FLUTTER.id, FLUTTER.install)?;
    analyze(&flutter).map_err(|error| error.to_string())
}

fn analyze(flutter: &Path) -> std::io::Result<()> {
    let temporary = PackageDir::new()?;
    let root = &temporary.0;
    let lib = root.join("lib");
    fs::create_dir(&lib)?;
    fs::write(
        root.join("pubspec.yaml"),
        concat!(
            "name: svg2canvas_fixtures\n",
            "environment:\n  sdk: '>=3.0.0 <4.0.0'\n",
            "dependencies:\n  flutter:\n    sdk: flutter\n",
        ),
    )?;
    fs::write(root.join("analysis_options.yaml"), "")?;

    let mut cases = fs::read_dir(CASES)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    cases.sort_unstable();
    if cases.is_empty() {
        return Err(std::io::Error::other("no SVG cases to analyze"));
    }
    for case in cases {
        let name = case
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| std::io::Error::other("invalid SVG case name"))?;
        let outcome = tinker_testkit::cli(tinker_svg::register, &case);
        if outcome.exit as u8 != 0 {
            return Err(std::io::Error::other(format!("{name}: {outcome}")));
        }
        let [(_, FileContent::Text(dart))] = outcome.files.iter().collect::<Vec<_>>().as_slice()
        else {
            return Err(std::io::Error::other(format!(
                "{name}: expected a generated Dart file"
            )));
        };
        fs::write(lib.join(format!("{}.dart", name.replace('-', "_"))), dart)?;
    }
    run_flutter(flutter, root, &["pub", "get", "--offline"])?;
    run_flutter(flutter, root, &["analyze", "--no-pub"])
}

fn run_flutter(flutter: &Path, root: &Path, args: &[&str]) -> std::io::Result<()> {
    let output = Command::new(flutter)
        .current_dir(root)
        .args(args)
        .env("CI", "true")
        .env("FLUTTER_SUPPRESS_ANALYTICS", "true")
        .output()?;
    if !output.status.success() {
        return Err(std::io::Error::other(format!(
            "flutter {} failed ({})\n{}{}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(())
}

struct PackageDir(PathBuf);

impl PackageDir {
    fn new() -> std::io::Result<Self> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(std::io::Error::other)?;
        let root = std::env::temp_dir().join(format!(
            "tinker-svg-{}-{}",
            std::process::id(),
            now.as_nanos()
        ));
        fs::create_dir(&root)?;
        Ok(Self(root))
    }
}

impl Drop for PackageDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

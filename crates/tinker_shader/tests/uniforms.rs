//! Verify packed slots, deterministic Dart and scoped aggregate freshness.

use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::Value;
use tinker_core::{Exit, cli};
use tinker_testkit::{FileContent, registry};

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/flutter-generate-shader-uniforms/layout"
);
const SHADER: &str = "assets/paint.frag";
const HEADER: &str = "assets/parts/palette.glsl";
const DART: &str = "lib/paint_uniforms.dart";

#[test]
fn flutter_slots_follow_source_order_with_separate_image_indices() {
    let root = tempfile::tempdir().unwrap();
    copy_inputs(root.path());
    let (exit, output) = run(
        root.path(),
        &[
            "--format",
            "json",
            "flutter",
            "generate",
            "shader-uniforms",
            SHADER,
            "-o",
            DART,
        ],
    );
    assert_eq!(exit, Exit::Success, "{output}");
    let json: Value = serde_json::from_str(&output).unwrap();
    let uniforms = json["uniforms"].as_array().unwrap();
    let slots: Vec<_> = uniforms
        .iter()
        .map(|u| (u["name"].as_str().unwrap(), u["slot"].as_u64().unwrap()))
        .collect();
    assert_eq!(
        slots,
        [
            ("gain", 0),
            ("firstImage", 0),
            ("tint", 1),
            ("basis", 5),
            ("rotation", 9),
            ("bias", 18),
            ("transform", 21),
            ("secondImage", 1),
            ("size", 37),
            ("offset", 39),
            ("runtimeType", 41)
        ]
    );
    let dart = fs::read_to_string(root.path().join(DART)).unwrap();
    assert!(dart.contains("set gain(double value)"));
    assert!(dart.contains("set secondImage(ui.Image value)"));
    assert!(dart.contains("_shader.setImageSampler(1, value);"));
    assert!(dart.contains("_shader.setFloat(17, value.c2r2);"));
    assert!(dart.contains("_shader.setFloat(36, value.c3r3);"));
    assert!(dart.contains("set $runtimeType(double value)"));
}

#[test]
fn regenerating_matches_the_committed_dart_and_has_no_changes() {
    let generated = tinker_testkit::cli(tinker_shader::register, Path::new(FIXTURE));
    assert_eq!(generated.exit, Exit::Success, "{generated}");
    assert_eq!(
        generated.files[DART],
        FileContent::Text(include_str!("expected/paint_uniforms.dart").into())
    );
    let root = tempfile::tempdir().unwrap();
    copy_inputs(root.path());
    fs::create_dir(root.path().join("lib")).unwrap();
    fs::write(
        root.path().join(DART),
        include_bytes!("expected/paint_uniforms.dart"),
    )
    .unwrap();
    let (exit, output) = run(
        root.path(),
        &[
            "--dry-run",
            "flutter",
            "generate",
            "shader-uniforms",
            SHADER,
            "-o",
            DART,
        ],
    );
    assert_eq!(exit, Exit::Success, "{output}");
    assert!(!output.contains("@@"), "{output}");
}

#[test]
fn aggregate_check_follows_generated_bindings_from_the_shader_and_included_headers() {
    let root = tempfile::tempdir().unwrap();
    copy_inputs(root.path());
    let (exit, output) = run(
        root.path(),
        &["flutter", "generate", "shader-uniforms", SHADER, "-o", DART],
    );
    assert_eq!(exit, Exit::Success, "{output}");
    let current = fs::read(root.path().join(DART)).unwrap();
    assert_eq!(run(root.path(), &["check"]).0, Exit::Success);
    let header = root.path().join(HEADER);
    let changed = fs::read_to_string(&header).unwrap().replace(
        "uniform vec4 tint;",
        "uniform vec4 tint;\nuniform float exposure;",
    );
    fs::write(header, changed).unwrap();
    for path in [SHADER, HEADER, DART] {
        let (exit, output) = run(root.path(), &["check", path]);
        assert_eq!(exit, Exit::Findings, "{output}");
        assert!(output.contains("shader/stale-uniforms"), "{output}");
        assert!(output.contains("Regenerate"), "{output}");
        assert!(output.contains(DART), "{output}");
    }
    assert_eq!(fs::read(root.path().join(DART)).unwrap(), current);
    fs::write(root.path().join("unrelated.dart"), "// Unrelated file.\n").unwrap();
    assert_eq!(
        run(root.path(), &["check", "unrelated.dart"]).0,
        Exit::Success
    );
}

#[test]
fn unsupported_or_ambiguous_uniforms_do_not_write_dart() {
    let root = tempfile::tempdir().unwrap();
    for (source, reason) in [
        ("uniform ivec3 value;\n", "unsupported uniform type"),
        ("uniform vec2 values[2];\n", "without an array"),
        ("uniform Test { float value; } data;\n", "uniform blocks"),
        (
            "layout(location = 2) uniform float value;\n",
            "explicit uniform layouts",
        ),
        (
            "#ifdef UNKNOWN\nuniform float value;\n#endif\n",
            "preprocessor condition",
        ),
        ("#include \"missing.glsl\"\n", "was not found"),
        ("#include \"test.frag\"\n", "include cycle"),
    ] {
        fs::write(root.path().join("test.frag"), source).unwrap();
        let (exit, output) = run(
            root.path(),
            &[
                "flutter",
                "generate",
                "shader-uniforms",
                "test.frag",
                "-o",
                DART,
            ],
        );
        assert_ne!(exit, Exit::Success, "{source}\n{output}");
        assert!(output.contains(reason), "{source}\n{output}");
        assert!(!root.path().join("lib").exists());
    }
}

#[test]
#[ignore = "requires the Flutter SDK used by the release gate"]
fn generated_setters_match_flutter_reflection_and_pass_analysis() {
    let flutter = tinker_testkit::slow::tool(
        if cfg!(windows) {
            "flutter.bat"
        } else {
            "flutter"
        },
        "install the Flutter SDK",
    )
    .unwrap();
    let engine = flutter.parent().unwrap().join("cache/artifacts/engine");
    let host = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", _) => "darwin-x64",
        ("windows", "aarch64") => "windows-arm64",
        ("windows", _) => "windows-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("linux", "riscv64") => "linux-riscv64",
        _ => "linux-x64",
    };
    let artifact = engine.join(host);
    let compiler = artifact.join(if cfg!(windows) {
        "impellerc.exe"
    } else {
        "impellerc"
    });
    let root = tempfile::tempdir().unwrap();
    copy_inputs(root.path());
    let mut include = std::ffi::OsString::from("--include=");
    include.push(artifact.join("shader_lib"));
    run_tool(
        Command::new(compiler)
            .current_dir(root.path())
            .args([
                "--sksl",
                "--iplr",
                "--json",
                "--verbose",
                "--input-type=frag",
                "--input=assets/paint.frag",
                "--include=assets",
                "--sl=shader.json",
                "--spirv=shader.spirv",
            ])
            .arg(include),
    );
    let reflection: Value =
        serde_json::from_slice(&fs::read(root.path().join("shader.json")).unwrap()).unwrap();
    let (exit, output) = run(
        root.path(),
        &[
            "--format",
            "json",
            "flutter",
            "generate",
            "shader-uniforms",
            SHADER,
            "-o",
            DART,
        ],
    );
    assert_eq!(exit, Exit::Success, "{output}");
    let generated: Value = serde_json::from_str(&output).unwrap();
    let uniforms = reflection["sksl"]["uniforms"].as_array().unwrap();
    let actual = generated["uniforms"].as_array().unwrap();
    assert_eq!(actual.len(), uniforms.len());
    let mut floats = 0;
    let mut images = 0;
    for (exposed, reflected) in actual.iter().zip(uniforms) {
        assert_eq!(exposed["name"], reflected["name"]);
        assert_eq!(reflected["array_elements"], 0);
        if exposed["type"] == "sampler2D" {
            assert_eq!(reflected["bit_width"], 0);
            assert_eq!(exposed["slot"], images);
            images += 1;
        } else {
            assert_eq!(reflected["bit_width"], 32);
            assert_eq!(exposed["slot"], floats);
            floats += reflected["rows"].as_u64().unwrap() * reflected["columns"].as_u64().unwrap();
        }
    }
    fs::write(
        root.path().join("pubspec.yaml"),
        "name: shader_uniform_fixtures\nenvironment:\n  sdk: '>=3.0.0 <4.0.0'\ndependencies:\n  flutter:\n    sdk: flutter\n",
    )
    .unwrap();
    for args in [&["pub", "get", "--offline"][..], &["analyze", "--no-pub"]] {
        run_tool(
            Command::new(&flutter)
                .current_dir(root.path())
                .args(args)
                .env("CI", "true")
                .env("FLUTTER_SUPPRESS_ANALYTICS", "true"),
        );
    }
}

fn run_tool(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn copy_inputs(root: &Path) {
    fs::create_dir_all(root.join("assets/parts")).unwrap();
    for path in [SHADER, HEADER] {
        fs::copy(Path::new(FIXTURE).join(path), root.join(path)).unwrap();
    }
}

fn run(root: &Path, args: &[&str]) -> (Exit, String) {
    let registry = registry(tinker_shader::register);
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut command = vec!["tinker", "--root", root.to_str().unwrap()];
    command.extend_from_slice(args);
    let exit = cli::run(&registry, command, &mut stdout, &mut stderr);
    if exit != Exit::Success {
        stdout.extend(stderr);
    }
    (exit, String::from_utf8(stdout).unwrap())
}

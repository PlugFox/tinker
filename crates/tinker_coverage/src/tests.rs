use std::ffi::OsString;
use std::fs;
use std::process::Command as Process;

use serde_json::Value;
use tinker_core::{Exit, cli};

use super::*;

fn invoke(root: &Path, args: &[&str]) -> (Exit, Vec<u8>, Vec<u8>) {
    let registry = tinker_testkit::registry(register);
    let arguments = [
        OsString::from("tinker"),
        "--root".into(),
        root.into(),
        "--format".into(),
        "json".into(),
    ]
    .into_iter()
    .chain(args.iter().map(OsString::from));
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let exit = cli::run(&registry, arguments, &mut stdout, &mut stderr);
    (exit, stdout, stderr)
}

fn result(root: &Path, args: &[&str], status: Exit) -> Value {
    let (exit, stdout, stderr) = invoke(root, args);
    assert_eq!(exit, status, "{}", String::from_utf8_lossy(&stderr));
    serde_json::from_slice(&stdout).unwrap()
}

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn merges_normalized_lcov_cobertura_and_istanbul_line_counts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "src/mixed.txt", "one\ntwo\nthree\nfour\n");
    write(
        root,
        "native.info",
        "TN:native\nSF:./src/mixed.txt\nDA:1,2,checksum\nDA:2,0\nend_of_record\n",
    );
    write(
        root,
        "reports/python.xml",
        r#"<?xml version="1.0"?>
<!DOCTYPE coverage SYSTEM "https://example.com/coverage.dtd">
<coverage><sources><source>src</source></sources><packages><package><classes>
  <class filename="mixed.txt"><methods><method><lines><line number="2" hits="3"/></lines></method></methods><lines><line number="2" hits="3"/><line number="3" hits="0"/></lines></class>
</classes></package></packages></coverage>
"#,
    );
    write(
        root,
        "reports/web.json",
        r#"{"src/mixed.txt": {"statementMap": {"0": {"start":{"line":1}},"1":{"start":{"line":4}}},"s":{"0":0,"1":4}}}"#,
    );
    let merged = result(
        root,
        &[
            "coverage",
            "merge",
            "native.info",
            "reports/python.xml",
            "reports/web.json",
            "./native.info",
        ],
        Exit::Success,
    );
    assert_eq!(
        merged["summary"],
        serde_json::json!({"covered":3,"total":4,"percent":75.0})
    );
    assert_eq!(
        merged["files"]["src/mixed.txt"]["lines"],
        serde_json::json!({"1":2,"2":3,"3":0,"4":4})
    );
}

#[test]
fn cobertura_resolves_source_roots_before_a_workspace_namesake() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "module.py", "def other(): return 1\n");
    write(root, "pkg/module.py", "def counted(): return 2\n");
    write(
        root,
        "reports/info.xml",
        r#"<coverage><sources><source>pkg</source></sources>
<packages><package><classes><class filename="module.py"><lines><line number="1" hits="2"/></lines></class></classes></package></packages></coverage>"#,
    );
    let merged = result(
        root,
        &["coverage", "merge", "reports/info.xml"],
        Exit::Success,
    );
    assert_eq!(
        merged["files"]["pkg/module.py"]["lines"],
        serde_json::json!({"1": 2})
    );
    assert!(merged["files"].get("module.py").is_none());
}

#[test]
fn maps_runner_prefixes_and_excludes_generated_sources() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "app.info",
        r"SF:C:\Users\user\checkout\module\lib\main.dart
DA:1,1
end_of_record
SF:C:\Users\user\checkout\module\lib\item.g.dart
DA:1,0
end_of_record
SF:C:\Users\user\checkout\module\lib\app_localizations.dart
DA:1,0
end_of_record
SF:C:\Users\user\checkout\module\lib\app_localizations_en.dart
DA:1,0
end_of_record
SF:C:\Users\user\checkout\module\lib\app_localizations_zh_Hant_TW.dart
DA:1,0
end_of_record
SF:C:\Users\user\checkout\module\lib\app_localizations_es_419.dart
DA:1,0
end_of_record
SF:C:\Users\user\checkout\module\lib\app_localizations_pt-BR.dart
DA:1,0
end_of_record
SF:C:\Users\user\checkout\module\lib\app_localizations_helpers.dart
DA:1,1
end_of_record
SF:C:\Users\user\checkout\outside.py
DA:1,2
end_of_record
",
    );
    let merged = result(
        root,
        &[
            "coverage",
            "merge",
            "--map-prefix",
            r"C:\Users\user\checkout\module=packages/sample",
            "app.info",
        ],
        Exit::Success,
    );
    assert!(
        merged["files"]
            .get("packages/sample/lib/main.dart")
            .is_some()
    );
    assert!(
        merged["files"]
            .get("packages/sample/lib/app_localizations_helpers.dart")
            .is_some()
    );
    assert_eq!(merged["summary"]["total"], 2);
    assert_eq!(merged["unmapped"].as_array().unwrap().len(), 1);
}

#[test]
fn istanbul_takes_the_largest_statement_count_per_line() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "web.json",
        r#"{"src/app.js":{"path":"src/app.js","statementMap":{"0":{"start":{"line":1}},"1":{"start":{"line":1}},"2":{"start":{"line":2},"skip":true}},"s":{"0":2,"1":3,"2":0}}}"#,
    );
    let merged = result(root, &["coverage", "merge", "web.json"], Exit::Success);
    assert_eq!(
        merged["files"]["src/app.js"]["lines"],
        serde_json::json!({"1":3})
    );
}

#[test]
fn unloaded_dart_files_add_zero_hit_statements_but_no_blank_lines() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "pubspec.yaml", "name: sample\n");
    write(root, "lib/seen.dart", "int covered() => 3;\n");
    write(
        root,
        "lib/unseen.dart",
        "// No coverage data.\nint unseen() => 9;\nint other() {\n  return 4;\n}\nint lazy = 5;\n",
    );
    write(root, "lib/generated.g.dart", "int generated() => 1;\n");
    write(
        root,
        "app.info",
        "SF:lib/seen.dart\nDA:1,1\nend_of_record\n",
    );
    let merged = result(root, &["coverage", "merge", "app.info"], Exit::Success);
    assert_eq!(merged["summary"]["percent"], 20.0);
    assert_eq!(
        merged["files"]["lib/unseen.dart"]["lines"],
        serde_json::json!({"2":0,"3":0,"4":0,"6":0})
    );
    assert!(merged["files"].get("lib/generated.g.dart").is_none());
}

#[test]
fn omitted_dart_source_matches_observed_runtime_lines() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "pubspec.yaml", "name: sample\n");
    // Both sources have the same shape. The reference LCOV line positions
    // come from calling each reachable member in a Flutter test.
    let source = "int get testValue => body(3);\n\
const base = 5;\n\
int lazy = body(1);\n\
int body(int n) {\n\
  final answer = n + base;\n\
  final build = (int input) => input + 1;\n\
  return build(\n\
    answer,\n\
  );\n\
}\n\
class TestValue {\n\
  final int x = body(2);\n\
  TestValue();\n\
}\n";
    write(root, "lib/observed.dart", source);
    write(root, "lib/unseen.dart", source);
    write(
        root,
        "app.info",
        "SF:lib/observed.dart\nDA:1,2\nDA:3,3\nDA:4,1\nDA:5,1\nDA:6,2\nDA:7,1\nDA:13,1\nend_of_record\n",
    );
    let merged = result(root, &["coverage", "merge", "app.info"], Exit::Success);
    assert_eq!(
        merged["files"]["lib/unseen.dart"]["lines"],
        serde_json::json!({"1":0,"3":0,"4":0,"5":0,"6":0,"7":0,"13":0})
    );
    assert_eq!(
        merged["files"]["lib/observed.dart"]["lines"],
        serde_json::json!({"1":2,"3":3,"4":1,"5":1,"6":2,"7":1,"13":1})
    );
}

#[test]
fn omitted_dart_source_uses_the_runner_coverage_directives() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "pubspec.yaml", "name: sample\n");
    write(root, "app.info", "");
    write(
        root,
        "lib/ignored.dart",
        "// coverage:ignore-file\nint neverCovered() => 2;\n",
    );
    write(
        root,
        "lib/mixed.dart",
        "int ignoredLine() => 3; // coverage:ignore-line\n\
int start() => 4; // coverage:ignore-start\n\
int inside() => 5;\n\
int end() => 6; // coverage:ignore-end\n\
String displayComment() => '// coverage:ignore-file';\n\
int visible() => 7;\n",
    );
    let merged = result(root, &["coverage", "merge", "app.info"], Exit::Success);
    assert!(merged["files"].get("lib/ignored.dart").is_none());
    assert_eq!(
        merged["files"]["lib/mixed.dart"]["lines"],
        serde_json::json!({"5":0,"6":0})
    );
}

fn git(root: &Path, args: &[&str]) {
    let output = Process::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=Test User",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=.",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn diff_counts_added_and_edited_worktree_lines_against_the_merge_base() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-b", "topic"]);
    write(
        root,
        "src/name with spaces.ts",
        "one\ntwo\nthree\nfour\nremove this\nsix\n",
    );
    write(root, "src/before.ts", "renamed without changes\n");
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "Common base"]);
    git(root, &["switch", "-c", "base"]);
    write(
        root,
        "src/name with spaces.ts",
        "base only change\ntwo\nthree\nfour\nremove this\nsix\n",
    );
    git(root, &["commit", "-am", "Change only on base"]);
    git(root, &["switch", "topic"]);
    git(root, &["mv", "src/before.ts", "src/after.ts"]);
    write(
        root,
        "src/name with spaces.ts",
        "one\nedited\nthree\nfour\nsix\n",
    );
    write(root, "src/new.ts", "added\n");
    write(
        root,
        "git.info",
        "SF:src/name with spaces.ts\nDA:1,2\nDA:2,0\nDA:5,2\nend_of_record\nSF:src/new.ts\nDA:1,1\nend_of_record\nSF:src/after.ts\nDA:1,1\nend_of_record\n",
    );
    let diff = result(
        root,
        &["coverage", "diff", "--changed-from", "base", "git.info"],
        Exit::Success,
    );
    assert_eq!(diff["summary"]["percent"], 50.0);
    assert_eq!(
        diff["files"]["src/name with spaces.ts"]["lines"],
        serde_json::json!({"2":0})
    );
    assert_eq!(
        diff["files"]["src/new.ts"]["lines"],
        serde_json::json!({"1":1})
    );
    assert!(diff["files"].get("src/after.ts").is_none());
}

#[test]
fn thresholds_use_the_selected_glob_and_participate_in_the_aggregate() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "src/core/logic.rs", "fn logic() {}\n");
    write(root, "src/example.rs", "fn example() {}\n");
    write(
        root,
        "report.info",
        "SF:src/core/logic.rs\nDA:1,0\nend_of_record\nSF:src/example.rs\nDA:1,1\nend_of_record\n",
    );
    write(
        root,
        "tinker.toml",
        "[coverage]\nreports = [\"report.info\"]\nminimum = 50.0\n[[coverage.thresholds]]\nglob = \"src/core/**\"\nminimum = 1.0\n",
    );
    let direct = result(root, &["coverage", "check"], Exit::Findings);
    assert_eq!(direct["counts"]["errors"], 1);
    assert!(
        direct["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("src/core/** has 0.00%")
    );
    let root_check = result(root, &["check"], Exit::Findings);
    assert_eq!(root_check["counts"]["errors"], 1);
    assert_eq!(
        result(root, &["check", "src/example.rs"], Exit::Success)["counts"]["errors"],
        0
    );
}

#[test]
fn malformed_report_and_invalid_threshold_fail_with_usage_status() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "broken.info",
        "SF:src/sample.rs\nDA:0,3\nend_of_record\n",
    );
    let (exit, _, stderr) = invoke(root, &["coverage", "merge", "broken.info"]);
    assert_eq!(exit, Exit::Usage);
    assert!(String::from_utf8_lossy(&stderr).contains("broken.info: LCOV line 2"));
    write(
        root,
        "report.info",
        "SF:src/sample.rs\nDA:1,2\nend_of_record\n",
    );
    let (exit, _, stderr) = invoke(
        root,
        &["coverage", "check", "--minimum", "101", "report.info"],
    );
    assert_eq!(exit, Exit::Usage);
    assert!(String::from_utf8_lossy(&stderr).contains("coverage threshold"));
}

#[test]
fn registry_exposes_the_typed_coverage_contract() {
    tinker_testkit::contract(register);
}

#[test]
fn mixed_language_fixture_renders_a_line_coverage_summary() {
    let case = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/coverage-merge/mixed");
    let result = tinker_testkit::cli(register, &case);
    assert_eq!(result.exit, Exit::Success, "{result}");
    assert_eq!(
        result.stdout,
        "src/color.js: 50.00% (1/2)\nsrc/surface.rs: 50.00% (1/2)\nTotal: 50.00% (2/4)\n"
    );
}

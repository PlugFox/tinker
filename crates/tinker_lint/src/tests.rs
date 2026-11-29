use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use tinker_core::Exit;
use tinker_testkit::{Outcome, cli};

fn fixture(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(path)
}

fn copy_tree(source: &Path, target: &Path) {
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let target = target.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            fs::create_dir(&target).unwrap();
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn report(outcome: &Outcome) -> Value {
    assert_eq!(outcome.stderr, "");
    serde_json::from_str(&outcome.stdout).unwrap()
}

#[test]
fn configured_rules_apply_their_constraints_and_keep_source_locations() {
    let outcome = cli(crate::register, &fixture("rust-lint-check/stable"));
    assert_eq!(outcome.exit, Exit::Findings);
    assert_eq!(outcome.files.len(), 0);
    let report = report(&outcome);
    let diagnostics = report["diagnostics"].as_array().unwrap();
    let [finding] = diagnostics.as_slice() else {
        panic!("expected one finding: {report}");
    };
    assert_eq!(finding["code"], "replace-number-call");
    assert_eq!(finding["severity"], "error");
    assert_eq!(
        finding["provenance"],
        "Synthetic fixture for a number-only replacement."
    );
    assert_eq!(finding["message"], "Use new_name for 3.");
    assert_eq!(finding["location"]["path"], "src/matched.rs");
    assert_eq!(finding["location"]["span"]["start"]["line"], 2);
    assert_eq!(finding["location"]["span"]["start"]["column"], 16);
    assert_eq!(finding["location"]["span"]["end"]["column"], 27);
}

#[test]
fn a_rewrite_proposes_an_exact_edit_without_writing() {
    let case = fixture("rust-lint-check/stable");
    let outcome = cli(crate::register, &case);
    assert_eq!(outcome.exit, Exit::Findings);
    assert_eq!(outcome.files.len(), 0);
    let report = report(&outcome);
    let proposal = report["diagnostics"][0]["fix"].as_array().unwrap();
    let [proposal] = proposal.as_slice() else {
        panic!("expected one file edit: {proposal:?}");
    };
    assert_eq!(proposal["kind"], "edit");
    assert_eq!(proposal["path"], "src/matched.rs");
    let edits = proposal["edits"].as_array().unwrap();
    let [edit] = edits.as_slice() else {
        panic!("expected one text edit: {edits:?}");
    };
    let start = usize::try_from(edit["start"].as_u64().unwrap()).unwrap();
    let end = usize::try_from(edit["end"].as_u64().unwrap()).unwrap();
    let (original, expected) = (
        fs::read_to_string(case.join("src/matched.rs")).unwrap(),
        fs::read_to_string(case.join("expected/matched.txt")).unwrap(),
    );
    let mut preview = original.clone();
    preview.replace_range(start..end, edit["text"].as_str().unwrap());
    assert_eq!(preview, expected);
    assert_eq!(
        fs::read_to_string(case.join("src/matched.rs")).unwrap(),
        original
    );

    let temporary = tempfile::tempdir().unwrap();
    copy_tree(&case, temporary.path());
    fs::write(temporary.path().join("src/matched.rs"), preview).unwrap();
    let rewritten = cli(crate::register, temporary.path());
    assert_eq!(rewritten.exit, Exit::Success);
    assert_eq!(self::report(&rewritten)["counts"]["errors"], 0);
}

#[test]
fn previews_are_opt_in_in_the_command_and_project_configuration() {
    let case = fixture("rust-lint-check/preview");
    let explicit = cli(crate::register, &case);
    assert_eq!(explicit.exit, Exit::Success);
    assert!(explicit.stdout.contains("warning[draft-call]"));
    let temporary = tempfile::tempdir().unwrap();
    copy_tree(&case, temporary.path());
    fs::write(temporary.path().join("cmd"), "rust lint check\n").unwrap();
    let disabled = cli(crate::register, temporary.path());
    assert_eq!(disabled.exit, Exit::Success);
    assert_eq!(disabled.stdout, "0 errors, 0 warnings\n");
    fs::write(
        temporary.path().join("tinker.toml"),
        "[lint]\nrule_dirs = [\"rules\"]\npreview = true\n",
    )
    .unwrap();
    assert_eq!(cli(crate::register, temporary.path()), explicit);
    fs::write(temporary.path().join("cmd"), "check\n").unwrap();
    assert_eq!(cli(crate::register, temporary.path()), explicit);
}

#[test]
fn a_registered_lint_produces_the_same_aggregate_report() {
    let case = fixture("rust-lint-check/stable");
    let direct = cli(crate::register, &case);
    assert_eq!(direct.exit, Exit::Findings);
    let temporary = tempfile::tempdir().unwrap();
    copy_tree(&case, temporary.path());
    fs::write(temporary.path().join("cmd"), "check src --format json\n").unwrap();
    assert_eq!(cli(crate::register, temporary.path()), direct);
}

#[test]
fn one_domain_checks_every_supported_language() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    fs::create_dir(root.join("rules")).unwrap();
    fs::write(
        root.join("tinker.toml"),
        "[lint]\nrule_dirs = [\"rules\"]\n",
    )
    .unwrap();
    let mut rule_documents = Vec::new();
    let examples = [
        (
            "dart",
            "dart",
            "example.dart",
            "void legacy() {}",
            "void current() {}",
        ),
        (
            "rust",
            "rust",
            "example.rs",
            "fn legacy() {}",
            "fn current() {}",
        ),
        (
            "typescript",
            "ts",
            "example.ts",
            "const legacy = 1;",
            "const current = 1;",
        ),
        (
            "tsx",
            "ts",
            "example.tsx",
            "const tag = <Legacy />;",
            "const tag = <Current />;",
        ),
        ("python", "python", "example.py", "legacy(1)", "current(1)"),
        (
            "yaml",
            "yaml",
            "example.yaml",
            "legacy: true",
            "current: true",
        ),
    ];
    for (language, _, file, pattern, _) in examples {
        let metadata = if language == "yaml" {
            "\nmetadata:\n  legacy: true"
        } else {
            ""
        };
        rule_documents.push(format!(
            "id: {language}-rule\nlanguage: {language}\npattern: '{pattern}'\nmessage: Synthetic finding.\nprovenance: Created for this fixture.\npreview: false{metadata}\n"
        ));
        fs::write(root.join(file), format!("{pattern}\n")).unwrap();
    }
    fs::write(root.join("rules/all.yaml"), rule_documents.join("---\n")).unwrap();
    for (language, command, file, _, _) in examples {
        fs::write(
            root.join("cmd"),
            format!("{command} lint check {file} --format json\n"),
        )
        .unwrap();
        let outcome = cli(crate::register, root);
        assert_eq!(outcome.exit, Exit::Success, "{file}: {outcome}");
        let report = report(&outcome);
        assert_eq!(report["counts"]["warnings"], 1, "{file}: {report}");
        assert_eq!(report["diagnostics"][0]["code"], format!("{language}-rule"));
    }
    fs::write(root.join("cmd"), "check --format json\n").unwrap();
    let aggregate = cli(crate::register, root);
    assert_eq!(aggregate.exit, Exit::Success, "{aggregate}");
    assert_eq!(report(&aggregate)["counts"]["warnings"], 6);

    for (_, _, file, _, clean) in examples {
        fs::write(root.join(file), format!("{clean}\n")).unwrap();
    }
    let clean = cli(crate::register, root);
    assert_eq!(clean.exit, Exit::Success, "{clean}");
    assert_eq!(report(&clean)["counts"]["warnings"], 0);
}

#[test]
fn invalid_rule_files_explain_the_configuration_error() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    fs::create_dir(root.join("rules")).unwrap();
    fs::write(
        root.join("tinker.toml"),
        "[lint]\nrule_dirs = [\"rules\"]\n",
    )
    .unwrap();
    fs::write(
        root.join("rules/misconfigured.yml"),
        "id: conflicting\nlanguage: rust\nprovenance: Synthetic error.\nmessage: Test\npattern: legacy()\nrule: { kind: call_expression }\n",
    )
    .unwrap();
    fs::write(root.join("cmd"), "rust lint rules\n").unwrap();
    let outcome = cli(crate::register, root);
    assert_eq!(outcome.exit, Exit::Usage);
    assert!(outcome.stderr.contains("misconfigured.yml"), "{outcome}");
    assert!(
        outcome.stderr.contains("use either pattern or rule"),
        "{outcome}"
    );
}

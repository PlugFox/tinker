use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::Value;
use tinker_core::Exit;
use tinker_testkit::{Outcome, cli};

use crate::icu::{self, Argument, Syntax};

fn write(root: &Path, path: &str, content: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn run(root: &Path, args: &str) -> Outcome {
    write(root, "cmd", args);
    cli(crate::register, root)
}

fn diagnostics(outcome: &Outcome) -> Vec<Value> {
    assert_eq!(outcome.stderr, "", "{outcome}");
    let report: Value = serde_json::from_str(&outcome.stdout).unwrap();
    report["diagnostics"].as_array().unwrap().clone()
}

#[test]
fn bundle_checks_compare_keys_and_nested_placeholders() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    write(
        root,
        "lib/l10n/app_en.arb",
        r#"{
      "cart": "{count, plural, =0 {Empty} one {{customer} has one} other {{customer} has {count}}}",
      "farewell": "Bye",
      "broken": "{type, select, one {One} other {Other}}"
    }"#,
    );
    write(
        root,
        "lib/l10n/app_fr.arb",
        r#"{
      "cart": "{count, plural, one {{name} a un} other {{name} a {count}}}",
      "broken": "{type, select, one {Un}}"
    }"#,
    );
    let direct = run(root, "flutter l10n check --format json");
    assert_eq!(direct.exit, Exit::Findings, "{direct}");
    let codes: BTreeSet<_> = diagnostics(&direct)
        .into_iter()
        .map(|finding| finding["code"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        codes,
        ["l10n/icu", "l10n/placeholders", "l10n/missing-key"]
            .map(str::to_owned)
            .into()
    );
    assert_eq!(run(root, "check --format json"), direct);
}

#[test]
fn the_icu_parser_walks_nested_branches_and_requires_other() {
    let source = "{count, plural, =0 {Empty} one {{kind, select, formal {{who}} other {'{display}'}}} other {{count} more}}";
    let mut literal = Vec::new();
    let arguments = icu::parse(
        source,
        Syntax {
            escaping: true,
            relaxed: false,
        },
        &BTreeSet::new(),
        |span| literal.push(&source[span]),
    )
    .unwrap();
    assert_eq!(arguments["count"], Argument::Plural);
    assert_eq!(arguments["kind"], Argument::Select);
    assert_eq!(arguments["who"], Argument::Value);
    assert_eq!(arguments.len(), 3);
    assert!(literal.contains(&"'{display}'"));
    let error = icu::parse(
        "{n, plural, one {Single}}",
        Syntax::default(),
        &BTreeSet::new(),
        |_| {},
    )
    .unwrap_err();
    assert!(error.contains("other"));
    assert!(
        icu::parse(
            "{n, plural, other {A} other {B}}",
            Syntax::default(),
            &BTreeSet::new(),
            |_| {}
        )
        .is_err()
    );
    assert!(
        icu::parse(
            "{value, date, ::yMMMd}",
            Syntax::default(),
            &BTreeSet::new(),
            |_| {}
        )
        .is_ok()
    );
}

#[test]
fn project_conventions_use_the_configured_template_and_dart_receivers() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    write(
        root,
        "l10n.yaml",
        "arb-dir: strings\ntemplate-arb-file: base.arb\noutput-class: Strings\nuse-escaping: true\n",
    );
    write(
        root,
        "strings/base.arb",
        r#"{"direct": "Open", "alias": "Alias", "extension": "Extra", "unused": "Unused", "escaped": "'{literal}'"}"#,
    );
    write(
        root,
        "lib/view.dart",
        "void view(dynamic context, dynamic unrelated) {\n  final strings = Strings.of(context)!;\n  use(Strings.of(context)!.direct, strings.alias, context.l10n.extension);\n  unrelated.unused();\n}",
    );
    let outcome = run(root, "flutter l10n check --format json");
    assert_eq!(outcome.exit, Exit::Success, "{outcome}");
    let found = diagnostics(&outcome);
    assert_eq!(found.len(), 2, "{found:?}");
    let keys: BTreeSet<_> = found
        .iter()
        .map(|item| item["location"]["pointer"].as_str().unwrap())
        .collect();
    assert_eq!(keys, ["/escaped", "/unused"].into());
    assert!(found.iter().all(|item| item["code"] == "l10n/unused-key"));
}

#[test]
fn malformed_arb_and_duplicate_keys_are_reported() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    write(
        root,
        "lib/l10n/app_en.arb",
        r#"{"duplicate":"One","duplicate":"Two"}"#,
    );
    let outcome = run(root, "flutter l10n check --format json");
    assert_eq!(outcome.exit, Exit::Findings, "{outcome}");
    let found = diagnostics(&outcome);
    assert_eq!(found[0]["code"], "l10n/arb");
    assert!(
        found[0]["message"]
            .as_str()
            .unwrap()
            .contains("duplicate ARB key")
    );
}

#[test]
fn dart_widget_positions_are_checked_by_both_entry_points() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    write(
        root,
        "lib/view.dart",
        r"Widget build(BuildContext context) => Column(children: [
  const Text('Café'),
  SelectableText(context.l10n.help),
  Text('$total'),
  const Tooltip(message: 'A tip'),
  InputDecoration(labelText: 'Email', hintText: '   '),
  Text(on ? 'Ready' : context.l10n.loading),
  Image.asset('assets/logo.png', key: ValueKey('logo'), semanticLabel: 'Company logo'),
  Builder(builder: (context) { debugPrint('Widget built'); return const SizedBox(); }),
]);",
    );
    write(
        root,
        "test/view_test.dart",
        "final sample = Text('Example');",
    );
    write(
        root,
        "lib/samples_test.dart",
        "final sample = Text('Example');",
    );
    write(
        root,
        "lib/generated/stubs.dart",
        "final sample = Text('Example');",
    );
    let outcome = run(root, "flutter l10n check . --format json");
    assert_eq!(outcome.exit, Exit::Success, "{outcome}");
    assert_eq!(run(root, "check . --format json"), outcome);
    let findings = diagnostics(&outcome);
    assert_eq!(findings.len(), 5, "{findings:?}");
    assert!(
        findings
            .iter()
            .all(|item| item["code"] == "l10n/hardcoded-string"
                && item["location"]["path"] == "lib/view.dart")
    );
    assert_eq!(
        findings[0]["location"]["span"],
        serde_json::json!({
            "start": {"line": 2, "column": 14}, "end": {"line": 2, "column": 20}
        })
    );
    assert_eq!(findings[1]["location"]["span"]["start"]["line"], 5);
}

#[test]
fn dart_suppressions_require_a_reason() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    write(
        root,
        "lib/view.dart",
        r"final widgets = [
  // tinker:ignore l10n/hardcoded-string -- A name whose spelling is fixed
  Text('Example'),
  Text('Keep this language'), // tinker:ignore l10n/hardcoded-string -- Language sample
  // tinker:ignore l10n/hardcoded-string --
  Text('Please continue'),
];",
    );
    let outcome = run(root, "flutter l10n check --format json");
    assert_eq!(outcome.exit, Exit::Success, "{outcome}");
    let findings = diagnostics(&outcome);
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert_eq!(findings[0]["code"], "l10n/suppression");
    assert_eq!(findings[1]["code"], "l10n/hardcoded-string");
    assert_eq!(findings[1]["location"]["span"]["start"]["line"], 6);
}

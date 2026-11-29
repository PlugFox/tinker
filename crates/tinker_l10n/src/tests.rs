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
        .filter(|finding| finding["code"] != "l10n/format")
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
    let found: Vec<_> = diagnostics(&outcome)
        .into_iter()
        .filter(|finding| finding["code"] != "l10n/format")
        .collect();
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

fn run_in_place(root: &Path, args: &str) -> Outcome {
    let mut registry = tinker_core::Registry::new(tinker_core::GROUPS);
    tinker_core::builtin::register(&mut registry);
    crate::register(&mut registry);
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let exit = tinker_core::cli::run(
        &registry,
        ["tinker", "--root", root.to_str().unwrap()]
            .into_iter()
            .chain(args.split_whitespace()),
        &mut stdout,
        &mut stderr,
    );
    Outcome {
        exit,
        stdout: String::from_utf8(stdout).unwrap(),
        stderr: String::from_utf8(stderr).unwrap(),
        files: std::collections::BTreeMap::new(),
    }
}

#[test]
fn catalogs_round_trip_metadata_and_escaping() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let arb = r#"{
      "@@locale": "en",
      "salute": "Hello, \"{name}\" & <friends>\r\nWelcome!",
      "@salute": {"description": "Greeting, & a hint", "placeholders": {"name": {"type": "String", "example": "Lee"}}, "context": "first screen", "numericHint": 900719925474099312345},
      "empty": ""
    }"#;
    write(root, "lib/l10n/app_en.arb", arb);
    let original: Value = serde_json::from_str(arb).unwrap();
    for extension in ["csv", "xlf"] {
        let catalog = format!("translations.{extension}");
        let exported = run_in_place(
            root,
            &format!("flutter l10n export -o {catalog} --locale pt-BR"),
        );
        assert_eq!(exported.exit, Exit::Success, "{exported}");
        let exchange = fs::read_to_string(root.join(&catalog)).unwrap();
        assert!(exchange.contains("placeholders"), "{exchange}");
        if extension == "xlf" {
            assert!(exchange.contains("Greeting, &amp; a hint"));
            assert!(exchange.contains("&lt;friends&gt;&#13;&#10;"));
        } else {
            assert!(exchange.contains("Greeting, & a hint"));
        }
        let target = format!("translation_{extension}.arb");
        let imported = run_in_place(
            root,
            &format!("flutter l10n import {catalog} -o {target} --template lib/l10n/app_en.arb"),
        );
        assert_eq!(imported.exit, Exit::Success, "{imported}");
        let recovered: Value =
            serde_json::from_slice(&fs::read(root.join(target)).unwrap()).unwrap();
        assert_eq!(recovered["@@locale"], "pt_BR");
        assert_eq!(recovered["salute"], original["salute"]);
        assert_eq!(recovered["empty"], "");
        assert_eq!(recovered["@salute"], original["@salute"]);
    }
}

#[test]
fn translation_import_rejects_incompatible_placeholders_without_writing() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    write(
        root,
        "input.csv",
        "key,source,translation\nsalute,Hello {name},Bonjour {who}\n",
    );
    write(root, "app_fr.arb", "{}");
    let rejected = run_in_place(root, "flutter l10n import input.csv -o app_fr.arb");
    assert_ne!(rejected.exit, Exit::Success, "{rejected}");
    assert!(
        rejected.stderr.contains("placeholders differ"),
        "{rejected}"
    );
    assert_eq!(fs::read_to_string(root.join("app_fr.arb")).unwrap(), "{}");

    write(
        root,
        "input.xlf",
        r#"<xliff xmlns="urn:oasis:names:tc:xliff:document:2.0" version="2.0" srcLang="en" trgLang="fr">
        <file id="example"><unit id="salute">
          <segment><source>Hi <ph id="p" equiv="{name}"/></source><target>Salut <ph id="p" equiv="{name}"/></target></segment>
          <segment><source>!</source><target> !</target></segment>
        </unit></file></xliff>"#,
    );
    let accepted = run_in_place(root, "flutter l10n import input.xlf -o app_fr.arb");
    assert_eq!(accepted.exit, Exit::Success, "{accepted}");
    let arb: Value = serde_json::from_slice(&fs::read(root.join("app_fr.arb")).unwrap()).unwrap();
    assert_eq!(arb["salute"], "Salut {name} !");
    assert_eq!(arb["@@locale"], "fr");
}

#[test]
fn arb_format_is_an_idempotent_safe_fix() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    let path = "lib/l10n/app_en.arb";
    let original = r#"{"last":"Leave \u0061s-is","@first":{"details":[{}, [], 900719925474099312345]},"first":"Start","@@locale":"en"}"#;
    write(root, path, original);
    let result = run_in_place(root, "check --format json");
    let reports = diagnostics(&result);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0]["code"], "l10n/format");
    assert_eq!(reports[0]["fix"]["applicability"], "safe");

    let preview = run_in_place(root, "flutter l10n format --dry-run");
    assert_eq!(preview.exit, Exit::Success, "{preview}");
    assert!(
        preview.stdout.contains("+  \"first\": \"Start\","),
        "{preview}"
    );
    assert_eq!(fs::read_to_string(root.join(path)).unwrap(), original);
    let applied = run_in_place(root, "check --fix --format json");
    assert_eq!(applied.exit, Exit::Success, "{applied}");
    let normalized = fs::read_to_string(root.join(path)).unwrap();
    assert_eq!(
        normalized,
        r#"{
  "@@locale": "en",
  "first": "Start",
  "@first": {
    "details": [
      {},
      [],
      900719925474099312345
    ]
  },
  "last": "Leave \u0061s-is"
}
"#
    );
    let again = run_in_place(root, "flutter l10n format --format json");
    assert_eq!(again.exit, Exit::Success, "{again}");
    let rendered: Value = serde_json::from_str(&again.stdout).unwrap();
    assert_eq!(rendered["changes"], serde_json::json!([]));
    assert_eq!(fs::read_to_string(root.join(path)).unwrap(), normalized);
}

#[test]
fn pseudo_locale_lengthens_display_text_without_changing_icu_arguments() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path();
    write(root, "l10n.yaml", "use-escaping: true\n");
    let source = "Hello {count, plural, one {{who} carries one} other {{mode, select, quick {Run} other {Wait for {who}}}}} '{literal}'";
    write(
        root,
        "lib/l10n/app_en.arb",
        &serde_json::json!({"mail": source, "@mail": {"description": "Notification"}}).to_string(),
    );
    let path = "lib/l10n/app_en_XA.arb";
    let preview = run_in_place(root, &format!("flutter l10n pseudo -o {path} --dry-run"));
    assert_eq!(preview.exit, Exit::Success, "{preview}");
    assert!(!root.join(path).exists());
    let result = run_in_place(root, &format!("flutter l10n pseudo -o {path}"));
    assert_eq!(result.exit, Exit::Success, "{result}");
    let arb: Value = serde_json::from_slice(&fs::read(root.join(path)).unwrap()).unwrap();
    let pseudo = arb["mail"].as_str().unwrap();
    assert_eq!(arb["@@locale"], "en_XA");
    assert_eq!(arb["@mail"]["description"], "Notification");
    assert!(pseudo.starts_with("［Ħééľľóó "), "{pseudo}");
    assert!(pseudo.ends_with('］'));
    assert!(pseudo.chars().count() > source.chars().count() + 2);
    for syntax in ["{count, plural,", "{mode, select,", "{who}", "other {"] {
        assert_eq!(
            pseudo.matches(syntax).count(),
            source.matches(syntax).count()
        );
    }
    let options = Syntax {
        escaping: true,
        relaxed: false,
    };
    let expected = icu::parse(source, options, &BTreeSet::new(), |_| {}).unwrap();
    let actual = icu::parse(pseudo, options, &BTreeSet::new(), |_| {}).unwrap();
    assert_eq!(expected, actual);
}

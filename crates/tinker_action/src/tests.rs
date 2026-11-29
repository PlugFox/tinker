use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tempfile::TempDir;
use tinker_core::{
    Change, Changes, Command, Ctx, Diagnostic, Effect, Error, Exit, Location, Meta, Registry,
    Render, Report, Severity, Status,
};

use super::{Analysis, Options, analyze, write_outputs, write_summary};

const PROPOSED: &[u8] = &[0, 255, 31];
const ORIGINAL: &[u8] = &[0, 155];

struct Example;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
struct Input {
    message: String,
}

#[derive(JsonSchema, Serialize)]
struct Output {
    message: String,
    report: Report,
    changes: Changes,
}

impl Render for Output {
    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        write!(out, "{}", self.message)
    }

    fn status(&self) -> Status {
        Status::Findings
    }

    fn report(&self) -> Option<&Report> {
        Some(&self.report)
    }

    fn changes(&self) -> Option<&Changes> {
        Some(&self.changes)
    }
}

impl Command for Example {
    type Input = Input;
    type Output = Output;

    const META: Meta = Meta {
        path: &["example"],
        summary: "Synthetic typed command",
        toolset: None,
        effect: Effect::Writes { destructive: false },
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &[],
    };

    fn run(&self, _ctx: &Ctx, input: Input) -> Result<Output, Error> {
        Ok(Output {
            message: input.message.clone(),
            report: Report {
                diagnostics: (0..12)
                    .map(|index| Diagnostic {
                        location: Location::File {
                            path: "source.txt".into(),
                            span: None,
                        },
                        severity: Severity::Error,
                        code: format!("example-{index:02}"),
                        message: input.message.clone(),
                        fix: None,
                        provenance: None,
                    })
                    .collect(),
            },
            changes: Changes(vec![Change::Replace {
                path: PathBuf::from("data.bin"),
                bytes: PROPOSED.into(),
            }]),
        })
    }
}

fn scenario() -> (Registry, TempDir, TempDir, Options) {
    let mut registry = Registry::new(&[]);
    registry.add(Example);
    let workspace = tempfile::tempdir().unwrap();
    let directory = tempfile::tempdir().unwrap();
    fs::write(workspace.path().join("data.bin"), ORIGINAL).unwrap();
    let options = Options {
        command: "example".into(),
        args: vec!["text with spaces, quotes ' and \"".into()],
        sarif: false,
        suggestions: false,
        binary_fixes: false,
    };
    (registry, workspace, directory, options)
}

#[test]
fn typed_command_uses_workspace_preview_and_caps_annotations() {
    let (registry, workspace, directory, mut options) = scenario();
    let text = "sample\n::stop-commands::decoy";
    options.args[0] = text.into();
    let result = analyze(
        &registry,
        workspace.path(),
        directory.path(),
        &options,
        None,
        true,
    )
    .unwrap();
    assert_eq!(result.exit, Exit::Findings);
    assert_eq!(result.text, text);
    assert_eq!(result.dropped, 2);
    assert!(result.sarif.is_none());
    assert!(result.review.is_none());
    assert!(result.binary_fixes.is_none());
    assert_eq!(
        fs::read(workspace.path().join("data.bin")).unwrap(),
        ORIGINAL
    );
    let annotations = fs::read_to_string(result.annotations.unwrap()).unwrap();
    assert_eq!(annotations.lines().count(), 10);
    assert!(annotations.lines().all(|line| {
        line.starts_with("::error ") && line.ends_with("sample%0A::stop-commands::decoy")
    }));
    options.args.splice(
        0..0,
        ["--root".into(), directory.path().display().to_string()],
    );
    assert!(matches!(
        analyze(
            &registry,
            workspace.path(),
            directory.path(),
            &options,
            None,
            true
        ),
        Err(Error::Usage(_))
    ));
}

#[test]
fn explicit_file_fix_options_are_rejected() {
    let (registry, _, _, mut options) = scenario();
    for arg in ["--fix", "--unsafe-fixes=true", "--diff"] {
        options.args = vec![arg.into()];
        assert!(matches!(options.arguments(&registry), Err(Error::Usage(_))));
    }
    options.args = vec!["--".into(), "--fix".into()];
    assert_eq!(
        options.arguments(&registry).unwrap(),
        ["example", "--", "--fix"]
    );
}

#[test]
fn sarif_overflow_is_opt_in_and_contains_every_finding() {
    let (registry, workspace, directory, mut options) = scenario();
    options.sarif = true;
    let blocked = analyze(
        &registry,
        workspace.path(),
        directory.path(),
        &options,
        None,
        false,
    )
    .unwrap();
    assert!(blocked.sarif.is_none());
    let allowed = analyze(
        &registry,
        workspace.path(),
        directory.path(),
        &options,
        None,
        true,
    )
    .unwrap();
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(allowed.sarif.unwrap()).unwrap()).unwrap();
    assert_eq!(report["version"], "2.1.0");
    assert_eq!(report["runs"][0]["results"].as_array().unwrap().len(), 12);
}

#[test]
fn binary_fix_is_staged_as_bytes_without_applying_it() {
    let (registry, workspace, directory, mut options) = scenario();
    options.binary_fixes = true;
    let result = analyze(
        &registry,
        workspace.path(),
        directory.path(),
        &options,
        None,
        false,
    )
    .unwrap();
    let output = result.binary_fixes.as_deref().unwrap();
    assert_eq!(fs::read(output.join("data.bin")).unwrap(), PROPOSED);
    assert_eq!(
        fs::read(workspace.path().join("data.bin")).unwrap(),
        ORIGINAL
    );
}

#[test]
fn summary_treats_command_text_as_data() {
    let directory = tempfile::tempdir().unwrap();
    let result = Analysis::new(Exit::Usage, "</pre><img>&\u{1b}".into());
    let summary = directory.path().join("summary");
    write_summary(&summary, &result).unwrap();
    let contents = fs::read_to_string(summary).unwrap();
    assert!(contents.contains("Command exit code: 2"));
    assert!(contents.contains("<pre>&lt;/pre&gt;&lt;img&gt;&amp;</pre>"));
    let outputs = directory.path().join("outputs");
    write_outputs(&outputs, &result).unwrap();
    assert_eq!(fs::read_to_string(outputs).unwrap(), "exit-code=2\n");
}

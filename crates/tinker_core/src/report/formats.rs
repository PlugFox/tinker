//! Machine-readable diagnostic output for code scanning and workflow logs.

use std::collections::{BTreeMap, btree_map::Entry};
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::Path;

use serde_json::{Value, json};

use super::{Location, Report, Severity};
use crate::{Ctx, Fingerprints};

const SCHEMA: &str =
    "https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/schemas/sarif-schema-2.1.0.json";
const GITHUB_LIMIT: usize = 10;

impl Report {
    /// A SARIF 2.1.0 log with relative artifact URIs and stable fingerprints.
    #[must_use]
    pub fn sarif(&self, ctx: &Ctx) -> Value {
        let mut fingerprints = Fingerprints::new(ctx);
        let mut rule_indices = BTreeMap::new();
        let mut rules = Vec::new();
        let ordered = self.ordered();
        let results: Vec<_> = ordered
            .into_iter()
            .map(|diagnostic| {
                let entry = rule_indices.entry(diagnostic.code.as_str());
                let index = match entry {
                    Entry::Occupied(entry) => *entry.get(),
                    Entry::Vacant(entry) => {
                        let index = rules.len();
                        rules.push(json!({
                            "id": diagnostic.code,
                            "shortDescription": {"text": diagnostic.message},
                            "help": {"text": diagnostic.provenance.as_deref().unwrap_or(&diagnostic.message)},
                        }));
                        *entry.insert(index)
                    }
                };
                let path = ctx.relative(Path::new(diagnostic.location.path()));
                let mut physical = json!({"artifactLocation": {"uri": uri_path(&path)}});
                if let Some(span) = diagnostic.location.span() {
                    physical["region"] = json!({
                        "startLine": span.start.line.max(1),
                        "startColumn": span.start.column.max(1),
                        "endLine": span.end.line.max(1),
                        "endColumn": span.end.column.max(1),
                    });
                }
                let mut location = json!({"physicalLocation": physical});
                match &diagnostic.location {
                    Location::Pointer { pointer, .. } => {
                        location["properties"] = json!({"tinkerJsonPointer": pointer});
                    }
                    Location::Node { node, .. } => {
                        location["properties"] = json!({"tinkerNode": node});
                    }
                    Location::File { .. } => {}
                }
                let level = match diagnostic.severity {
                    Severity::Error => "error",
                    Severity::Warning => "warning",
                    Severity::Info => "note",
                };
                json!({
                    "ruleId": diagnostic.code,
                    "ruleIndex": index,
                    "level": level,
                    "message": {"text": diagnostic.message},
                    "locations": [location],
                    "partialFingerprints": {"tinker/v1": fingerprints.of(diagnostic)},
                })
            })
            .collect();
        json!({
            "$schema": SCHEMA,
            "version": if cfg!(mutant = "mutant_sarif_wrong_version") {"2.0.0"} else {"2.1.0"},
            "runs": [{
                "tool": {"driver": {"name": "tinker", "version": env!("CARGO_PKG_VERSION"), "rules": rules}},
                "columnKind": "unicodeCodePoints",
                "results": results,
            }],
        })
    }

    /// Render GitHub workflow commands and return the number omitted at the step cap.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if the writer fails.
    pub fn render_github(&self, ctx: &Ctx, out: &mut dyn Write) -> io::Result<usize> {
        let mut counts = [0; 3];
        let mut dropped = 0;
        for diagnostic in self.ordered() {
            let (level, index) = match diagnostic.severity {
                Severity::Error => ("error", 0),
                Severity::Warning => ("warning", 1),
                Severity::Info => ("notice", 2),
            };
            let count = &mut counts[index];
            if *count == GITHUB_LIMIT && !cfg!(mutant = "mutant_github_uncapped") {
                dropped += 1;
                continue;
            }
            *count += 1;
            let path = ctx.relative(Path::new(diagnostic.location.path()));
            write!(out, "::{level} file={}", escape_property(&path))?;
            if let Some(span) = diagnostic.location.span() {
                write!(out, ",line={}", span.start.line.max(1))?;
                if span.start.line == span.end.line {
                    write!(out, ",col={}", span.start.column.max(1))?;
                }
            }
            writeln!(
                out,
                ",title={}::{}",
                escape_property(&diagnostic.code),
                escape_data(&diagnostic.message),
            )?;
        }
        if dropped > 0 {
            writeln!(
                out,
                "tinker: {dropped} annotations omitted at GitHub's per-step limit of {GITHUB_LIMIT} per severity"
            )?;
        }
        Ok(dropped)
    }
}

fn uri_path(path: &str) -> String {
    let mut uri = String::new();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri
}

fn escape_data(value: &str) -> String {
    if cfg!(mutant = "mutant_github_unescaped") {
        return value.into();
    }
    value
        .replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

fn escape_property(value: &str) -> String {
    escape_data(value).replace(':', "%3A").replace(',', "%2C")
}

#[cfg(test)]
mod tests {
    use std::fs;

    use clap::Args;
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    use super::*;
    use crate::{
        Command, Diagnostic, Effect, Error, Exit, GROUPS, Meta, Position, Registry, Span, cli,
    };

    const PATH: &str = "src/a%25 ::,\r\nβ.rs";

    #[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
    struct Input {}

    struct Fixture;

    impl Command for Fixture {
        type Input = Input;
        type Output = Report;

        const META: Meta = Meta {
            path: &["fixture"],
            summary: "Report a synthetic diagnostic",
            toolset: None,
            effect: Effect::ReadOnly,
            idempotent: true,
            programs: &[],
            version: 1,
            examples: &[],
        };

        fn run(&self, _ctx: &Ctx, _input: Input) -> Result<Report, Error> {
            Ok(Report {
                diagnostics: vec![
                    diagnostic(PATH, Severity::Error),
                    diagnostic("w.rs", Severity::Warning),
                ],
            })
        }
    }

    fn diagnostic(path: &str, severity: Severity) -> Diagnostic {
        Diagnostic {
            location: Location::File {
                path: path.into(),
                span: Some(Span {
                    start: Position { line: 2, column: 2 },
                    end: Position { line: 2, column: 7 },
                }),
            },
            severity,
            code: "synthetic/rule".into(),
            message: "example%\r\n::error::another".into(),
            fix: None,
            provenance: Some("Rule documentation".into()),
        }
    }

    fn run_format(format: &str) -> (Exit, String) {
        let directory = tempfile::tempdir().unwrap();
        let mut registry = Registry::new(GROUPS);
        registry.add(Fixture);
        let args = [
            "tinker",
            "fixture",
            "--format",
            format,
            "--root",
            directory.path().to_str().unwrap(),
        ];
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let exit = cli::run(&registry, args, &mut stdout, &mut stderr);
        assert!(stderr.is_empty(), "{}", String::from_utf8_lossy(&stderr));
        (exit, String::from_utf8(stdout).unwrap())
    }

    #[test]
    fn cli_sarif_emits_a_complete_run() {
        let (exit, text) = run_format("sarif");
        assert_eq!(exit, Exit::Findings);
        let log: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(log["version"], "2.1.0");
        assert_eq!(log["$schema"], SCHEMA);
        let run = &log["runs"][0];
        let tool = &run["tool"]["driver"];
        assert_eq!(tool["name"], "tinker");
        assert_eq!(tool["rules"].as_array().unwrap().len(), 1);
        assert_eq!(tool["rules"][0]["help"]["text"], "Rule documentation");
        let results = run["results"].as_array().unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["ruleIndex"], 0);
        assert_eq!(results[0]["level"], "error");
        assert_eq!(results[1]["level"], "warning");
        let physical = &results[0]["locations"][0]["physicalLocation"];
        assert_eq!(
            physical["artifactLocation"]["uri"],
            "src/a%2525%20%3A%3A%2C%0D%0A%CE%B2.rs"
        );
        assert_eq!(
            physical["region"],
            json!({
                "startLine": 2, "startColumn": 2, "endLine": 2, "endColumn": 7
            })
        );
        let fingerprint = results[0]["partialFingerprints"]["tinker/v1"]
            .as_str()
            .unwrap();
        assert_eq!(fingerprint.len(), 64);
        assert_ne!(
            results[0]["partialFingerprints"],
            results[1]["partialFingerprints"]
        );
    }

    #[test]
    fn cli_github_escapes_properties_and_data_separately() {
        let (exit, text) = run_format("github");
        assert_eq!(exit, Exit::Findings);
        assert_eq!(
            text,
            concat!(
                "::error file=src/a%2525 %3A%3A%2C%0D%0Aβ.rs,line=2,col=2,title=synthetic/rule::example%25%0D%0A::error::another\n",
                "::warning file=w.rs,line=2,col=2,title=synthetic/rule::example%25%0D%0A::error::another\n"
            )
        );
    }

    #[test]
    fn github_caps_each_level_and_reports_overflow() {
        let directory = tempfile::tempdir().unwrap();
        let ctx = Ctx::new(directory.path(), Vec::new()).unwrap();
        let mut report = Report::default();
        for severity in [Severity::Error, Severity::Warning, Severity::Info] {
            for _ in 0..12 {
                report.diagnostics.push(diagnostic("fixture.rs", severity));
            }
        }
        let mut stdout = Vec::new();
        report.render_github(&ctx, &mut stdout).unwrap();
        let output = String::from_utf8(stdout).unwrap();
        for kind in ["::error ", "::warning ", "::notice "] {
            assert_eq!(
                output.lines().filter(|line| line.starts_with(kind)).count(),
                10
            );
        }
        assert!(output.contains("6 annotations omitted"));
    }

    #[test]
    fn fingerprint_follows_a_normalized_snippet_when_it_moves() {
        let directory = tempfile::tempdir().unwrap();
        let ctx = Ctx::new(directory.path(), Vec::new()).unwrap();
        let path = directory.path().join("fixture.rs");
        let mut diagnostic = diagnostic("fixture.rs", Severity::Error);
        fs::write(&path, "unrelated\n a   b\n").unwrap();
        let before = Fingerprints::new(&ctx).of(&diagnostic);
        diagnostic.location = Location::File {
            path: "fixture.rs".into(),
            span: Some(Span {
                start: Position { line: 3, column: 2 },
                end: Position { line: 3, column: 5 },
            }),
        };
        fs::write(&path, "new\nunrelated\n a b\n").unwrap();
        assert_eq!(before, Fingerprints::new(&ctx).of(&diagnostic));
        fs::write(&path, "new\nunrelated\n a c\n").unwrap();
        assert_ne!(before, Fingerprints::new(&ctx).of(&diagnostic));
    }
}

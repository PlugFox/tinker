//! Adapters for reports produced by external analyzers.

mod sarif;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Access, Ctx, Diagnostic, Error, Location, Position, Severity, Span};

#[derive(Args, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
pub(crate) struct Imports {
    /// Import a SARIF 2.1.0 report.
    #[arg(long, value_name = "FILE")]
    #[serde(default)]
    sarif: Vec<PathBuf>,
    /// Import Cargo's Clippy JSON message stream.
    #[arg(long, value_name = "FILE")]
    #[serde(default)]
    clippy_json: Vec<PathBuf>,
    /// Import the Dart analyzer's machine output.
    #[arg(long, value_name = "FILE")]
    #[serde(default)]
    dart_machine: Vec<PathBuf>,
    /// Import actionlint's JSON findings.
    #[arg(long, value_name = "FILE")]
    #[serde(default)]
    actionlint_json: Vec<PathBuf>,
}

type Parser = fn(&mut Sources<'_>, &str) -> Result<Vec<Diagnostic>, String>;

impl Imports {
    pub(crate) fn read(&self, ctx: &Ctx) -> Result<Vec<Diagnostic>, Error> {
        let formats: [(Parser, &[PathBuf]); 4] = [
            (sarif::parse, &self.sarif),
            (clippy, &self.clippy_json),
            (dart, &self.dart_machine),
            (actionlint, &self.actionlint_json),
        ];
        let mut sources = Sources {
            ctx,
            files: HashMap::new(),
        };
        let mut diagnostics = Vec::new();
        for (parse, paths) in formats {
            for path in paths {
                let resolved = ctx.resolve(path, Access::Read)?;
                let text = fs::read_to_string(&resolved)
                    .map_err(|error| Error::Usage(format!("{}: {error}", path.display())))?;
                let findings = parse(&mut sources, &text)
                    .map_err(|error| Error::Usage(format!("{}: {error}", path.display())))?;
                diagnostics.extend(findings);
            }
        }
        Ok(diagnostics)
    }
}

struct Sources<'a> {
    ctx: &'a Ctx,
    files: HashMap<String, Option<String>>,
}

impl Sources<'_> {
    fn path(&self, path: &str) -> String {
        self.ctx
            .relative(Path::new(if path.is_empty() { "." } else { path }))
    }

    fn source(&mut self, path: &str) -> Option<&str> {
        self.files
            .entry(path.into())
            .or_insert_with(|| {
                let path = Path::new(path);
                if path.is_absolute() {
                    return None;
                }
                let path = self.ctx.resolve(path, Access::Read).ok()?;
                path.is_file()
                    .then(|| fs::read_to_string(path).ok())
                    .flatten()
            })
            .as_deref()
    }

    fn utf16(&mut self, path: &str, position: Position) -> Position {
        let Some(line) = self
            .source(path)
            .and_then(|source| source.lines().nth(position.line - 1))
        else {
            return position;
        };
        let mut units = 1;
        for (index, character) in line.chars().enumerate() {
            if units >= position.column {
                return Position {
                    column: index + 1,
                    ..position
                };
            }
            units += character.len_utf16();
        }
        Position {
            column: line.chars().count() + position.column.saturating_sub(units) + 1,
            ..position
        }
    }
}

fn finding(
    path: String,
    span: Option<Span>,
    severity: Severity,
    code: String,
    message: String,
) -> Diagnostic {
    Diagnostic {
        location: Location::File { path, span },
        severity,
        code,
        message,
        fix: None,
        provenance: None,
    }
}

fn position(line: usize, column: usize) -> Position {
    Position {
        line: line.max(1),
        column: column.max(1),
    }
}

fn number(value: &Value) -> Option<usize> {
    usize::try_from(value.as_u64()?).ok()
}

fn parse_json(text: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|error| error.to_string())
}

fn string<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("missing or invalid {key}"))
}

fn clippy(sources: &mut Sources<'_>, text: &str) -> Result<Vec<Diagnostic>, String> {
    let mut findings = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let entry = parse_json(line).map_err(|error| format!("line {}: {error}", index + 1))?;
        let diagnostic = match entry["reason"].as_str() {
            Some("compiler-message") => &entry["message"],
            None if entry["$message_type"] == "diagnostic" => &entry,
            _ => continue,
        };
        let level = string(diagnostic, "level")?;
        let severity = match level {
            "error" | "error: internal compiler error" | "failure-note" => Severity::Error,
            "warning" => Severity::Warning,
            _ => Severity::Info,
        };
        let code = diagnostic["code"]["code"].as_str();
        let spans = diagnostic["spans"].as_array().map_or_default(Vec::as_slice);
        let primary = spans
            .iter()
            .find(|span| {
                !cfg!(mutant = "mutant_clippy_ignores_primary") && span["is_primary"] == true
            })
            .or_else(|| spans.first());
        // rustc emits a spanless, uncoded count after reporting the actual diagnostics.
        if primary.is_none()
            && code.is_none()
            && diagnostic["children"].as_array().is_some_and(Vec::is_empty)
            && string(diagnostic, "message")?.starts_with("aborting due to ")
        {
            continue;
        }
        let (path, span) = primary.map_or_else(
            || (".".into(), None),
            |span| {
                let path = sources.path(span["file_name"].as_str().unwrap_or("."));
                let region = number(&span["line_start"]).map(|line| {
                    let start = position(line, number(&span["column_start"]).unwrap_or(1));
                    let end = position(
                        number(&span["line_end"]).unwrap_or(start.line),
                        number(&span["column_end"]).unwrap_or(start.column),
                    );
                    Span {
                        start,
                        end: end.max(start),
                    }
                });
                (path, region)
            },
        );
        let code = match code {
            Some(code) if code.starts_with("clippy::") => format!("clippy/{}", &code[8..]),
            Some(code) => format!("rustc/{code}"),
            None => format!("rustc/{level}"),
        };
        findings.push(finding(
            path,
            span,
            severity,
            code,
            string(diagnostic, "message")?.into(),
        ));
    }
    Ok(findings)
}

fn dart(sources: &mut Sources<'_>, text: &str) -> Result<Vec<Diagnostic>, String> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            dart_line(sources, line).map_err(|error| format!("line {}: {error}", index + 1))
        })
        .collect()
}

fn dart_line(sources: &mut Sources<'_>, line: &str) -> Result<Diagnostic, String> {
    let mut fields = vec![String::new()];
    let mut chars = line.chars();
    while let Some(character) = chars.next() {
        if character == '|' {
            fields.push(String::new());
            continue;
        }
        let field = fields.last_mut().expect("at least one field");
        if character != '\\' || cfg!(mutant = "mutant_dart_delimiter_unescaped") {
            field.push(character);
            continue;
        }
        field.push(match chars.next() {
            Some('n') => '\n',
            Some('r') => '\r',
            Some(character @ ('\\' | '|')) => character,
            _ => return Err("invalid machine format escape".into()),
        });
    }
    let [severity, _, code, path, line, column, length, message] = fields
        .try_into()
        .map_err(|_: Vec<_>| "expected eight pipe-separated fields")?;
    let severity = match severity.as_str() {
        "ERROR" => Severity::Error,
        "WARNING" => Severity::Warning,
        "INFO" => Severity::Info,
        _ => return Err(format!("unknown severity {severity}")),
    };
    let integer = |value: &str| value.parse::<usize>().map_err(|error| error.to_string());
    let path = sources.path(&path);
    let line = integer(&line)?;
    let column = integer(&column)?;
    let length = integer(&length)?;
    let start = sources.utf16(&path, position(line, column));
    let end = sources.utf16(&path, position(line, column.saturating_add(length)));
    Ok(finding(
        path,
        Some(Span { start, end }),
        severity,
        format!("dart/{}", code.to_ascii_lowercase()),
        message,
    ))
}

fn actionlint(sources: &mut Sources<'_>, text: &str) -> Result<Vec<Diagnostic>, String> {
    let value = parse_json(text)?;
    if value.is_null() {
        return Ok(Vec::new());
    }
    value
        .as_array()
        .ok_or("expected an actionlint JSON array")?
        .iter()
        .map(|entry| {
            let path = sources.path(string(entry, "filepath")?);
            let line = number(&entry["line"]).ok_or("missing or invalid line")?;
            let column = number(&entry["column"]).ok_or("missing or invalid column")?;
            let end = if cfg!(mutant = "mutant_actionlint_loses_range") {
                column
            } else {
                number(&entry["end_column"]).unwrap_or(column).max(column)
            };
            Ok(finding(
                path,
                Some(Span {
                    start: position(line, column),
                    end: position(line, end),
                }),
                Severity::Error,
                format!("actionlint/{}", string(entry, "kind")?),
                string(entry, "message")?.into(),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{Exit, GROUPS, Registry, builtin, cli};

    fn run(directory: &Path, args: &[&str]) -> (Exit, Vec<u8>, String) {
        let mut registry = Registry::new(GROUPS);
        builtin::register(&mut registry);
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let head = [
            "tinker",
            "--root",
            directory.to_str().unwrap(),
            "check",
            "--format",
            "json",
        ];
        let result = cli::run(
            &registry,
            head.into_iter().chain(args.iter().copied()),
            &mut stdout,
            &mut stderr,
        );
        (result, stdout, String::from_utf8(stderr).unwrap())
    }

    #[test]
    fn aggregate_imports_all_four_formats() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let slash = if cfg!(windows) { "/" } else { "" };
        let file_base = format!(
            "file://{slash}{}/",
            root.display().to_string().replace('\\', "/")
        );
        let report = json!({
            "version": "2.1.0",
            "runs": [{
                "tool": {"driver": {"name": "Example", "rules": [{
                    "id": "first",
                    "defaultConfiguration": {"level": "error"},
                    "messageStrings": {"hit": {"text": "Found {0} and {1}"}}
                }]}},
                "columnKind": "unicodeCodePoints",
                "originalUriBaseIds": {"ROOT": {"uri": file_base}, "SUB": {"uri": "src/", "uriBaseId": "ROOT"}},
                "artifacts": [{"location": {"uri": "one%20file.rs", "uriBaseId": "SUB"}}],
                "results": [{
                    "ruleIndex": 0,
                    "message": {"id": "hit", "arguments": ["{1}", "value"]},
                    "locations": [{"physicalLocation": {
                        "artifactLocation": {"index": 0},
                        "region": {"startLine": 1, "startColumn": 3, "endColumn": 5}
                    }}]
                }, {"kind": "pass", "message": {"text": "all good"}}]
            }]
        });
        fs::write(
            root.join("report.sarif"),
            serde_json::to_vec(&report).unwrap(),
        )
        .unwrap();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/example.dart"), "😀   foo\n").unwrap();
        fs::write(
            root.join("dart.log"),
            "WARNING|STATIC_WARNING|FOO|src/example.dart|1|6|3|found \\| and \\\\ then \\nmore\n",
        )
        .unwrap();
        fs::write(root.join("actionlint.json"), br#"[{"message":"unknown property","filepath":"ci.yaml","line":2,"column":3,"end_column":7,"kind":"syntax-check"}]"#).unwrap();
        fs::write(root.join("clippy.json"), concat!(
            "{\"reason\":\"build-finished\",\"success\":true}\n",
            "{\"reason\":\"compiler-message\",\"message\":{\"message\":\"replace it\",\"level\":\"warning\",\"code\":{\"code\":\"clippy::example\"},",
            "\"spans\":[{\"file_name\":\"other.rs\",\"is_primary\":false},{\"file_name\":\"main.rs\",\"is_primary\":true,\"line_start\":3,\"column_start\":2,\"line_end\":3,\"column_end\":4}]}}\n"
        )).unwrap();

        let (exit, out, err) = run(
            root,
            &[
                "--clippy-json",
                "clippy.json",
                "--sarif",
                "report.sarif",
                "--dart-machine",
                "dart.log",
                "--actionlint-json",
                "actionlint.json",
            ],
        );
        assert_eq!(exit, Exit::Findings, "{err}");
        let report: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            report["counts"],
            json!({"errors": 2, "warnings": 2, "infos": 0})
        );
        let diagnostics = report["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics[0]["code"], "actionlint/syntax-check");
        assert_eq!(diagnostics[0]["location"]["span"]["end"]["column"], 7);
        assert_eq!(diagnostics[1]["code"], "clippy/example");
        assert_eq!(diagnostics[1]["location"]["path"], "main.rs");
        assert_eq!(diagnostics[2]["code"], "dart/foo");
        assert_eq!(diagnostics[2]["location"]["span"]["start"]["column"], 5);
        assert_eq!(diagnostics[2]["message"], "found | and \\ then \nmore");
        assert_eq!(diagnostics[3]["code"], "sarif/Example/first");
        assert_eq!(diagnostics[3]["location"]["path"], "src/one file.rs");
        assert_eq!(diagnostics[3]["message"], "Found {1} and value");
    }

    #[test]
    fn malformed_import_names_the_input_and_line() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        fs::write(root.join("bad.json"), "\nnot json\n").unwrap();
        let (exit, out, err) = run(root, &["--clippy-json", "bad.json"]);
        assert_eq!(exit, Exit::Usage);
        assert!(err.contains("bad.json: line 2:"), "{err}");
        assert_eq!(out, [] as [u8; 0]);
    }

    #[test]
    fn empty_reports_can_be_combined() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        fs::write(root.join("empty.json"), "null").unwrap();
        fs::write(root.join("empty.log"), "").unwrap();
        let (exit, out, err) = run(
            root,
            &[
                "--actionlint-json",
                "empty.json",
                "--dart-machine",
                "empty.log",
                "--dart-machine",
                "empty.log",
            ],
        );
        assert_eq!(exit, Exit::Success, "{err}");
        let report: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(report["diagnostics"], json!([]));
    }
}

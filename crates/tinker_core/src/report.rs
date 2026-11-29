//! Diagnostics, their locations, and the report shared by checking commands.

use std::borrow::Cow;
use std::io::{self, Write};

use schemars::JsonSchema;
use serde::{Serialize, Serializer};

use crate::{Fix, Render, Status};

mod formats;

#[derive(Debug, JsonSchema, Serialize)]
pub struct Diagnostic {
    pub location: Location,
    pub severity: Severity,
    pub code: String,
    pub message: String,
    pub fix: Option<Fix>,
    pub provenance: Option<String>,
}

#[derive(Debug, JsonSchema, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Location {
    File { path: String, span: Option<Span> },
    Pointer { path: String, pointer: String },
    Node { path: String, node: String },
}

impl Location {
    #[must_use]
    pub fn path(&self) -> &str {
        match self {
            Self::File { path, .. } | Self::Pointer { path, .. } | Self::Node { path, .. } => path,
        }
    }

    #[must_use]
    pub fn span(&self) -> Option<Span> {
        match self {
            Self::File { span, .. } => *span,
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, JsonSchema, Serialize)]
pub struct Span {
    pub start: Position,
    pub end: Position,
}

/// A line and column, both starting at one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, JsonSchema, Serialize)]
pub struct Position {
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Default, JsonSchema)]
#[schemars(with = "ReportWire<'_>")]
pub struct Report {
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Default, JsonSchema, Serialize)]
struct Counts {
    errors: usize,
    warnings: usize,
    infos: usize,
}

#[derive(JsonSchema, Serialize)]
#[serde(rename = "Report")]
struct ReportWire<'a> {
    diagnostics: Vec<&'a Diagnostic>,
    counts: Counts,
}

impl Diagnostic {
    pub(crate) fn sort_key(&self) -> (&str, Option<Position>, &str) {
        let (path, start) = match &self.location {
            Location::File { path, span } => (path, span.map(|span| span.start)),
            Location::Pointer { path, .. } | Location::Node { path, .. } => (path, None),
        };
        (path, start, &self.code)
    }
}

impl Report {
    pub(crate) fn sort(&mut self) {
        self.diagnostics
            .sort_by(|left, right| left.sort_key().cmp(&right.sort_key()));
    }

    fn ordered(&self) -> Vec<&Diagnostic> {
        let mut diagnostics: Vec<_> = self.diagnostics.iter().collect();
        diagnostics.sort_by(|left, right| left.sort_key().cmp(&right.sort_key()));
        diagnostics
    }

    fn counts(&self) -> Counts {
        let mut counts = Counts::default();
        for diagnostic in &self.diagnostics {
            match diagnostic.severity {
                Severity::Error => counts.errors += 1,
                Severity::Warning => counts.warnings += 1,
                Severity::Info => counts.infos += 1,
            }
        }
        counts
    }
}

impl Serialize for Report {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        ReportWire {
            diagnostics: self.ordered(),
            counts: self.counts(),
        }
        .serialize(serializer)
    }
}

impl Render for Report {
    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        // Mutant (`mutant_report_unsorted`): keep insertion order in the text.
        let diagnostics = if cfg!(mutant = "mutant_report_unsorted") {
            self.diagnostics.iter().collect()
        } else {
            self.ordered()
        };
        for diagnostic in diagnostics {
            match &diagnostic.location {
                Location::File { path, span } => {
                    write!(out, "{}", single_line(path))?;
                    if let Some(span) = span {
                        write!(out, ":{}:{}", span.start.line, span.start.column)?;
                    }
                }
                Location::Pointer {
                    path,
                    pointer: fragment,
                }
                | Location::Node {
                    path,
                    node: fragment,
                } => {
                    write!(out, "{}#{}", single_line(path), single_line(fragment))?;
                }
            }
            let severity = match diagnostic.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Info => "info",
            };
            writeln!(
                out,
                ": {severity}[{}]: {}",
                single_line(&diagnostic.code),
                single_line(&diagnostic.message),
            )?;
        }

        let Counts {
            errors,
            warnings,
            infos,
        } = self.counts();
        write!(
            out,
            "{errors} error{}, {warnings} warning{}",
            plural(errors),
            plural(warnings)
        )?;
        if infos != 0 {
            write!(out, ", {infos} info message{}", plural(infos))?;
        }
        writeln!(out)
    }

    fn status(&self) -> Status {
        // Mutant (`mutant_report_errors_not_findings`): always report success.
        if !cfg!(mutant = "mutant_report_errors_not_findings")
            && self
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.severity == Severity::Error)
        {
            Status::Findings
        } else {
            Status::Success
        }
    }

    fn report(&self) -> Option<&Report> {
        Some(self)
    }
}

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

fn single_line(text: &str) -> Cow<'_, str> {
    if text.contains(['\r', '\n']) {
        Cow::Owned(text.replace("\r\n", " ").replace(['\r', '\n'], " "))
    } else {
        Cow::Borrowed(text)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use schemars::schema_for;
    use serde_json::{json, to_value};

    use super::{Diagnostic, Location, Position, Render, Report, Severity, Span, Status};
    use crate::{Applicability, Change, Changes, Fix};

    fn file(path: &str, start: Option<(usize, usize)>) -> Location {
        Location::File {
            path: path.to_owned(),
            span: start.map(|(line, column)| Span {
                start: Position { line, column },
                end: Position {
                    line,
                    column: column + 1,
                },
            }),
        }
    }

    fn diagnostic(location: Location, severity: Severity, code: &str, message: &str) -> Diagnostic {
        Diagnostic {
            location,
            severity,
            code: code.to_owned(),
            message: message.to_owned(),
            fix: None,
            provenance: None,
        }
    }

    #[test]
    fn text_lists_diagnostics_by_path_and_position() {
        let report = Report {
            diagnostics: vec![
                diagnostic(
                    file("b.svg", None),
                    Severity::Error,
                    "svg/file",
                    "invalid file",
                ),
                diagnostic(
                    file("a.svg", Some((3, 4))),
                    Severity::Warning,
                    "svg/z",
                    "second rule",
                ),
                diagnostic(
                    file("a.svg", Some((3, 4))),
                    Severity::Info,
                    "svg/a",
                    "first rule",
                ),
                diagnostic(
                    file("a.svg", Some((3, 2))),
                    Severity::Error,
                    "svg/filter",
                    "unsupported\r\nfilter",
                ),
                diagnostic(
                    Location::Pointer {
                        path: "settings.json".into(),
                        pointer: "/icons/0".into(),
                    },
                    Severity::Info,
                    "settings/icons",
                    "icon entry",
                ),
                diagnostic(
                    Location::Node {
                        path: "model.gltf".into(),
                        node: "root/cube".into(),
                    },
                    Severity::Info,
                    "gltf/node",
                    "cube node",
                ),
            ],
        };
        let mut text = Vec::new();
        report.render(&mut text).unwrap();
        assert_eq!(
            String::from_utf8(text).unwrap(),
            concat!(
                "a.svg:3:2: error[svg/filter]: unsupported filter\n",
                "a.svg:3:4: info[svg/a]: first rule\n",
                "a.svg:3:4: warning[svg/z]: second rule\n",
                "b.svg: error[svg/file]: invalid file\n",
                "model.gltf#root/cube: info[gltf/node]: cube node\n",
                "settings.json#/icons/0: info[settings/icons]: icon entry\n",
                "2 errors, 1 warning, 3 info messages\n",
            ),
        );
    }

    #[test]
    fn an_error_is_a_finding_and_a_warning_is_not() {
        let mut report = Report {
            diagnostics: vec![diagnostic(
                file("icon.svg", None),
                Severity::Warning,
                "svg/warning",
                "warning",
            )],
        };
        assert_eq!(report.status(), Status::Success);
        report.diagnostics.push(diagnostic(
            file("icon.svg", None),
            Severity::Error,
            "svg/error",
            "error",
        ));
        assert_eq!(report.status(), Status::Findings);
    }

    #[test]
    fn json_holds_every_field() {
        let mut spanned = diagnostic(
            file("a.svg", Some((2, 3))),
            Severity::Error,
            "svg/filter",
            "unsupported filter",
        );
        spanned.fix = Some(Fix {
            applicability: Applicability::Safe,
            changes: Changes(vec![Change::Replace {
                path: PathBuf::from("a.svg"),
                bytes: b"<svg/>".to_vec(),
            }]),
        });
        spanned.provenance = Some("A synthetic renderer regression".into());
        let report = Report {
            diagnostics: vec![
                diagnostic(
                    Location::Node {
                        path: "model.gltf".into(),
                        node: "root/cube".into(),
                    },
                    Severity::Info,
                    "gltf/node",
                    "cube node",
                ),
                diagnostic(
                    file("a.svg", None),
                    Severity::Warning,
                    "svg/file",
                    "file-wide warning",
                ),
                diagnostic(
                    Location::Pointer {
                        path: "config.json".into(),
                        pointer: "/apps/0".into(),
                    },
                    Severity::Warning,
                    "config/apps",
                    "app entry",
                ),
                spanned,
            ],
        };
        assert!(report.changes().is_none());
        assert_eq!(
            to_value(report).unwrap(),
            json!({
                "diagnostics": [
                    {
                        "location": {"kind": "file", "path": "a.svg", "span": null},
                        "severity": "warning", "code": "svg/file", "message": "file-wide warning",
                        "fix": null, "provenance": null
                    },
                    {
                        "location": {"kind": "file", "path": "a.svg",
                                     "span": {"start": {"line": 2, "column": 3}, "end": {"line": 2, "column": 4}}},
                        "severity": "error", "code": "svg/filter", "message": "unsupported filter",
                        "fix": {"applicability": "safe",
                                "changes": [{"kind": "replace", "path": "a.svg", "bytes": "<svg/>"}]},
                        "provenance": "A synthetic renderer regression"
                    },
                    {
                        "location": {"kind": "pointer", "path": "config.json", "pointer": "/apps/0"},
                        "severity": "warning", "code": "config/apps", "message": "app entry",
                        "fix": null, "provenance": null
                    },
                    {
                        "location": {"kind": "node", "path": "model.gltf", "node": "root/cube"},
                        "severity": "info", "code": "gltf/node", "message": "cube node",
                        "fix": null, "provenance": null
                    }
                ],
                "counts": {"errors": 1, "warnings": 2, "infos": 1}
            }),
        );

        let schema = schema_for!(Report).to_value();
        assert_eq!(schema["title"], "Report");
        assert_eq!(schema["properties"]["diagnostics"]["type"], "array");
        assert!(schema["properties"]["counts"]["$ref"].is_string());
    }
}

//! Project acceptance and scoping of diagnostic reports.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Access, Change, ConfigSection, Ctx, Diagnostic, Error, Fingerprints, Location, Report, Severity,
};

const DEFAULT_BASELINE: &str = "tinker-baseline.json";
const VERSION: u32 = 1;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub(crate) struct Options {
    /// Accept findings recorded in this baseline.
    #[arg(long, value_name = "FILE")]
    pub(crate) baseline: Option<PathBuf>,
    /// Record the current findings in the baseline.
    #[arg(long)]
    #[serde(default)]
    pub(crate) update_baseline: bool,
    /// Restrict checking to paths changed since the merge base of this Git ref.
    #[arg(long, value_name = "REF")]
    pub(crate) changed_from: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Settings {
    /// Default baseline path for the aggregate check.
    pub(crate) baseline: Option<PathBuf>,
    /// Reasoned exceptions for specific rules and files.
    #[serde(default)]
    suppressions: Vec<Suppression>,
}

impl ConfigSection for Settings {
    const PATH: &'static [&'static str] = &["check"];
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Suppression {
    rule: String,
    path: String,
    reason: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Baseline {
    version: u32,
    entries: Vec<Entry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: String,
    rule: String,
    fingerprint: String,
}

/// The exact candidate paths, or workspace scopes when no base ref was provided.
pub(crate) struct Selection<'a> {
    pub(crate) paths: &'a [PathBuf],
    pub(crate) exact: bool,
}

impl Selection<'_> {
    pub(crate) fn includes(&self, path: &Path) -> bool {
        if self.exact {
            self.paths.iter().any(|selected| selected == path)
        } else {
            self.paths.is_empty()
                || self
                    .paths
                    .iter()
                    .any(|selected| selected == Path::new(".") || path.starts_with(selected))
        }
    }
}

pub(crate) struct Filter<'a> {
    ctx: &'a Ctx,
    selected: Selection<'a>,
    baseline: Option<BaselineFile>,
    suppressions: &'a [Suppression],
}

struct BaselineFile {
    path: PathBuf,
    baseline: Baseline,
    contents: Option<Arc<[u8]>>,
}

enum Decision {
    Show,
    New,
    Hide,
}

#[derive(Default)]
struct Evaluation {
    decisions: Vec<Decision>,
    matched: Vec<bool>,
    seen: BTreeMap<Entry, usize>,
    recorded: BTreeMap<Entry, usize>,
    partial: bool,
}

impl<'a> Filter<'a> {
    pub(crate) fn new(
        ctx: &'a Ctx,
        selection: Selection<'a>,
        options: &Options,
    ) -> Result<Self, Error> {
        let settings = ctx.config::<Settings>();
        let suppressions = settings.map_or(&[][..], |settings| &settings.suppressions);
        for item in suppressions {
            if item.reason.trim().is_empty() {
                return Err(Error::Usage(format!(
                    "check.suppressions: {} for {} requires a reason",
                    item.rule, item.path
                )));
            }
            let path = Path::new(&item.path);
            if item.rule.trim().is_empty()
                || item.path.is_empty()
                || path.components().any(|part| {
                    !matches!(
                        part,
                        std::path::Component::Normal(_) | std::path::Component::CurDir
                    )
                })
            {
                return Err(Error::Usage(format!(
                    "check.suppressions: expected a rule and a workspace-relative path, got {:?} and {:?}",
                    item.rule, item.path
                )));
            }
        }
        let baseline = options
            .baseline
            .as_deref()
            .or_else(|| settings.and_then(|settings| settings.baseline.as_deref()))
            .or_else(|| options.update_baseline.then(|| Path::new(DEFAULT_BASELINE)))
            .map(|path| load(ctx, path, options.update_baseline))
            .transpose()?;
        Ok(Self {
            ctx,
            selected: selection,
            baseline,
            suppressions,
        })
    }

    pub(crate) fn fix_selection(
        &self,
        workspace: &Ctx,
        imported: &[Diagnostic],
        report: &Report,
    ) -> Vec<bool> {
        let evaluation = self.evaluate(workspace, imported.iter().chain(&report.diagnostics));
        evaluation
            .decisions
            .into_iter()
            .skip(imported.len())
            .map(|decision| !evaluation.partial && matches!(decision, Decision::New))
            .collect()
    }

    pub(crate) fn propose_at<'d>(
        &self,
        workspace: &Ctx,
        diagnostics: impl IntoIterator<Item = &'d Diagnostic>,
    ) -> Result<Option<Change>, Error> {
        let evaluation = self.evaluate(workspace, diagnostics);
        if evaluation.partial {
            return Ok(None);
        }
        self.updated_change(evaluation.seen)
    }

    pub(crate) fn apply_at(
        &self,
        workspace: &Ctx,
        report: &mut Report,
        update: bool,
    ) -> Result<Option<Change>, Error> {
        let Evaluation {
            decisions,
            matched,
            seen,
            recorded,
            partial,
        } = self.evaluate(workspace, &report.diagnostics);
        let mut decisions = decisions.into_iter();
        report.diagnostics.retain(|_| {
            let decision = decisions.next().expect("each diagnostic was evaluated");
            match decision {
                Decision::Show => true,
                Decision::New => !update || partial,
                Decision::Hide => false,
            }
        });
        if partial {
            return Ok(None);
        }
        for (entry, old) in recorded {
            if !cfg!(mutant = "mutant_check_hides_stale_baseline")
                && self.selected.includes(Path::new(&entry.path))
                && seen.get(&entry).copied().unwrap_or_default() < old
            {
                report.diagnostics.push(warning(
                    entry.path,
                    "check/stale-baseline",
                    format!(
                        "A baseline entry for {} no longer matches ({})",
                        entry.rule, entry.fingerprint
                    ),
                ));
            }
        }
        for (found, suppression) in matched.into_iter().zip(self.suppressions) {
            if !found
                && self.selected.includes(Path::new(&suppression.path))
                && !cfg!(mutant = "mutant_check_hides_stale_suppressions")
            {
                report.diagnostics.push(warning(
                    suppression.path.clone(),
                    "check/stale-suppression",
                    format!(
                        "Suppression for {} no longer matches: {}",
                        suppression.rule, suppression.reason
                    ),
                ));
            }
        }
        if update {
            return self.updated_change(seen);
        }
        Ok(None)
    }

    fn evaluate<'d>(
        &self,
        workspace: &Ctx,
        diagnostics: impl IntoIterator<Item = &'d Diagnostic>,
    ) -> Evaluation {
        let mut evaluation = Evaluation {
            matched: vec![false; self.suppressions.len()],
            ..Evaluation::default()
        };
        let mut fingerprints = Fingerprints::new(workspace);
        if let Some(file) = &self.baseline {
            for finding in &file.baseline.entries {
                *evaluation.recorded.entry(finding.clone()).or_default() += 1;
            }
        }
        for diagnostic in diagnostics {
            let decision = self.classify(workspace, diagnostic, &mut evaluation, &mut fingerprints);
            evaluation.decisions.push(decision);
        }
        evaluation
    }

    fn classify(
        &self,
        workspace: &Ctx,
        diagnostic: &Diagnostic,
        evaluation: &mut Evaluation,
        fingerprints: &mut Fingerprints<'_>,
    ) -> Decision {
        if diagnostic.code == "check/checker-failed" {
            evaluation.partial = true;
            return Decision::Show;
        }
        let path = workspace.relative(Path::new(diagnostic.location.path()));
        let path = Path::new(&path);
        if path != Path::new(".") && !self.selected.includes(path) {
            return if self.selected.exact {
                Decision::Hide
            } else {
                Decision::Show
            };
        }
        let mut suppressed = false;
        for (hit, suppression) in evaluation.matched.iter_mut().zip(self.suppressions) {
            if suppression.rule == diagnostic.code
                && Path::new(&suppression.path) == path
                && !cfg!(mutant = "mutant_check_ignores_suppressions")
            {
                *hit = true;
                suppressed = true;
            }
        }
        let mut accepted = false;
        if self.baseline.is_some() {
            let entry = Entry {
                path: path.to_string_lossy().into_owned(),
                rule: diagnostic.code.clone(),
                fingerprint: fingerprints.of(diagnostic),
            };
            let allowed = evaluation.recorded.get(&entry).copied().unwrap_or_default();
            let count = evaluation.seen.entry(entry).or_default();
            *count += 1;
            accepted = *count <= allowed && !cfg!(mutant = "mutant_check_ignores_baseline");
        }
        if suppressed || accepted {
            Decision::Hide
        } else {
            Decision::New
        }
    }

    fn updated_change(&self, seen: BTreeMap<Entry, usize>) -> Result<Option<Change>, Error> {
        let Some(file) = &self.baseline else {
            return Ok(None);
        };
        let entries = file
            .baseline
            .entries
            .iter()
            .filter(|entry| !self.selected.includes(Path::new(&entry.path)) && entry.path != ".")
            .cloned()
            .chain(
                seen.into_iter()
                    .flat_map(|(entry, count)| std::iter::repeat_n(entry, count)),
            )
            .collect::<Vec<_>>();
        let mut update = Baseline {
            version: VERSION,
            entries,
        };
        update.entries.sort_unstable();
        let mut bytes = serde_json::to_vec_pretty(&update)
            .map_err(|error| Error::Failed(format!("could not serialize baseline: {error}")))?;
        bytes.push(b'\n');
        if cfg!(mutant = "mutant_check_does_not_propose_baseline") {
            return Ok(None);
        }
        let path = PathBuf::from(self.ctx.relative(&file.path));
        Ok(Some(match &file.contents {
            Some(expected) => Change::ReplaceIfUnchanged {
                path,
                bytes,
                expected: Arc::clone(expected),
            },
            None => Change::Create { path, bytes },
        }))
    }
}

fn load(ctx: &Ctx, path: &Path, update: bool) -> Result<BaselineFile, Error> {
    let access = if update { Access::Write } else { Access::Read };
    let resolved = ctx.resolve(path, access)?;
    let (baseline, contents) = match fs::read(&resolved) {
        Ok(bytes) => {
            let parsed: Baseline = serde_json::from_slice(&bytes)
                .map_err(|error| Error::Usage(format!("{}: {error}", path.display())))?;
            if parsed.version != VERSION {
                return Err(Error::Usage(format!(
                    "{}: unsupported baseline version {}",
                    path.display(),
                    parsed.version
                )));
            }
            (parsed, Some(Arc::from(bytes)))
        }
        Err(error) if update && error.kind() == ErrorKind::NotFound => (
            Baseline {
                version: VERSION,
                entries: Vec::new(),
            },
            None,
        ),
        Err(error) => return Err(Error::Usage(format!("{}: {error}", path.display()))),
    };
    Ok(BaselineFile {
        path: resolved,
        baseline,
        contents,
    })
}

fn warning(path: String, code: &str, message: String) -> Diagnostic {
    Diagnostic {
        location: Location::File { path, span: None },
        severity: Severity::Warning,
        code: code.into(),
        message,
        fix: None,
        provenance: None,
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use serde_json::{Value, json};

    use super::*;
    use crate::{Exit, GROUPS, Registry, builtin, cli};

    fn run(root: &Path, args: &[&str]) -> (Exit, Value, String) {
        let mut registry = Registry::new(GROUPS);
        builtin::register(&mut registry);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let prefix = [
            "tinker",
            "--root",
            root.to_str().unwrap(),
            "check",
            "--format",
            "json",
        ];
        let exit = cli::run(
            &registry,
            prefix.into_iter().chain(args.iter().copied()),
            &mut out,
            &mut err,
        );
        let value = serde_json::from_slice(&out).unwrap_or(Value::Null);
        (exit, value, String::from_utf8(err).unwrap())
    }

    fn actionlint(root: &Path, entries: &[(&str, usize)]) {
        let findings: Vec<_> = entries
            .iter()
            .map(|&(path, line)| {
                json!({
                    "filepath": path, "line": line, "column": 1, "end_column": 8,
                    "kind": "fixture", "message": "synthetic finding"
                })
            })
            .collect();
        fs::write(
            root.join("report.json"),
            serde_json::to_vec(&findings).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn recorded_finding_survives_line_moves_and_reports_when_stale() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let source = root.join("fixture.yaml");
        fs::write(&source, "finding\n").unwrap();
        actionlint(root, &[("fixture.yaml", 1)]);
        let args = [
            "--actionlint-json",
            "report.json",
            "--baseline",
            "known.json",
        ];
        let update = [args.as_slice(), &["--update-baseline"]].concat();
        let dry = [update.as_slice(), &["--dry-run"]].concat();
        let (exit, _, diff) = run(root, &dry);
        assert_eq!(exit, Exit::Success, "{diff}");
        assert!(diff.contains("+  \"version\": 1"), "{diff}");
        assert!(!root.join("known.json").exists());
        let (exit, _, status) = run(root, &update);
        assert_eq!(exit, Exit::Success, "{status}");
        let baseline: Baseline =
            serde_json::from_slice(&fs::read(root.join("known.json")).unwrap()).unwrap();
        assert_eq!(baseline.entries.len(), 1);
        assert_eq!(baseline.entries[0].rule, "actionlint/fixture");

        fs::write(&source, "header\nfinding\n").unwrap();
        actionlint(root, &[("fixture.yaml", 2)]);
        let (exit, report, err) = run(root, &args);
        assert_eq!(exit, Exit::Success, "{err}");
        assert_eq!(report["diagnostics"], json!([]));

        fs::write(&source, "header\nchanged\n").unwrap();
        let (exit, report, err) = run(root, &args);
        assert_eq!(exit, Exit::Findings, "{err}");
        assert_eq!(
            report["counts"],
            json!({"errors": 1, "warnings": 1, "infos": 0})
        );
        assert_eq!(report["diagnostics"][0]["code"], "check/stale-baseline");
        assert_eq!(report["diagnostics"][1]["code"], "actionlint/fixture");
    }

    #[test]
    fn suppression_requires_a_reason_and_reports_staleness() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let config = root.join("tinker.toml");
        let args = ["--actionlint-json", "report.json"];
        let section = "[[check.suppressions]]\nrule = 'actionlint/fixture'\npath = 'one.yaml'\n";
        fs::write(&config, format!("{section}reason = 'legacy syntax'\n")).unwrap();
        actionlint(root, &[("one.yaml", 1)]);
        let (exit, report, err) = run(root, &args);
        assert_eq!(exit, Exit::Success, "{err}");
        assert_eq!(report["diagnostics"], json!([]));

        actionlint(root, &[]);
        let (exit, report, err) = run(root, &args);
        assert_eq!(exit, Exit::Success, "{err}");
        assert_eq!(report["diagnostics"][0]["code"], "check/stale-suppression");
        assert!(
            report["diagnostics"][0]["message"]
                .as_str()
                .unwrap()
                .contains("legacy syntax")
        );

        fs::write(&config, format!("{section}reason = ' '\n")).unwrap();
        let (exit, _, err) = run(root, &args);
        assert_eq!(exit, Exit::Usage);
        assert!(err.contains("requires a reason"), "{err}");
    }

    fn git(root: &Path, args: &[&str]) {
        let output = Command::new("git")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgSign=false",
            ])
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn changed_files_intersect_scope_and_include_worktree_changes() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        git(root, &["init", "--quiet"]);
        fs::create_dir(root.join("selected")).unwrap();
        let file = "selected/with space.yaml";
        for name in [file, "outside.yaml", "selected/unchanged.yaml"] {
            fs::write(root.join(name), "before\n").unwrap();
        }
        git(root, &["add", "--all"]);
        git(root, &["commit", "--quiet", "-m", "baseline"]);
        git(root, &["branch", "fixture-base"]);
        for name in [file, "outside.yaml"] {
            fs::write(root.join(name), "changed\n").unwrap();
        }
        actionlint(
            root,
            &[
                (file, 1),
                ("outside.yaml", 1),
                ("selected/unchanged.yaml", 1),
            ],
        );
        let (exit, report, err) = run(
            root,
            &[
                "--actionlint-json",
                "report.json",
                "--changed-from",
                "fixture-base",
                "selected",
            ],
        );
        assert_eq!(exit, Exit::Findings, "{err}");
        assert_eq!(report["counts"]["errors"], 1);
        assert_eq!(report["diagnostics"][0]["location"]["path"], file);

        let (exit, report, err) = run(
            root,
            &[
                "--actionlint-json",
                "report.json",
                "--changed-from",
                "fixture-base",
                "selected/unchanged.yaml",
            ],
        );
        assert_eq!(exit, Exit::Success, "{err}");
        assert_eq!(report["diagnostics"], json!([]));
    }
}

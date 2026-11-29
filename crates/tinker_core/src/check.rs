//! Typed checkers and the built-in command that collects their diagnostics.

use std::fmt;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::baseline::{Filter, Options, Selection};
use crate::ctx::within_root;
use crate::fixes::{self, BinaryFix, FixOptions};
use crate::imports::Imports;
use crate::report::{Diagnostic, Location, Report, Severity};
use crate::{
    Access, Changes, Command, Ctx, DynCommand, Effect, Error, Meta, Progress, Render, Status,
    changed,
};

/// The workspace-relative paths selected for a check, or the root when empty.
#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct Scope {
    /// Select files or directories within the workspace.
    #[arg(value_name = "PATH")]
    #[serde(default)]
    pub paths: Vec<PathBuf>,
}

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub(crate) struct CheckInput {
    #[command(flatten)]
    #[serde(flatten)]
    scope: Scope,
    #[command(flatten)]
    #[serde(flatten)]
    imports: Imports,
    #[command(flatten)]
    #[serde(flatten)]
    baseline: Options,
    #[command(flatten)]
    #[serde(flatten)]
    fixes: FixOptions,
}

pub trait Check: Command<Output = Report> {
    fn input_for(scope: &Scope) -> Self::Input;
}

pub(crate) trait DynCheck: DynCommand {
    fn run_check(&self, ctx: &Ctx, scope: &Scope) -> Result<Report, Error>;
}

impl<C: Check> DynCheck for C {
    fn run_check(&self, ctx: &Ctx, scope: &Scope) -> Result<Report, Error> {
        self.run(ctx, C::input_for(scope))
    }
}

impl fmt::Debug for dyn DynCheck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Checker").field(&self.meta().path).finish()
    }
}

pub(crate) struct CheckAll;

#[derive(Debug, JsonSchema, Serialize)]
pub(crate) struct CheckOutput {
    #[serde(flatten)]
    report: Report,
    #[serde(skip_serializing_if = "Option::is_none")]
    changes: Option<Changes>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    binary_fixes: Vec<BinaryFix>,
    #[serde(skip)]
    diff: bool,
    #[serde(skip)]
    preview: bool,
}

impl Render for CheckOutput {
    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        self.report.render(out)?;
        if !self.preview {
            for binary in &self.binary_fixes {
                writeln!(
                    out,
                    "{}: {} -> {} bytes",
                    binary.path, binary.before, binary.after
                )?;
            }
        }
        Ok(())
    }

    fn status(&self) -> Status {
        self.report.status()
    }

    fn report(&self) -> Option<&Report> {
        Some(&self.report)
    }

    fn changes(&self) -> Option<&Changes> {
        self.changes.as_ref()
    }

    fn force_preview(&self) -> bool {
        // Mutant (`mutant_fix_diff_applies`): a diff authorizes writes.
        self.diff && !cfg!(mutant = "mutant_fix_diff_applies")
    }
}

impl Command for CheckAll {
    type Input = CheckInput;
    type Output = CheckOutput;

    const META: Meta = Meta {
        path: &["check"],
        summary: "Run registered checks",
        toolset: None,
        effect: Effect::Writes { destructive: false },
        idempotent: true,
        programs: &["git"],
        version: 1,
        examples: &["check"],
    };

    fn run(&self, ctx: &Ctx, input: CheckInput) -> Result<CheckOutput, Error> {
        let (scope, changed) =
            select_scope(ctx, input.scope, input.baseline.changed_from.as_deref())?;
        let selection = changed.as_deref().map_or(
            Selection {
                paths: &scope.paths,
                exact: false,
            },
            |paths| Selection { paths, exact: true },
        );
        let imported: Vec<_> = input
            .imports
            .read(ctx)?
            .into_iter()
            .filter(|diagnostic| {
                let path = Path::new(diagnostic.location.path());
                path == Path::new(".") || selection.includes(path)
            })
            .collect();
        let filter = Filter::new(ctx, selection, &input.baseline)?;
        let preview = input.fixes.diff || ctx.previews_changes();
        let snapshot = input
            .fixes
            .active()
            .then(|| ctx.clone().with_read_snapshot());
        let workspace = snapshot.as_ref().unwrap_or(ctx);
        let mut native = Report::default();
        let run_checkers = changed.is_none() || !scope.paths.is_empty();
        if run_checkers {
            collect(workspace, &scope, &mut native, true)?;
        }
        let mut plan = if input.fixes.active() {
            fixes::plan(
                workspace,
                &native,
                &input.fixes,
                |context, report| filter.fix_selection(context, &imported, report),
                |context| {
                    let mut rechecked = Report::default();
                    collect(context, &scope, &mut rechecked, false)?;
                    if let Some(failure) = rechecked
                        .diagnostics
                        .iter()
                        .find(|item| item.code == "check/checker-failed")
                    {
                        return Err(Error::Failed(failure.message.clone()));
                    }
                    Ok(rechecked)
                },
            )?
        } else {
            fixes::Plan {
                report: None,
                changes: Changes::default(),
                binaries: Vec::new(),
            }
        };
        let mut final_workspace = None;
        let mut baseline_change = None;
        let mut update = input.baseline.update_baseline;
        if let Some((rechecked, overlay)) = plan.report {
            let result_workspace = workspace.clone().with_overlay(overlay);
            if preview {
                if update {
                    baseline_change = filter.propose_at(
                        &result_workspace,
                        imported.iter().chain(&rechecked.diagnostics),
                    )?;
                    update = false;
                }
            } else {
                native = rechecked;
                final_workspace = Some(result_workspace);
            }
        }
        native.diagnostics.splice(..0, imported);
        let baseline = filter.apply_at(
            final_workspace.as_ref().unwrap_or(workspace),
            &mut native,
            update,
        )?;
        plan.changes.0.extend(baseline_change.or(baseline));
        native.sort();
        Ok(CheckOutput {
            report: native,
            changes: (!plan.changes.0.is_empty()).then_some(plan.changes),
            binary_fixes: plan.binaries,
            diff: input.fixes.diff,
            preview,
        })
    }
}

fn select_scope(
    ctx: &Ctx,
    input: Scope,
    reference: Option<&str>,
) -> Result<(Scope, Option<Vec<PathBuf>>), Error> {
    let mut scope = Scope {
        paths: input
            .paths
            .into_iter()
            .map(|path| workspace_path(ctx, path))
            .collect::<Result<_, _>>()?,
    };
    let Some(reference) = reference else {
        return Ok((scope, None));
    };
    let mut paths = changed::paths(ctx, reference)?;
    let explicit = Selection {
        paths: &scope.paths,
        exact: false,
    };
    if !cfg!(mutant = "mutant_check_ignores_changed_selection") {
        paths.retain(|path| explicit.includes(path));
    }
    scope.paths = paths
        .iter()
        .filter(|path| ctx.root().join(path).is_file())
        .cloned()
        .collect();
    Ok((scope, Some(paths)))
}

fn collect(ctx: &Ctx, scope: &Scope, report: &mut Report, progress: bool) -> Result<(), Error> {
    let checkers = ctx.checkers();
    // Mutant (`mutant_check_skips_the_last_checker`): leave the last checker out.
    let skip_last = cfg!(mutant = "mutant_check_skips_the_last_checker");
    let count = checkers.len().saturating_sub(usize::from(skip_last));
    for (index, checker) in checkers.iter().take(count).enumerate() {
        ctx.execution().check()?;
        let name = checker.meta().path.join(" ");
        match checker.run_check(ctx, scope) {
            Ok(checked) => report.diagnostics.extend(checked.diagnostics),
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(error) => {
                // Mutant (`mutant_check_stops_at_a_failure`): return the first error.
                if cfg!(mutant = "mutant_check_stops_at_a_failure") {
                    return Err(error);
                }
                report.diagnostics.push(Diagnostic {
                    location: Location::File {
                        path: ".".into(),
                        span: None,
                    },
                    severity: Severity::Error,
                    code: "check/checker-failed".into(),
                    message: format!("checker `{name}` failed: {error}"),
                    fix: None,
                    provenance: None,
                });
            }
        }
        if progress {
            ctx.execution().report(Progress {
                completed: (index + 1) as u64,
                total: Some(count as u64),
                message: &name,
            });
        }
    }
    ctx.execution().check()?;
    Ok(())
}

fn workspace_path(ctx: &Ctx, path: PathBuf) -> Result<PathBuf, Error> {
    if !path.has_root() && !matches!(path.components().next(), Some(Component::Prefix(_))) {
        return Ok(path);
    }
    if path.is_absolute() {
        let root = ctx.canonical_root()?;
        let resolved = ctx.resolve(&path, Access::Read)?;
        if within_root(&resolved, &root) {
            let relative: PathBuf = resolved
                .components()
                .skip(root.components().count())
                .collect();
            return Ok(if relative.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                relative
            });
        }
    }
    Err(Error::Usage(format!(
        "{}: expected a path within the workspace",
        path.display()
    )))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    use serde_json::{Value, json};

    use super::{Check, Scope};
    use crate::report::{Diagnostic, Location, Report, Severity};
    use crate::{
        Cancellation, Command, Ctx, Effect, Error, Execution, Exit, GROUPS, Meta, Registry, Status,
        builtin, cli,
    };

    type Calls = Arc<Mutex<Vec<(usize, Vec<PathBuf>, bool)>>>;

    const PATHS: &[&[&str]] = &[
        &["fixture-a"],
        &["fixture-b"],
        &["fixture-c"],
        &["fixture-other"],
    ];

    struct Fixture<const N: usize> {
        calls: Calls,
        fail: bool,
    }

    #[derive(clap::Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
    struct Input {
        #[serde(default)]
        paths: Vec<PathBuf>,
        #[arg(long)]
        #[serde(default)]
        aggregate: bool,
    }

    impl<const N: usize> Command for Fixture<N> {
        type Input = Input;
        type Output = Report;

        const META: Meta = Meta {
            path: PATHS[N],
            summary: "Check a synthetic fixture",
            toolset: None,
            effect: Effect::ReadOnly,
            idempotent: true,
            programs: &[],
            version: 1,
            examples: PATHS[N],
        };

        fn run(&self, _ctx: &Ctx, input: Input) -> Result<Report, Error> {
            self.calls
                .lock()
                .unwrap()
                .push((N, input.paths, input.aggregate));
            if self.fail {
                return Err(Error::Failed("synthetic checker error".into()));
            }
            Ok(Report {
                diagnostics: vec![Diagnostic {
                    location: Location::File {
                        path: ["zeta.svg", "alpha.svg", "middle.svg", "other.svg"][N].into(),
                        span: None,
                    },
                    severity: Severity::Warning,
                    code: "fixture/warning".into(),
                    message: format!("warning from checker {N}"),
                    fix: None,
                    provenance: None,
                }],
            })
        }
    }

    impl<const N: usize> Check for Fixture<N> {
        fn input_for(scope: &Scope) -> Input {
            Input {
                paths: scope.paths.clone(),
                aggregate: true,
            }
        }
    }

    fn fixture_registry(calls: &Calls, fail: bool) -> Registry {
        let mut registry = Registry::new(GROUPS);
        builtin::register(&mut registry);
        registry.add_check(Fixture::<2> {
            calls: Arc::clone(calls),
            fail: false,
        });
        registry.add_check(Fixture::<0> {
            calls: Arc::clone(calls),
            fail: false,
        });
        registry.add_check(Fixture::<1> {
            calls: Arc::clone(calls),
            fail,
        });
        registry.add(Fixture::<3> {
            calls: Arc::clone(calls),
            fail: false,
        });
        registry
    }

    #[test]
    fn cancelled_check_stops_before_the_next_unit() {
        let calls = Calls::default();
        let registry = fixture_registry(&calls, false);
        let workspace = tempfile::tempdir().unwrap();
        let cancel = Cancellation::default();
        let stop = cancel.clone();
        let execution = Execution::default()
            .with_cancellation(move || cancel.is_cancelled())
            .with_progress(move |_| stop.cancel());
        let ctx = registry
            .context(workspace.path())
            .unwrap()
            .with_execution(execution);
        let result = registry.get(&["check"]).unwrap().run_json(&ctx, json!({}));
        assert!(matches!(result, Err(Error::Cancelled)));
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert_eq!(Error::Cancelled.to_string(), "command cancelled");
    }

    #[test]
    fn check_reports_completed_units_in_order() {
        let calls = Calls::default();
        let registry = fixture_registry(&calls, false);
        let workspace = tempfile::tempdir().unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let output = Arc::clone(&events);
        let execution = Execution::default().with_progress(move |event| {
            output
                .lock()
                .unwrap()
                .push((event.completed, event.total, event.message.to_owned()));
        });
        let ctx = registry
            .context(workspace.path())
            .unwrap()
            .with_execution(execution);
        registry
            .get(&["check"])
            .unwrap()
            .run_json(&ctx, json!({}))
            .unwrap();
        assert_eq!(
            *events.lock().unwrap(),
            [
                (1, Some(3), "fixture-a".to_owned()),
                (2, Some(3), "fixture-b".to_owned()),
                (3, Some(3), "fixture-c".to_owned()),
            ],
        );
    }

    #[test]
    fn check_runs_every_checker_once_and_merges_their_reports() {
        let calls = Calls::default();
        let registry = fixture_registry(&calls, false);
        let workspace = tempfile::tempdir().unwrap();
        let absolute = workspace.path().join("selected directory");
        std::fs::create_dir(&absolute).unwrap();
        let scope = [
            PathBuf::from("one.svg"),
            PathBuf::from("selected directory"),
        ];
        let expected_calls = [0, 1, 2].map(|index| (index, scope.to_vec(), true));
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let args = [
            OsString::from("tinker"),
            OsString::from("check"),
            OsString::from("--root"),
            workspace.path().into(),
            OsString::from("--format"),
            OsString::from("json"),
            OsString::from("one.svg"),
            absolute.clone().into(),
        ];
        assert_eq!(
            cli::run(&registry, args, &mut stdout, &mut stderr),
            Exit::Success
        );
        assert_eq!(stderr, b"");
        let from_cli: Value = serde_json::from_slice(&stdout).unwrap();
        assert_eq!(*calls.lock().unwrap(), expected_calls);
        assert_eq!(
            from_cli["counts"],
            json!({"errors": 0, "warnings": 3, "infos": 0})
        );
        let diagnostics = from_cli["diagnostics"].as_array().unwrap();
        let paths: Vec<_> = diagnostics
            .iter()
            .map(|item| item["location"]["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths, ["alpha.svg", "middle.svg", "zeta.svg"]);

        calls.lock().unwrap().clear();
        let ctx = registry.context(workspace.path()).unwrap();
        let check = registry.get(&["check"]).unwrap();
        let from_json = check
            .run_json(&ctx, json!({"paths": ["one.svg", absolute]}))
            .unwrap();
        assert_eq!(from_json.status(), Status::Success);
        assert_eq!(from_json.json().unwrap(), from_cli);
        assert_eq!(*calls.lock().unwrap(), expected_calls);

        let named = registry.get(&["fixture-a"]).unwrap();
        let direct = named.run_json(&ctx, json!({})).unwrap().json().unwrap();
        assert_eq!(
            direct["counts"],
            json!({"errors": 0, "warnings": 1, "infos": 0})
        );
        assert_eq!(calls.lock().unwrap().last(), Some(&(0, Vec::new(), false)));
    }

    #[test]
    fn a_failing_checker_is_reported_and_the_others_still_run() {
        let calls = Calls::default();
        let registry = fixture_registry(&calls, true);
        let workspace = tempfile::tempdir().unwrap();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let args = [
            OsString::from("tinker"),
            OsString::from("check"),
            OsString::from("--root"),
            workspace.path().into(),
        ];
        assert_eq!(
            cli::run(&registry, args, &mut stdout, &mut stderr),
            Exit::Findings
        );
        assert_eq!(stderr, b"");
        assert_eq!(
            *calls.lock().unwrap(),
            [0, 1, 2].map(|index| (index, vec![], true))
        );
        assert_eq!(
            String::from_utf8(stdout).unwrap(),
            concat!(
                ".: error[check/checker-failed]: checker `fixture-b` failed: synthetic checker error\n",
                "middle.svg: warning[fixture/warning]: warning from checker 2\n",
                "zeta.svg: warning[fixture/warning]: warning from checker 0\n",
                "1 error, 2 warnings\n",
            ),
        );
    }
}

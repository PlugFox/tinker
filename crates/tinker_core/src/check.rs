//! Typed checkers and the built-in command that collects their diagnostics.

use std::fmt;
use std::path::{Component, PathBuf};

use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ctx::within_root;
use crate::imports::Imports;
use crate::report::{Diagnostic, Location, Report, Severity};
use crate::{Access, Command, Ctx, DynCommand, Effect, Error, Meta};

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

impl Command for CheckAll {
    type Input = CheckInput;
    type Output = Report;

    const META: Meta = Meta {
        path: &["check"],
        summary: "Run registered checks",
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &["check"],
    };

    fn run(&self, ctx: &Ctx, input: CheckInput) -> Result<Report, Error> {
        let scope = Scope {
            paths: input
                .scope
                .paths
                .into_iter()
                .map(|path| workspace_path(ctx, path))
                .collect::<Result<_, _>>()?,
        };
        let mut report = Report {
            diagnostics: input.imports.read(ctx)?,
        };
        let checkers = ctx.checkers();
        // Mutant (`mutant_check_skips_the_last_checker`): leave the last checker out.
        let count = checkers.len().saturating_sub(usize::from(cfg!(
            mutant = "mutant_check_skips_the_last_checker"
        )));
        for checker in checkers.iter().take(count) {
            match checker.run_check(ctx, &scope) {
                Ok(checked) => report.diagnostics.extend(checked.diagnostics),
                Err(error) => {
                    // Mutant (`mutant_check_stops_at_a_failure`): return the first error.
                    if cfg!(mutant = "mutant_check_stops_at_a_failure") {
                        return Err(error);
                    }
                    let name = checker.meta().path.join(" ");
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
        }
        report.sort();
        Ok(report)
    }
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
    use crate::{Command, Ctx, Effect, Error, Exit, GROUPS, Meta, Registry, Status, builtin, cli};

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

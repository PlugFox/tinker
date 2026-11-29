//! Plan aggregate fixes in memory until the checkers reach a stable result.

use std::collections::{BTreeMap, btree_map::Entry};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::changes::{edited, edits_overlap, text};
use crate::ctx::{Overlay, display_path};
use crate::{Access, Change, Changes, Ctx, Error, Report, TextEdit};

const MAX_ROUNDS: usize = 10;

/// Whether a suggested fix preserves the checked behavior.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Applicability {
    Safe,
    #[default]
    Unsafe,
}

/// The complete changes for one diagnostic.
#[derive(Debug, JsonSchema, Serialize)]
pub struct Fix {
    pub applicability: Applicability,
    pub changes: Changes,
}

#[derive(Args, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
pub(crate) struct FixOptions {
    /// Apply safe fixes.
    #[arg(long)]
    #[serde(default)]
    fix: bool,
    /// Select fixes from this unsafe rule. Repeat to select multiple rules.
    #[arg(long, value_name = "RULE")]
    #[serde(default)]
    unsafe_fixes: Vec<String>,
    /// Preview the selected fixes. With no selection, preview safe fixes.
    #[arg(long)]
    #[serde(default)]
    pub(crate) diff: bool,
}

impl FixOptions {
    pub(crate) fn active(&self) -> bool {
        self.fix || self.diff || !self.unsafe_fixes.is_empty()
    }

    fn selects(&self, code: &str, applicability: Applicability) -> bool {
        let safe = self.fix || (self.diff && self.unsafe_fixes.is_empty());
        match applicability {
            Applicability::Safe => safe,
            Applicability::Unsafe => {
                // Mutant (`mutant_fix_unsafe_selected_by_default`): select unsafe fixes with safe ones.
                (cfg!(mutant = "mutant_fix_unsafe_selected_by_default") && safe)
                    || self.unsafe_fixes.iter().any(|rule| rule == code)
            }
        }
    }
}

#[derive(Debug, JsonSchema, Serialize)]
pub(crate) struct BinaryFix {
    pub(crate) path: String,
    pub(crate) before: usize,
    pub(crate) after: usize,
}

pub(crate) struct Plan {
    pub(crate) report: Option<(Report, Arc<Overlay>)>,
    pub(crate) changes: Changes,
    pub(crate) binaries: Vec<BinaryFix>,
}

pub(crate) fn plan(
    ctx: &Ctx,
    original: &Report,
    options: &FixOptions,
    mut selected: impl FnMut(&Ctx, &Report) -> Vec<bool>,
    mut recheck: impl FnMut(&Ctx) -> Result<Report, Error>,
) -> Result<Plan, Error> {
    let mut current = Arc::clone(ctx.overlay());
    let mut history = vec![Arc::clone(&current)];
    let mut inputs = Overlay::new();
    let mut report = None;
    for round in 0..=MAX_ROUNDS {
        ctx.execution().check()?;
        let workspace = ctx.clone().with_overlay(Arc::clone(&current));
        let findings = report.as_ref().unwrap_or(original);
        let planned = round_changes(
            &workspace,
            findings,
            options,
            selected(&workspace, findings),
        )?;
        // Mutant (`mutant_fix_single_round`): keep only the first round's edits.
        if planned.is_empty() || (round != 0 && cfg!(mutant = "mutant_fix_single_round")) {
            let (changes, binaries) = net_changes(ctx, &current, inputs)?;
            return Ok(Plan {
                report: report.map(|report| (report, current)),
                changes,
                binaries,
            });
        }
        if round == MAX_ROUNDS {
            return Err(Error::Failed(format!(
                "fixes did not converge after {MAX_ROUNDS} rounds"
            )));
        }
        let updated = Arc::make_mut(&mut current);
        for (path, before, after) in planned {
            let original = inputs.entry(path.clone()).or_insert(before);
            if **original == *after {
                updated.remove(&path);
            } else {
                updated.insert(path, after.into());
            }
        }
        // Mutant (`mutant_fix_cycle_unchecked`): keep replaying recurring contents until the cap.
        if !cfg!(mutant = "mutant_fix_cycle_unchecked") && history.contains(&current) {
            return Err(Error::Failed(format!(
                "fixes entered a cycle after {} rounds",
                round + 1
            )));
        }
        history.push(Arc::clone(&current));
        let workspace = ctx.clone().with_overlay(Arc::clone(&current));
        report = Some(recheck(&workspace)?);
    }
    unreachable!("a fix plan always stops by the round cap")
}

type RoundChange = (PathBuf, Arc<[u8]>, Vec<u8>);

enum Proposal {
    Edits(Vec<TextEdit>),
    Replacement(Vec<u8>),
}

impl Proposal {
    fn conflicts(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Edits(left), Self::Edits(right)) => left
                .iter()
                .any(|edit| right.iter().any(|other| edits_overlap(edit, other))),
            _ => true,
        }
    }

    fn finish(self, path: &Path, before: &[u8]) -> Result<Vec<u8>, Error> {
        match self {
            Self::Edits(edits) => edited(path, before, &edits).map(String::into_bytes),
            Self::Replacement(bytes) => Ok(bytes),
        }
    }
}

fn round_changes(
    ctx: &Ctx,
    report: &Report,
    options: &FixOptions,
    selection: Vec<bool>,
) -> Result<Vec<RoundChange>, Error> {
    let mut candidates = Vec::new();
    for (diagnostic, selected) in report.diagnostics.iter().zip(selection) {
        if selected
            && let Some(fix) = &diagnostic.fix
            && options.selects(&diagnostic.code, fix.applicability)
        {
            candidates.push((diagnostic.sort_key(), &fix.changes.0));
        }
    }
    candidates.sort_unstable();
    let mut files = Overlay::new();
    let mut accepted = BTreeMap::<PathBuf, Proposal>::new();
    for (_, changes) in candidates {
        let mut proposed = BTreeMap::new();
        for change in changes {
            let path = change.path();
            if path.is_absolute() || matches!(change, Change::Create { .. }) {
                return Err(Error::Usage(format!(
                    "{}: a fix must edit or replace an existing workspace file",
                    path.display()
                )));
            }
            let target = ctx.resolve(path, Access::Write)?;
            let current = file_contents(ctx, &mut files, &target)?;
            if let Some(proposal) = proposal(change, current)? {
                if proposed
                    .get(&target)
                    .is_some_and(|existing: &Proposal| existing.conflicts(&proposal))
                {
                    return Err(Error::Usage(format!(
                        "{}: the edits within one fix overlap",
                        path.display()
                    )));
                }
                merge(&mut proposed, target, proposal)?;
            }
        }
        // Mutant (`mutant_fix_conflicts_not_deferred`): include overlapping fixes in the same round.
        if !cfg!(mutant = "mutant_fix_conflicts_not_deferred")
            && proposed.iter().any(|(path, proposal)| {
                accepted
                    .get(path)
                    .is_some_and(|existing| existing.conflicts(proposal))
            })
        {
            continue;
        }
        for (path, proposal) in proposed {
            merge(&mut accepted, path, proposal)?;
        }
    }
    let mut changed = Vec::new();
    for (path, proposal) in accepted {
        let before = files
            .remove(&path)
            .expect("each proposal has original contents");
        let after = proposal.finish(&path, &before)?;
        if *before != *after {
            changed.push((path, before, after));
        }
    }
    Ok(changed)
}

fn file_contents<'a>(ctx: &Ctx, files: &'a mut Overlay, path: &Path) -> Result<&'a [u8], Error> {
    Ok(match files.entry(path.to_owned()) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(entry) => {
            if !path.is_file() {
                return Err(Error::Usage(format!(
                    "{}: a fix requires an existing regular file",
                    path.display()
                )));
            }
            entry.insert(ctx.read_shared(path)?)
        }
    })
}

fn proposal(change: &Change, current: &[u8]) -> Result<Option<Proposal>, Error> {
    let path = change.path();
    let proposal = match change {
        Change::Edit { edits, .. } => {
            let source = std::str::from_utf8(current).map_err(|error| {
                Error::Usage(format!(
                    "{}: text edits require UTF-8: {error}",
                    path.display()
                ))
            })?;
            let mut active = Vec::new();
            for edit in edits {
                let old = source.get(edit.start..edit.end).ok_or_else(|| {
                    Error::Usage(format!(
                        "{}: invalid text edit range {}..{}",
                        path.display(),
                        edit.start,
                        edit.end
                    ))
                })?;
                if old != edit.text {
                    active.push(edit.clone());
                }
            }
            active.sort_unstable();
            if active
                .windows(2)
                .any(|pair| edits_overlap(&pair[0], &pair[1]))
            {
                return Err(Error::Usage(format!(
                    "{}: the edits within one fix overlap",
                    path.display()
                )));
            }
            if active.is_empty() || (active.len() > 1 && edited(path, current, &active)? == source)
            {
                return Ok(None);
            }
            Proposal::Edits(active)
        }
        Change::ReplaceIfUnchanged { expected, .. } if expected.as_ref() != current => {
            return Err(Error::Usage(format!(
                "{}: file changed since planning the fix",
                path.display()
            )));
        }
        Change::Replace { bytes, .. } | Change::ReplaceIfUnchanged { bytes, .. } => {
            if bytes == current {
                return Ok(None);
            }
            Proposal::Replacement(bytes.clone())
        }
        Change::Create { .. } => unreachable!("fixes target existing files"),
    };
    Ok(Some(proposal))
}

fn merge(
    plans: &mut BTreeMap<PathBuf, Proposal>,
    path: PathBuf,
    proposal: Proposal,
) -> Result<(), Error> {
    match plans.entry(path) {
        Entry::Vacant(entry) => {
            entry.insert(proposal);
        }
        Entry::Occupied(mut entry) => {
            if let (Proposal::Edits(existing), Proposal::Edits(proposed)) =
                (entry.get_mut(), proposal)
            {
                existing.extend(proposed);
            } else {
                return Err(Error::Usage(format!(
                    "{}: overlapping file replacements",
                    entry.key().display()
                )));
            }
        }
    }
    Ok(())
}

fn net_changes(
    ctx: &Ctx,
    current: &Overlay,
    mut inputs: Overlay,
) -> Result<(Changes, Vec<BinaryFix>), Error> {
    let mut changes = Changes::default();
    let mut binaries = Vec::new();
    if inputs.is_empty() {
        return Ok((changes, binaries));
    }
    let root = ctx.canonical_root()?;
    for (target, bytes) in current {
        let Some(expected) = inputs.remove(target) else {
            continue;
        };
        let path: PathBuf = target
            .components()
            .skip(root.components().count())
            .collect();
        // Mutant (`mutant_fix_binary_sizes_lost`): omit the binary size report.
        if !cfg!(mutant = "mutant_fix_binary_sizes_lost")
            && (text(&expected).is_none() || text(bytes).is_none())
        {
            binaries.push(BinaryFix {
                path: display_path(&path),
                before: expected.len(),
                after: bytes.len(),
            });
        }
        changes.0.push(Change::ReplaceIfUnchanged {
            path,
            expected,
            bytes: bytes.to_vec(),
        });
    }
    Ok((changes, binaries))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Mutex;

    use serde_json::json;
    use tempfile::TempDir;

    use crate::{
        Check, Command, Diagnostic, Effect, Exit, GROUPS, Location, Meta, Registry, Scope,
        Severity, builtin, changes, cli,
    };

    use super::*;

    #[derive(Default)]
    struct Repair {
        reads: Arc<Mutex<Vec<String>>>,
    }

    impl Command for Repair {
        type Input = Scope;
        type Output = Report;

        const META: Meta = Meta {
            path: &["repair-fixture"],
            summary: "Check files with synthetic fixes",
            toolset: None,
            effect: Effect::ReadOnly,
            idempotent: true,
            programs: &[],
            version: 1,
            examples: &["repair-fixture"],
        };

        fn run(&self, ctx: &Ctx, _input: Scope) -> Result<Report, Error> {
            let mut diagnostics = Vec::new();
            if ctx.root().join("file.txt").is_file() {
                let bytes = ctx.read(Path::new("file.txt"))?;
                let text = String::from_utf8(bytes).unwrap();
                let mut reads = self.reads.lock().unwrap();
                reads.push(text.clone());
                if reads.len() == 1 && ctx.root().join("simulate-concurrent-write").is_file() {
                    fs::write(ctx.root().join("file.txt"), "newer contents").unwrap();
                }
                drop(reads);
                for (code, from, to) in [
                    ("fixture/first", "whole stale", "prefix stale"),
                    ("fixture/second", "stale", "ready"),
                    ("fixture/third", "end", "tail"),
                ] {
                    if let Some(start) = text.find(from) {
                        diagnostics.push(finding(
                            "file.txt",
                            code,
                            Applicability::Safe,
                            Change::Edit {
                                path: "file.txt".into(),
                                edits: vec![TextEdit {
                                    start,
                                    end: start + from.len(),
                                    text: to.into(),
                                }],
                            },
                        ));
                    }
                }
                // Report in reverse order to test that the winning overlap is deterministic.
                diagnostics.reverse();
            }
            for (path, code, applicability, replacement) in [
                (
                    "risky.txt",
                    "fixture/unsafe",
                    Applicability::Unsafe,
                    &b"changed"[..],
                ),
                (
                    "other.txt",
                    "fixture/other",
                    Applicability::Unsafe,
                    &b"changed"[..],
                ),
                ("asset.bin", "fixture/binary", Applicability::Safe, &[0, 8]),
            ] {
                if ctx.root().join(path).is_file() && ctx.read(Path::new(path))? != replacement {
                    diagnostics.push(finding(
                        path,
                        code,
                        applicability,
                        Change::Replace {
                            path: path.into(),
                            bytes: replacement.to_vec(),
                        },
                    ));
                }
            }
            for name in ["cycle.txt", "growing.txt"] {
                if ctx.root().join(name).is_file() {
                    let contents = ctx.read(Path::new(name))?;
                    let replacement = if name == "cycle.txt" {
                        if contents == b"a" {
                            b"b".to_vec()
                        } else {
                            b"a".to_vec()
                        }
                    } else {
                        let mut contents = contents;
                        contents.push(b'x');
                        contents
                    };
                    diagnostics.push(finding(
                        name,
                        "fixture/repeated",
                        Applicability::Safe,
                        Change::Replace {
                            path: name.into(),
                            bytes: replacement,
                        },
                    ));
                }
            }
            Ok(Report { diagnostics })
        }
    }

    impl Check for Repair {
        fn input_for(scope: &Scope) -> Scope {
            Scope {
                paths: scope.paths.clone(),
            }
        }
    }

    fn finding(path: &str, rule: &str, applicability: Applicability, change: Change) -> Diagnostic {
        Diagnostic {
            location: Location::File {
                path: path.into(),
                span: None,
            },
            severity: Severity::Error,
            code: rule.into(),
            message: "a synthetic issue".into(),
            fix: Some(Fix {
                applicability,
                changes: Changes(vec![change]),
            }),
            provenance: None,
        }
    }

    fn workspace(files: &[(&str, &[u8])]) -> (Registry, TempDir, Arc<Mutex<Vec<String>>>) {
        let workspace = tempfile::tempdir().unwrap();
        for (path, bytes) in files {
            fs::write(workspace.path().join(path), bytes).unwrap();
        }
        let mut registry = Registry::new(GROUPS);
        builtin::register(&mut registry);
        let fixture = Repair::default();
        let reads = Arc::clone(&fixture.reads);
        registry.add_check(fixture);
        (registry, workspace, reads)
    }

    fn run(registry: &Registry, workspace: &TempDir, args: &[&str]) -> (Exit, String, String) {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let args = [
            "tinker",
            "--root",
            workspace.path().to_str().unwrap(),
            "check",
        ]
        .into_iter()
        .chain(args.iter().copied());
        let exit = cli::run(registry, args, &mut stdout, &mut stderr);
        (
            exit,
            String::from_utf8(stdout).unwrap(),
            String::from_utf8(stderr).unwrap(),
        )
    }

    #[test]
    fn overlapping_fixes_wait_while_disjoint_edits_share_the_round() {
        let (registry, workspace, reads) = workspace(&[("file.txt", b"whole stale end")]);
        let file = workspace.path().join("file.txt");
        let (exit, stdout, stderr) = run(&registry, &workspace, &["--fix"]);
        assert_eq!(exit, Exit::Success, "{stdout}\n{stderr}");
        assert_eq!(
            *reads.lock().unwrap(),
            ["whole stale end", "prefix stale tail", "prefix ready tail"]
        );
        assert_eq!(fs::read(&file).unwrap(), b"prefix ready tail");
        let (exit, stdout, stderr) = run(&registry, &workspace, &["--fix"]);
        assert_eq!(exit, Exit::Success, "{stderr}");
        assert!(!stdout.contains("wrote "), "{stdout}");
        assert_eq!(fs::read(file).unwrap(), b"prefix ready tail");
    }

    #[test]
    fn safe_fixes_never_select_unsafe_rules_without_a_name() {
        let (registry, workspace, _) = workspace(&[
            ("file.txt", b"whole stale end"),
            ("risky.txt", b"original"),
            ("other.txt", b"original"),
        ]);
        let root = workspace.path();
        let (exit, stdout, stderr) = run(&registry, &workspace, &["--fix"]);
        assert_eq!(exit, Exit::Findings, "{stdout}\n{stderr}");
        assert_eq!(
            fs::read(root.join("file.txt")).unwrap(),
            b"prefix ready tail"
        );
        assert_eq!(fs::read(root.join("risky.txt")).unwrap(), b"original");
        fs::write(root.join("file.txt"), "whole stale end").unwrap();
        let (exit, stdout, stderr) = run(
            &registry,
            &workspace,
            &["--diff", "--unsafe-fixes", "fixture/unsafe"],
        );
        assert_eq!(exit, Exit::Findings, "{stdout}\n{stderr}");
        assert!(stdout.contains("+++ b/risky.txt"), "{stdout}");
        assert!(!stdout.contains("+++ b/file.txt"), "{stdout}");
        assert!(!stdout.contains("+++ b/other.txt"), "{stdout}");
        assert_eq!(fs::read(root.join("risky.txt")).unwrap(), b"original");
        let (exit, stdout, stderr) =
            run(&registry, &workspace, &["--unsafe-fixes", "fixture/unsafe"]);
        assert_eq!(exit, Exit::Findings, "{stdout}\n{stderr}");
        assert_eq!(fs::read(root.join("risky.txt")).unwrap(), b"changed");
        assert_eq!(fs::read(root.join("other.txt")).unwrap(), b"original");
        assert_eq!(fs::read(root.join("file.txt")).unwrap(), b"whole stale end");
    }

    #[test]
    fn diff_previews_the_converged_fixes_and_keeps_the_original_report() {
        let (registry, workspace, _) = workspace(&[("file.txt", b"whole stale end")]);
        let (exit, stdout, stderr) = run(&registry, &workspace, &["--diff"]);
        assert_eq!(exit, Exit::Findings, "{stdout}\n{stderr}");
        assert!(stdout.contains("+prefix ready tail"), "{stdout}");
        assert!(stdout.contains("3 errors"), "{stdout}");
        assert_eq!(
            fs::read(workspace.path().join("file.txt")).unwrap(),
            b"whole stale end"
        );
        let ctx = registry.context(workspace.path()).unwrap();
        let output = registry
            .get(&["check"])
            .unwrap()
            .run_json(&ctx, json!({"diff":true}))
            .unwrap();
        assert!(output.force_preview());
        assert_eq!(output.report().unwrap().diagnostics.len(), 3);
        assert_eq!(output.changes().unwrap().0.len(), 1);
    }

    #[test]
    fn binary_replacements_show_both_sizes_in_previews_and_on_apply() {
        let (registry, workspace, _) = workspace(&[("asset.bin", &[0, 1, 2, 3])]);
        let file = workspace.path().join("asset.bin");
        let (exit, stdout, stderr) = run(&registry, &workspace, &["--diff"]);
        assert_eq!(exit, Exit::Findings, "{stdout}\n{stderr}");
        assert!(
            stdout.contains("replace asset.bin (4 -> 2 bytes)"),
            "{stdout}"
        );
        assert_eq!(fs::read(&file).unwrap(), [0, 1, 2, 3]);

        let (exit, stdout, stderr) = run(&registry, &workspace, &["--fix"]);
        assert_eq!(exit, Exit::Success, "{stdout}\n{stderr}");
        assert!(stdout.contains("asset.bin: 4 -> 2 bytes"), "{stdout}");
        assert_eq!(fs::read(file).unwrap(), [0, 8]);
    }

    #[test]
    fn cycles_and_the_round_cap_refuse_the_whole_plan() {
        for (path, reason) in [
            ("cycle.txt", "cycle after 2 rounds"),
            ("growing.txt", "did not converge after 10 rounds"),
        ] {
            let (registry, workspace, _) = workspace(&[(path, b"a")]);
            let (exit, stdout, stderr) = run(&registry, &workspace, &["--fix"]);
            assert_eq!(exit, Exit::Failure, "{stdout}\n{stderr}");
            assert!(stderr.contains(reason), "{stderr}");
            assert_eq!(fs::read(workspace.path().join(path)).unwrap(), b"a");
        }
    }

    #[test]
    fn a_file_changed_since_planning_is_not_overwritten() {
        let (registry, workspace, _) = workspace(&[
            ("file.txt", b"whole stale end"),
            ("simulate-concurrent-write", b""),
        ]);
        let ctx = registry.context(workspace.path()).unwrap();
        let output = registry
            .get(&["check"])
            .unwrap()
            .run_json(&ctx, json!({"fix":true}))
            .unwrap();
        let file = workspace.path().join("file.txt");
        assert_eq!(fs::read(&file).unwrap(), b"newer contents");
        let error = changes::apply(output.changes().unwrap(), &ctx).unwrap_err();
        assert!(
            error.to_string().contains("changed since planning"),
            "{error}"
        );
        assert_eq!(fs::read(file).unwrap(), b"newer contents");
    }
}

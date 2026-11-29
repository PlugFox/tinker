//! Git path and line selection relative to the current branch's merge base.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{Ctx, Error, Program};

pub(crate) static GIT: Program = Program {
    id: "git",
    names: &["git", "git.exe"],
    version_args: &["--version"],
    version_pattern: r"git version ([0-9]+\.[0-9]+\.[0-9]+)",
    known_good: ">=2.30.0",
    install: "Install Git and add it to PATH, or run check without --changed-from.",
};

pub(crate) fn paths(ctx: &Ctx, reference: &str) -> Result<Vec<PathBuf>, Error> {
    let (git, base) = merge_base(ctx, reference)?;
    let diff = invoke(
        ctx,
        &git,
        &[
            "diff",
            "--relative",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--name-only",
            "-z",
            &base,
            "--",
            ".",
        ],
    )?;
    let mut selected: Vec<_> = diff
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .collect();
    selected.extend(untracked(ctx, &git)?);
    selected.sort_unstable();
    selected.dedup();
    Ok(selected)
}

fn merge_base(ctx: &Ctx, reference: &str) -> Result<(PathBuf, String), Error> {
    let git = ctx.program(GIT.id)?.path;
    let expression = format!("{reference}^{{commit}}");
    let wanted = invoke(
        ctx,
        &git,
        &["rev-parse", "--verify", "--end-of-options", &expression],
    )?;
    let base = invoke(ctx, &git, &["merge-base", "HEAD", wanted.trim()])?;
    Ok((git, base.trim().to_owned()))
}

fn untracked(ctx: &Ctx, git: &Path) -> Result<BTreeSet<PathBuf>, Error> {
    let all = invoke(
        ctx,
        git,
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            ".",
        ],
    )?;
    Ok(all
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .collect())
}

/// Added and modified lines in the worktree compared with a Git merge base.
#[derive(Debug, Default)]
pub struct ChangedLines {
    hunks: BTreeMap<PathBuf, Vec<RangeInclusive<u32>>>,
    untracked: BTreeSet<PathBuf>,
}

impl ChangedLines {
    /// Whether the workspace-relative path and one-based line are new or modified.
    #[must_use]
    pub fn contains(&self, path: &Path, line: u32) -> bool {
        line > 0
            && (self.untracked.contains(path)
                || self
                    .hunks
                    .get(path)
                    .is_some_and(|hunks| hunks.iter().any(|hunk| hunk.contains(&line))))
    }
}

pub(crate) fn lines(
    ctx: &Ctx,
    reference: &str,
    selected: &BTreeSet<&Path>,
) -> Result<ChangedLines, Error> {
    let (git, base) = merge_base(ctx, reference)?;
    let paths = invoke(
        ctx,
        &git,
        &[
            "diff",
            "--relative",
            "--find-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--diff-filter=AMRT",
            "--name-status",
            "-z",
            &base,
            "--",
            ".",
        ],
    )?;
    let mut hunks = BTreeMap::new();
    let incomplete = || Error::Failed("Git returned an incomplete changed-file record".into());
    let mut entries = paths.split_terminator('\0');
    while let Some(status) = entries.next() {
        let first = entries.next().ok_or_else(incomplete)?;
        let (path, previous) = if status.starts_with('R') {
            (entries.next().ok_or_else(incomplete)?, Some(first))
        } else {
            (first, None)
        };
        if !selected.contains(Path::new(path)) {
            continue;
        }
        ctx.execution().check()?;
        let mut args = vec![
            "diff",
            "--relative",
            "--find-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--unified=0",
            "--inter-hunk-context=0",
            &base,
            "--",
            path,
        ];
        args.extend(previous);
        let diff = invoke_bytes(ctx, &git, &args)?;
        let ranges: Vec<_> = diff
            .split(|byte| *byte == b'\n')
            .filter(|line| line.starts_with(b"@@ -"))
            .filter_map(|line| added_range(&String::from_utf8_lossy(line)))
            .collect();
        if !ranges.is_empty() {
            hunks.insert(PathBuf::from(path), ranges);
        }
    }
    let mut untracked = untracked(ctx, &git)?;
    untracked.retain(|path| selected.contains(path.as_path()));
    Ok(ChangedLines { hunks, untracked })
}

fn added_range(line: &str) -> Option<RangeInclusive<u32>> {
    let (_, remainder) = line.strip_prefix("@@ -")?.split_once(" +")?;
    let (new, _) = remainder.split_once(" @@")?;
    let (start, count) = new.split_once(',').unwrap_or((new, "1"));
    let start: u32 = start.parse().ok()?;
    let count: u32 = count.parse().ok()?;
    Some(start..=start.checked_add(count.checked_sub(1)?)?)
}

fn invoke(ctx: &Ctx, git: &Path, args: &[&str]) -> Result<String, Error> {
    String::from_utf8(invoke_bytes(ctx, git, args)?)
        .map_err(|_| Error::Usage("--changed-from: Git path is not UTF-8".into()))
}

fn invoke_bytes(ctx: &Ctx, git: &Path, args: &[&str]) -> Result<Vec<u8>, Error> {
    let output = Command::new(git)
        .arg("--no-optional-locks")
        .arg("--literal-pathspecs")
        .args(args)
        .current_dir(ctx.root())
        .output()
        .map_err(|error| Error::Failed(format!("could not run git: {error}")))?;
    if !output.status.success() {
        return Err(Error::Usage(format!(
            "--changed-from: git {} failed: {}",
            args[0],
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(output.stdout)
}

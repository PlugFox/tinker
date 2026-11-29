//! Git path selection for the aggregate checker.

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
    let git = ctx.program(GIT.id)?.path;
    let expression = format!("{reference}^{{commit}}");
    let wanted = invoke(
        ctx,
        &git,
        &["rev-parse", "--verify", "--end-of-options", &expression],
    )?;
    let base = invoke(ctx, &git, &["merge-base", "HEAD", wanted.trim()])?;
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
            base.trim(),
            "--",
            ".",
        ],
    )?;
    let untracked = invoke(
        ctx,
        &git,
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            ".",
        ],
    )?;
    let mut selected: Vec<_> = diff
        .split('\0')
        .chain(untracked.split('\0'))
        .filter(|entry| !entry.is_empty())
        .map(PathBuf::from)
        .collect();
    selected.sort_unstable();
    selected.dedup();
    Ok(selected)
}

fn invoke(ctx: &Ctx, git: &Path, args: &[&str]) -> Result<String, Error> {
    let output = Command::new(git)
        .arg("--no-optional-locks")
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
    String::from_utf8(output.stdout)
        .map_err(|_| Error::Usage("--changed-from: Git path is not UTF-8".into()))
}

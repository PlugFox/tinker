//! Repository tasks for tinker (#56), run as `cargo xtask <task>`.
//!
//! The mutant runner and the shape of the dependency rules and of the fixture lint are ported
//! from PlugFox/bosun's xtask (MIT OR Apache-2.0, by the same author; docs/references.md).

mod coverage;
mod deps;
mod fixtures;
mod mutants;
mod release;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
usage: cargo xtask <task>

tasks:
  check-deps          check the layers of the workspace's crates on the resolved graph
                      (D-019) and that every crate inherits the workspace lints
  coverage <JSON> [--check]
                      sum the line coverage of `cargo llvm-cov --json` per crate and, with
                      --check, fail a crate below its floor in xtask/coverage.toml (D-023)
  lint-fixtures [DIR...]
                      check that the fixtures and snapshots under crates/ (or each DIR) are
                      synthetic: no real home directory, e-mail address or token, nothing over
                      the size limit, no binary of an unlisted kind (D-021)
  mutants [--issue N] [--shard K/N] [--platform-only] [--keep] [NAME...]
                      run the mutants registered in xtask/mutants/<issue>.toml (or those of one
                      issue, or the named ones): each one's tests must build, and its check
                      must be green without it and red with it (D-022)
  mutants --list [--issue N] [NAME...]
                      print the registry, one line an entry: name, issue, package, platform or
                      -, the check (tab-separated); builds and runs nothing
  release-workflow [--check] [--dist PATH]
                      generate the pinned release workflow in a temporary checkout, or compare
                      it with the checked-in workflow";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("check-deps") => deps::run(),
        Some("coverage") => coverage::run(&args[1..]),
        Some("lint-fixtures") => fixtures::run(&args[1..]),
        Some("mutants") => mutants::run(&args[1..]),
        Some("release-workflow") => release::run(&args[1..]),
        Some("help" | "-h" | "--help") => {
            println!("{USAGE}");
            Ok(())
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

/// The root of the workspace: the parent of this crate's directory.
pub(crate) fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

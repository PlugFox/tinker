//! Run a case in an isolated workspace and record its observable results.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;
use tinker_core::{Error, Exit, Registry};

use crate::{registry, words};

/// An output file, classified by whether its contents can be shown as text.
#[derive(Debug, PartialEq, Eq)]
pub enum FileContent {
    Text(String),
    Binary { size: usize },
}

/// Exit status, streams, and new or changed files after running one case.
#[derive(Debug, PartialEq, Eq)]
pub struct Outcome {
    pub exit: Exit,
    pub stdout: String,
    pub stderr: String,
    pub files: BTreeMap<String, FileContent>,
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn section(f: &mut fmt::Formatter<'_>, heading: &str, text: &str) -> fmt::Result {
            writeln!(f, "--- {heading}")?;
            if !text.is_empty() {
                f.write_str(text)?;
                if !text.ends_with('\n') {
                    writeln!(f)?;
                }
            }
            Ok(())
        }

        writeln!(f, "exit: {}", self.exit as u8)?;
        if !self.stdout.is_empty() {
            section(f, "stdout", &self.stdout)?;
        }
        if !self.stderr.is_empty() {
            section(f, "stderr", &self.stderr)?;
        }
        for (path, content) in &self.files {
            let heading = format!("file {path}");
            match content {
                FileContent::Text(text) => section(f, &heading, text)?,
                FileContent::Binary { size } => {
                    section(f, &heading, &format!("[binary: {size} bytes]"))?;
                }
            }
        }
        Ok(())
    }
}

/// Run the command line in a case's `cmd` file through the binary's CLI.
///
/// # Panics
///
/// Panics if the fixture cannot be opened, has an invalid `cmd` file, or cannot be copied.
#[must_use]
pub fn cli(register: fn(&mut Registry), case: &Path) -> Outcome {
    let args = cli_args(case);
    let registry = registry(register);
    run_case(case, |root, stdout, stderr| {
        run_cli(&registry, root, &args, stdout, stderr)
    })
}

/// Apply a fixture's fix twice in the same temporary workspace.
///
/// # Panics
///
/// Panics if either invocation fails, the first applies no fix, or the second changes files.
pub fn assert_fix_idempotent(register: fn(&mut Registry), case: &Path) {
    let args = cli_args(case);
    let registry = registry(register);
    let _ = run_case(case, |root, stdout, stderr| {
        let before = read_files(root).expect("read files before applying the fix");
        let first = run_cli(&registry, root, &args, stdout, stderr);
        assert!(
            matches!(first, Exit::Success | Exit::Findings),
            "{first:?}: {}",
            String::from_utf8_lossy(stderr)
        );
        let once = read_files(root).expect("read files after applying the fix");
        assert_ne!(before, once, "the fixture did not apply a fix");
        let mut second_stdout = Vec::new();
        let mut second_stderr = Vec::new();
        let second = run_cli(
            &registry,
            root,
            &args,
            &mut second_stdout,
            &mut second_stderr,
        );
        assert!(
            matches!(second, Exit::Success | Exit::Findings),
            "{second:?}: {}",
            String::from_utf8_lossy(&second_stderr)
        );
        let twice = read_files(root).expect("read files after applying the fix again");
        // Mutant (`mutant_fix_idempotency_unchecked`): ignore changes from the second invocation.
        if !cfg!(mutant = "mutant_fix_idempotency_unchecked") {
            assert_eq!(once, twice, "the fix changed files when applied twice");
        }
        first
    });
}

fn cli_args(case: &Path) -> Vec<String> {
    let cmd = fs::read_to_string(case.join("cmd"))
        .unwrap_or_else(|error| panic!("could not read {}/cmd: {error}", case.display()));
    let mut lines = cmd.lines();
    let line = lines
        .next()
        .filter(|line| !line.trim().is_empty() && lines.next().is_none());
    let line =
        line.unwrap_or_else(|| panic!("{}/cmd must contain one nonempty line", case.display()));
    let args =
        words(line).unwrap_or_else(|error| panic!("invalid {}/cmd: {error}", case.display()));
    // Clap lets a global option at a deeper command level override an earlier occurrence.
    assert!(
        !args
            .iter()
            .take_while(|arg| arg.as_str() != "--")
            .any(|arg| arg == "--root" || arg.starts_with("--root=")),
        "invalid {}/cmd: the fixture runner supplies --root",
        case.display()
    );

    args
}

fn run_cli(
    registry: &Registry,
    root: &Path,
    args: &[String],
    stdout: &mut Vec<u8>,
    stderr: &mut Vec<u8>,
) -> Exit {
    let args = [
        OsString::from("tinker"),
        OsString::from("--root"),
        root.into(),
    ]
    .into_iter()
    .chain(args.iter().map(OsString::from));
    tinker_core::cli::run(registry, args, stdout, stderr)
}

/// Invoke the command with JSON input and capture the text rendering of its result.
///
/// # Panics
///
/// Panics if the fixture cannot be opened or copied.
#[must_use]
pub fn json(register: fn(&mut Registry), case: &Path, path: &[&str], input: Value) -> Outcome {
    run_case(case, |root, stdout, stderr| {
        let registry = registry(register);
        let run = || {
            let command = registry
                .get(path)
                .ok_or_else(|| Error::Usage(format!("unknown command {:?}", path.join(" "))))?;
            let ctx = registry.context(root)?;
            command.run_json(&ctx, input)
        };
        match run().and_then(|output| {
            output
                .render(stdout)
                .map_err(|error| Error::Failed(format!("could not write output: {error}")))?;
            Ok(output.status().into())
        }) {
            Ok(exit) => exit,
            Err(error) => {
                use std::io::Write as _;
                let _ = writeln!(stderr, "{error}");
                error.exit()
            }
        }
    })
}

/// Return the fixture path below `tests/fixtures` with components joined by `__`.
///
/// # Panics
///
/// Panics if the path has no `tests/fixtures` ancestor.
#[must_use]
pub fn snapshot_name(cmd: &Path) -> String {
    let components = cmd
        .components()
        .map(std::path::Component::as_os_str)
        .collect::<Vec<_>>();
    let start = components
        .windows(2)
        .position(|parts| parts == ["tests", "fixtures"])
        .unwrap_or_else(|| panic!("{} is outside tests/fixtures", cmd.display()));
    components[start + 2..components.len() - 1]
        .iter()
        .map(|part| part.to_string_lossy())
        .collect::<Vec<_>>()
        .join("__")
}

fn run_case(case: &Path, run: impl FnOnce(&Path, &mut Vec<u8>, &mut Vec<u8>) -> Exit) -> Outcome {
    let temporary = tempfile::tempdir().expect("could not create a temporary fixture directory");
    // Mutant (`mutant_testkit_runs_in_place`): execute directly on the supplied fixture.
    let root = if cfg!(mutant = "mutant_testkit_runs_in_place") {
        case
    } else {
        temporary.path()
    };
    let root = std::path::absolute(root).expect("could not resolve the fixture workspace root");

    let outcome = (|| -> io::Result<Outcome> {
        if !cfg!(mutant = "mutant_testkit_runs_in_place") {
            walk(case, case, &mut |source, relative, file_type| {
                if relative != Path::new("cmd") {
                    let target = root.join(relative);
                    if file_type.is_dir() {
                        fs::create_dir(target)?;
                    } else {
                        fs::copy(source, target)?;
                    }
                }
                Ok(())
            })?;
        }
        let before = read_files(&root)?;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let exit = run(&root, &mut stdout, &mut stderr);
        let files = read_files(&root)?
            .into_iter()
            .filter(|(path, bytes)| before.get(path) != Some(bytes))
            .map(|(path, bytes)| {
                let path = path
                    .iter()
                    .map(OsStr::to_string_lossy)
                    .collect::<Vec<_>>()
                    .join("/");
                let size = bytes.len();
                let content = match String::from_utf8(bytes) {
                    Ok(text) if !text.contains('\0') => FileContent::Text(text),
                    _ => FileContent::Binary { size },
                };
                (path, content)
            })
            .collect();
        Ok(Outcome {
            exit,
            stdout: normalize(&stdout, &root),
            stderr: normalize(&stderr, &root),
            files,
        })
    })();
    outcome.unwrap_or_else(|error| panic!("could not run fixture {}: {error}", case.display()))
}

fn normalize(bytes: &[u8], root: &Path) -> String {
    let text = String::from_utf8_lossy(bytes);
    // Mutant (`mutant_testkit_root_shown`): leave the temporary directory in the streams.
    if cfg!(mutant = "mutant_testkit_root_shown") {
        text.into_owned()
    } else {
        let root = root.to_string_lossy();
        // The global CLI JSON format escapes separators in Windows paths.
        let encoded = serde_json::to_string(root.as_ref()).expect("a path string serializes");
        text.replace(root.as_ref(), "[ROOT]")
            .replace(&encoded[1..encoded.len() - 1], "[ROOT]")
    }
}

fn read_files(root: &Path) -> io::Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut files = BTreeMap::new();
    walk(root, root, &mut |path, relative, file_type| {
        if file_type.is_file() {
            files.insert(relative.to_owned(), fs::read(path)?);
        }
        Ok(())
    })?;
    Ok(files)
}

fn walk(
    root: &Path,
    dir: &Path,
    visit: &mut impl FnMut(&Path, &Path, fs::FileType) -> io::Result<()>,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path
            .strip_prefix(root)
            .expect("directory entries are below their root");
        let file_type = entry.file_type()?;
        if !file_type.is_file() && !file_type.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("expected a regular file or directory at {}", path.display()),
            ));
        }
        visit(&path, relative, file_type)?;
        if file_type.is_dir() {
            walk(root, &path, visit)?;
        }
    }
    Ok(())
}

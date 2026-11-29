//! Optional external programs and their version probes (D-015).

use std::env;
use std::ffi::OsStr;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use regex::Regex;
use semver::{Version, VersionReq};

use crate::Error;

const VERSION_TIMEOUT: Duration = Duration::from_secs(10);
const WAIT_INTERVAL: Duration = Duration::from_millis(10);
const VERSION_OUTPUT_LIMIT: u64 = 64 * 1024;

/// How to find an optional program, read its version, and install it.
#[derive(Debug, PartialEq, Eq)]
pub struct Program {
    pub id: &'static str,
    pub names: &'static [&'static str],
    pub version_args: &'static [&'static str],
    pub version_pattern: &'static str,
    pub known_good: &'static str,
    pub install: &'static str,
}

/// A program on PATH and the result of its version probe.
#[derive(Debug)]
pub struct Found {
    pub path: PathBuf,
    pub version: Option<Version>,
    pub known_good: bool,
}

pub(crate) fn find(program: &Program, search_path: Option<&OsStr>) -> Result<Found, Error> {
    let path = search_path
        .and_then(|search_path| executable_on_path(program, search_path))
        .ok_or_else(|| Error::MissingProgram {
            program: program.id.into(),
            hint: program.install.into(),
        })?;
    let version = probe(&path, program, VERSION_TIMEOUT);
    let known_good = version.as_ref().is_some_and(|version| {
        VersionReq::parse(program.known_good).is_ok_and(|requirement| requirement.matches(version))
    });
    Ok(Found {
        path,
        version,
        known_good,
    })
}

fn executable_on_path(program: &Program, search_path: &OsStr) -> Option<PathBuf> {
    for name in program.names {
        for directory in env::split_paths(search_path) {
            let candidate = directory.join(name);
            // A tool may ship both an extensionless Unix script and a Windows batch file.
            #[cfg(windows)]
            let candidate = if candidate.extension().is_none() {
                candidate.with_extension("exe")
            } else {
                candidate
            };
            if is_executable(&candidate)
                && let Ok(path) = std::path::absolute(candidate)
            {
                return Some(path);
            }
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if metadata.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    metadata.is_file()
}

fn probe(path: &Path, program: &Program, timeout: Duration) -> Option<Version> {
    // Mutant (`mutant_program_version_unread`): the version is never read.
    if cfg!(mutant = "mutant_program_version_unread") {
        return None;
    }
    let pattern = Regex::new(program.version_pattern).ok()?;
    // Regular files never wait for EOF from a descendant that inherited a pipe.
    let stdout = tempfile::NamedTempFile::new().ok()?;
    let stderr = tempfile::NamedTempFile::new().ok()?;
    let mut child = version_command(path, program.version_args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout.reopen().ok()?))
        .stderr(Stdio::from(stderr.reopen().ok()?))
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                thread::sleep(
                    WAIT_INTERVAL.min(deadline.saturating_duration_since(Instant::now())),
                );
            }
            Ok(None) | Err(_) => {
                if child.kill().is_ok() {
                    let _ = child.wait();
                }
                return None;
            }
        }
    }
    [stdout, stderr].into_iter().find_map(|stream| {
        let mut bytes = Vec::new();
        stream
            .as_file()
            .take(VERSION_OUTPUT_LIMIT)
            .read_to_end(&mut bytes)
            .ok()?;
        let output = String::from_utf8_lossy(&bytes);
        Version::parse(pattern.captures(&output)?.get(1)?.as_str()).ok()
    })
}

fn version_command(path: &Path, args: &[&str]) -> Command {
    #[cfg(windows)]
    if path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("bat") || extension.eq_ignore_ascii_case("cmd")
    }) {
        use std::os::windows::process::CommandExt as _;

        let cmd = env::var_os("SystemRoot").map_or_else(
            || PathBuf::from("cmd.exe"),
            |root| PathBuf::from(root).join("System32").join("cmd.exe"),
        );
        let mut command = Command::new(cmd);
        // Expand the path and fixed arguments once inside the child. Quoting the
        // variable values keeps spaces and CMD metacharacters in filenames literal.
        let mut invocation = String::from("\"\"%TINKER_VERSION_PROGRAM%\"");
        command.env("TINKER_VERSION_PROGRAM", path);
        for (index, arg) in args.iter().enumerate() {
            use std::fmt::Write as _;
            let variable = format!("TINKER_VERSION_ARG_{index}");
            command.env(&variable, arg);
            let _ = write!(invocation, " \"%{variable}%\"");
        }
        invocation.push('"');
        command
            .args(["/D", "/V:OFF", "/S", "/C"])
            .raw_arg(invocation);
        return command;
    }

    let mut command = Command::new(path);
    command.args(args);
    command
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use crate::test_support::{FIXTURE_PROGRAM, MISSING_PROGRAM, NeedsProgram, fake_program};
    use crate::{Error, Exit, GROUPS, Registry, cli};

    use super::probe;

    #[test]
    fn a_program_on_the_path_is_found_and_its_version_read() {
        let temporary = tempfile::tempdir().unwrap();
        let shell_directory = temporary
            .path()
            .join("directory with spaces & percent %PATH%");
        std::fs::create_dir(&shell_directory).unwrap();
        let path = fake_program(&shell_directory, "fake 1.2.3", false);
        let mut registry = Registry::new(GROUPS);
        registry.add_program(&FIXTURE_PROGRAM);
        let ctx = registry
            .context_with_program_path(temporary.path(), Some(shell_directory.into_os_string()))
            .unwrap();
        let found = ctx.program(FIXTURE_PROGRAM.id).unwrap();
        assert_eq!(found.path, path);
        assert_eq!(found.version, Some(semver::Version::new(1, 2, 3)));
        assert!(found.known_good);
    }

    #[test]
    fn a_version_that_cannot_be_read_still_finds_the_program() {
        let temporary = tempfile::tempdir().unwrap();
        let path = fake_program(temporary.path(), "unrecognized output", true);
        let mut registry = Registry::new(GROUPS);
        registry.add_program(&FIXTURE_PROGRAM);
        let ctx = registry
            .context_with_program_path(temporary.path(), Some(temporary.path().into()))
            .unwrap();
        let found = ctx.program(FIXTURE_PROGRAM.id).unwrap();
        assert_eq!(found.path, path);
        assert_eq!(found.version, None);
        assert!(!found.known_good);

        fake_program(temporary.path(), "fake 0.5.0", true);
        let found = ctx.program(FIXTURE_PROGRAM.id).unwrap();
        assert_eq!(found.version, Some(semver::Version::new(0, 5, 0)));
        assert!(!found.known_good);
    }

    #[test]
    fn a_missing_program_fails_with_its_install_hint_and_exit_three() {
        let temporary = tempfile::tempdir().unwrap();
        let mut registry = Registry::new(GROUPS);
        registry.add_program(&MISSING_PROGRAM);
        registry.add(NeedsProgram);
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let context = |root: &Path, _: Option<&Path>, _| {
            registry.context_with_program_path(root, Some(temporary.path().into()))
        };
        let exit = cli::run_with_context(
            &registry,
            ["tinker", "needs-program", "input"],
            &mut stdout,
            &mut stderr,
            context,
        );
        assert_eq!(exit, Exit::MissingProgram);
        assert_eq!(exit as u8, 3);
        assert_eq!(stdout, Vec::<u8>::new());
        assert_eq!(
            String::from_utf8(stderr).unwrap(),
            format!(
                "{}\n",
                Error::MissingProgram {
                    program: MISSING_PROGRAM.id.into(),
                    hint: MISSING_PROGRAM.install.into(),
                }
            )
        );
    }

    #[test]
    #[should_panic(expected = "names undeclared program `missing-tool`")]
    fn a_command_that_names_an_undeclared_program_is_refused() {
        Registry::new(GROUPS).add(NeedsProgram);
    }

    #[test]
    fn a_silent_program_cannot_hold_the_version_probe_open() {
        let temporary = tempfile::tempdir().unwrap();
        let path = fake_program(temporary.path(), "fake 1.2.3", false);
        #[cfg(unix)]
        std::fs::write(&path, "#!/bin/sh\nwhile :; do :; done\n").unwrap();
        #[cfg(windows)]
        std::fs::write(&path, "@echo off\r\n:loop\r\ngoto loop\r\n").unwrap();
        let started = Instant::now();
        assert_eq!(
            probe(&path, &FIXTURE_PROGRAM, Duration::from_millis(30)),
            None
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}

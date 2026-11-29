//! The command line tree and dispatch shared by the binary and domain tests.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::error::ErrorKind;
use clap::parser::ValueSource;
use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};

use crate::{
    Cancellation, Ctx, DynCommand, DynOutput, Error, Execution, Exit, Group, Registry, changes,
};

const CONFIG: &str = "config";
const DRY_RUN: &str = "dry-run";
const FORMAT: &str = "format";
const ROOT: &str = "root";
const CACHE_DIR: &str = "cache-dir";
const ARTIFACT_DIR: &str = "artifact-dir";

#[must_use]
pub fn command(registry: &Registry) -> Command {
    let format = Arg::new(FORMAT)
        .long(FORMAT)
        .global(true)
        .value_parser(["text", "json", "sarif", "github"])
        .default_value("text")
        .help("Output format");
    let mut root = group("tinker", "A Swiss-army knife for code, assets and agents.")
        .version(env!("CARGO_PKG_VERSION"))
        .arg(format.clone())
        .arg(
            Arg::new(CONFIG)
                .long(CONFIG)
                .global(true)
                .value_name("FILE")
                .value_parser(value_parser!(PathBuf))
                .help("Project configuration file (defaults to tinker.toml in the workspace)"),
        )
        .arg(
            Arg::new(DRY_RUN)
                .long(DRY_RUN)
                .global(true)
                .action(ArgAction::SetTrue)
                .help("Preview proposed file changes"),
        )
        .arg(
            Arg::new(ROOT)
                .long(ROOT)
                .global(true)
                .value_name("DIR")
                .value_parser(value_parser!(PathBuf))
                .help("Workspace root (defaults to the current directory)"),
        )
        .arg(storage_dir(
            CACHE_DIR,
            "Cache directory (defaults to .tinker/cache)",
        ))
        .arg(storage_dir(
            ARTIFACT_DIR,
            "Artifact directory (defaults to .tinker/out)",
        ));
    // Mutant (`mutant_cli_format_flag_twice`): add the global format flag twice.
    if cfg!(mutant = "mutant_cli_format_flag_twice") {
        root = root.arg(format);
    }
    registry.iter().fold(root, |tree, command| {
        add(tree, command.meta().path, 0, command, registry.groups())
    })
}

fn storage_dir(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .global(true)
        .value_name("DIR")
        .value_parser(value_parser!(PathBuf))
        .help(help)
}

fn group(name: &'static str, about: &'static str) -> Command {
    Command::new(name)
        .about(about)
        .subcommand_required(true)
        .arg_required_else_help(true)
}

fn add(
    tree: Command,
    path: &'static [&'static str],
    depth: usize,
    command: &dyn DynCommand,
    groups: &[Group],
) -> Command {
    let name = path[depth];
    if depth + 1 == path.len() {
        let meta = command.meta();
        let mut leaf = Command::new(name).about(meta.summary);
        if !meta.examples.is_empty() {
            let mut examples = String::from("Examples:");
            for example in meta.examples {
                let _ = write!(examples, "\n  tinker {example}");
            }
            leaf = leaf.after_help(examples);
        }
        return tree.subcommand(command.augment(leaf));
    }

    if tree.find_subcommand(name).is_some() {
        tree.mut_subcommand(name, |node| add(node, path, depth + 1, command, groups))
    } else {
        let group_path = &path[..=depth];
        let description = groups
            .iter()
            .find(|group| group.path == group_path)
            .expect("registered paths have group descriptions");
        let node = group(name, description.about);
        tree.subcommand(add(node, path, depth + 1, command, groups))
    }
}

pub fn run(
    registry: &Registry,
    args: impl IntoIterator<Item = impl Into<OsString> + Clone>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Exit {
    run_with_context(registry, args, stdout, stderr, |root, config, load| {
        registry.cli_context(root, config, load)
    })
}

pub(crate) fn run_with_context(
    registry: &Registry,
    args: impl IntoIterator<Item = impl Into<OsString> + Clone>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    context: impl FnOnce(&Path, Option<&Path>, bool) -> Result<Ctx, Error>,
) -> Exit {
    let matches = match command(registry).try_get_matches_from(args) {
        Ok(matches) => matches,
        Err(error) => {
            return match error.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
                    match write!(stdout, "{error}") {
                        Ok(()) => Exit::Success,
                        Err(error) => print_error(&output_error(error), stderr),
                    }
                }
                _ => {
                    let _ = write!(stderr, "{error}");
                    Exit::Usage
                }
            };
        }
    };

    run_matches_with_context(registry, &matches, stdout, stderr, context)
}

/// Dispatch arguments parsed from the command tree built by [`command`].
pub fn run_matches(
    registry: &Registry,
    matches: &ArgMatches,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Exit {
    run_matches_with_context(registry, matches, stdout, stderr, |root, config, load| {
        registry.cli_context(root, config, load)
    })
}

fn run_matches_with_context(
    registry: &Registry,
    matches: &ArgMatches,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    context: impl FnOnce(&Path, Option<&Path>, bool) -> Result<Ctx, Error>,
) -> Exit {
    match dispatch(registry, matches, stdout, stderr, context) {
        Ok(exit) => exit,
        Err(error) => print_error(&error, stderr),
    }
}

/// Read the shared workspace option for a separately launched frontend.
///
/// # Errors
///
/// Returns a usage error if CLI output or file-preview options are explicitly supplied.
pub fn frontend_root(matches: &ArgMatches) -> Result<&Path, Error> {
    for option in [FORMAT, DRY_RUN] {
        if matches.value_source(option) == Some(ValueSource::CommandLine) {
            return Err(Error::Usage(format!(
                "--{option} is only available when invoking commands from the CLI"
            )));
        }
    }
    // Mutant (`mutant_mcp_launch_ignores_root`): give the frontend the current directory.
    if cfg!(mutant = "mutant_mcp_launch_ignores_root") {
        return Ok(Path::new("."));
    }
    Ok(workspace_root(matches))
}

fn workspace_root(matches: &ArgMatches) -> &Path {
    matches
        .get_one::<PathBuf>(ROOT)
        .map_or(Path::new("."), PathBuf::as_path)
}

/// The explicit project configuration file shared by the CLI and separately launched frontends.
#[must_use]
pub fn config_file(matches: &ArgMatches) -> Option<&Path> {
    matches.get_one::<PathBuf>(CONFIG).map(PathBuf::as_path)
}

/// Read the caller's optional storage directories.
#[must_use]
pub fn frontend_storage(matches: &ArgMatches) -> (Option<&Path>, Option<&Path>) {
    (
        matches.get_one::<PathBuf>(CACHE_DIR).map(PathBuf::as_path),
        matches
            .get_one::<PathBuf>(ARTIFACT_DIR)
            .map(PathBuf::as_path),
    )
}

fn dispatch(
    registry: &Registry,
    matches: &ArgMatches,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    context: impl FnOnce(&Path, Option<&Path>, bool) -> Result<Ctx, Error>,
) -> Result<Exit, Error> {
    let (command, matches) = selected_command(registry, matches)?;
    let (cache, artifacts) = frontend_storage(matches);
    // Mutant (`mutant_cli_dry_run_applies`): apply the changes during a dry run.
    let dry_run = matches.get_flag(DRY_RUN) && !cfg!(mutant = "mutant_cli_dry_run_applies");
    let ctx = context(
        workspace_root(matches),
        config_file(matches),
        command.loads_config(),
    )?
    .with_storage(cache, artifacts)?
    .with_preview(dry_run);
    ctx.execution().check()?;
    let output = command.run_matches(&ctx, matches)?;
    ctx.execution().check()?;

    present(&ctx, matches, output.as_ref(), stdout, stderr)
}

/// Run an ordinary typed command for a frontend that owns the workspace and file policy.
///
/// # Errors
///
/// Returns an error for invalid arguments, CLI-only global options, or a command failure.
pub fn preview_args(
    registry: &Registry,
    root: &Path,
    args: &[String],
) -> Result<(Ctx, Box<dyn DynOutput>), Error> {
    let matches = command(registry)
        .try_get_matches_from(std::iter::once("tinker").chain(args.iter().map(String::as_str)))
        .map_err(|error| Error::Usage(error.to_string()))?;
    let (command, matches) = selected_command(registry, &matches)?;
    for option in [ROOT, CONFIG, FORMAT, DRY_RUN, CACHE_DIR, ARTIFACT_DIR] {
        if matches.value_source(option) == Some(ValueSource::CommandLine) {
            return Err(Error::Usage(format!("--{option} is set by the frontend")));
        }
    }
    let ctx = registry
        .cli_context(root, None, command.loads_config())?
        .with_preview(true);
    let output = command.run_matches(&ctx, matches)?;
    ctx.execution().check()?;
    Ok((ctx, output))
}

fn selected_command<'registry, 'matches>(
    registry: &'registry Registry,
    mut matches: &'matches ArgMatches,
) -> Result<(&'registry dyn DynCommand, &'matches ArgMatches), Error> {
    let mut path = Vec::new();
    while let Some((name, child)) = matches.subcommand() {
        path.push(name);
        matches = child;
    }

    // Mutant (`mutant_cli_first_leaf_runs`): dispatch to the first command in the matched group.
    let command = if cfg!(mutant = "mutant_cli_first_leaf_runs") {
        let group = &path[..path.len().saturating_sub(1)];
        registry.iter().find(|command| {
            let other = command.meta().path;
            other.len() == path.len() && other.starts_with(group)
        })
    } else {
        registry.get(&path)
    }
    .ok_or_else(|| Error::Usage(format!("unknown command {:?}", path.join(" "))))?;
    Ok((command, matches))
}

fn present(
    ctx: &Ctx,
    matches: &ArgMatches,
    output: &dyn DynOutput,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<Exit, Error> {
    let format = matches.get_one::<String>(FORMAT).map(String::as_str);
    let report = if matches!(format, Some("sarif" | "github")) {
        Some(output.report().ok_or_else(|| {
            Error::Usage(format!(
                "--format {} requires diagnostic output",
                format.unwrap_or_default()
            ))
        })?)
    } else {
        None
    };
    let text = matches!(format, None | Some("text"));
    let applied = match output.changes() {
        Some(changes) if ctx.previews_changes() || output.force_preview() => {
            if text {
                changes.render_diff(ctx, stdout)?;
            } else {
                changes.render_diff(ctx, stderr)?;
            }
            None
        }
        Some(changes) => Some(changes::apply(changes, ctx)?),
        None => None,
    };
    match (format, report) {
        (Some("sarif"), Some(report)) => write_json(stdout, &report.sarif(ctx))?,
        (Some("json"), _) => write_json(stdout, &output.json()?)?,
        (Some("github"), Some(report)) => {
            report.render_github(ctx, stdout).map_err(output_error)?;
        }
        _ => output.render(stdout).map_err(output_error)?,
    }
    if let Some(applied) = applied {
        for path in applied.paths {
            if text {
                writeln!(stdout, "wrote {path}")
            } else {
                writeln!(stderr, "wrote {path}")
            }
            .map_err(output_error)?;
        }
    }
    Ok(output.status().into())
}

fn write_json(out: &mut dyn Write, value: &serde_json::Value) -> Result<(), Error> {
    serde_json::to_writer_pretty(&mut *out, value).map_err(output_error)?;
    writeln!(out).map_err(output_error)
}

fn output_error(error: impl std::fmt::Display) -> Error {
    Error::Failed(format!("could not write output: {error}"))
}

fn print_error(error: &Error, stderr: &mut dyn Write) -> Exit {
    let _ = writeln!(stderr, "{error}");
    error.exit()
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "the binary passes its registry to the CLI entry point"
)]
pub fn main(registry: Registry) -> ExitCode {
    let matches = command(&registry).get_matches();
    main_matches(&registry, &matches)
}

/// Execute parsed CLI arguments with process-level Ctrl-C and terminal progress.
pub fn main_matches(registry: &Registry, matches: &ArgMatches) -> ExitCode {
    let cancellation = Cancellation::default();
    let signal = cancellation.clone();
    if let Err(error) = ctrlc::set_handler(move || signal.cancel()) {
        return print_error(
            &Error::Failed(format!("could not install Ctrl-C handler: {error}")),
            &mut io::stderr(),
        )
        .into();
    }
    let mut execution = Execution::default().with_cancellation(move || cancellation.is_cancelled());
    if io::stderr().is_terminal() {
        execution = execution.with_progress(|progress| {
            let _ = match progress.total {
                Some(total) => writeln!(
                    io::stderr(),
                    "{}/{} {}",
                    progress.completed,
                    total,
                    progress.message
                ),
                None => writeln!(io::stderr(), "{} {}", progress.completed, progress.message),
            };
        });
    }
    run_matches_with_context(
        registry,
        matches,
        &mut io::stdout().lock(),
        &mut io::stderr(),
        |root, config, load| {
            registry
                .cli_context(root, config, load)
                .map(|ctx| ctx.with_execution(execution))
        },
    )
    .into()
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::json;

    use crate::test_support::{
        A, B, FIXTURE_PROGRAM, Output, SVG, TestCommand, TestInput, registry,
    };
    use crate::{Ctx, Exit, GROUPS, Registry};

    use super::{command, run};

    #[test]
    fn a_nested_command_line_reaches_its_command_with_its_input() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut registry = Registry::new(GROUPS);
        registry.add_program(&FIXTURE_PROGRAM);
        registry.add(TestCommand::<A>::recording(Arc::clone(&calls)));
        registry.add(TestCommand::<B>::recording(Arc::clone(&calls)));
        registry.add(TestCommand::<SVG>::recording(Arc::clone(&calls)));

        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let exit = run(
            &registry,
            [
                "tinker", "flutter", "generate", "b", "--size", "3", "in.svg",
            ],
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(exit, Exit::Success);
        assert_eq!(stdout, b"flutter generate b: 3 in.svg\n");
        assert_eq!(stderr.as_slice(), b"");
        assert_eq!(*calls.lock().unwrap(), [B]);
    }

    #[test]
    fn json_reaches_the_command_as_the_command_line_does() {
        let registry = registry();
        let path = &["flutter", "generate", "b"];
        let command = registry.get(path).unwrap();
        let ctx = registry.context(".").unwrap();
        let matches = command
            .augment(clap::Command::new("b"))
            .try_get_matches_from(["b", "--size", "3", "in.svg"])
            .unwrap();
        let from_args = command.run_matches(&ctx, &matches).unwrap().json().unwrap();
        let from_json = command
            .run_json(&ctx, json!({"size": 3, "input": "in.svg"}))
            .unwrap()
            .json()
            .unwrap();
        assert_eq!(from_args, from_json);
        assert_eq!(
            from_json,
            json!({"path": path, "size": 3, "input": "in.svg"})
        );
    }

    #[test]
    fn the_exit_code_follows_the_outcome() {
        let registry = registry();
        for (args, expected_exit, stdout_text, stderr_text) in [
            (&["in.svg"][..], 0, "flutter generate b", ""),
            (&["in.svg", "--findings"], 1, "flutter generate b", ""),
            (&["--unknown"], 2, "", "unexpected argument"),
            (&["in.svg", "--fail"], 4, "", "command failed"),
            (&["--help"], 0, "Usage:", ""),
        ] {
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            let args = ["tinker", "flutter", "generate", "b"]
                .into_iter()
                .chain(args.iter().copied());
            let exit = run(&registry, args, &mut stdout, &mut stderr);
            assert_eq!(exit as u8, expected_exit);
            assert_text(&stdout, stdout_text);
            assert_text(&stderr, stderr_text);
        }

        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        assert_eq!(
            run(&registry, ["tinker", "--version"], &mut stdout, &mut stderr),
            Exit::Success
        );
        assert_text(&stdout, "tinker ");
        assert_eq!(stderr.as_slice(), b"");
    }

    fn assert_text(stream: &[u8], expected: &str) {
        if expected.is_empty() {
            assert_eq!(stream, b"");
        } else {
            let text = std::str::from_utf8(stream).unwrap();
            assert!(
                text.contains(expected),
                "{text:?} does not contain {expected:?}"
            );
        }
    }

    #[test]
    fn json_output_is_the_output_serialized() {
        let registry = registry();
        let input = TestInput {
            size: 3,
            input: "in.svg".into(),
            ..TestInput::default()
        };
        let output = Output {
            path: &["flutter", "generate", "b"],
            input,
        };
        let expected = serde_json::to_string_pretty(&output).unwrap() + "\n";
        for args in [
            [
                "tinker", "--format", "json", "flutter", "generate", "b", "--size", "3", "in.svg",
            ],
            [
                "tinker", "flutter", "generate", "b", "--size", "3", "in.svg", "--format", "json",
            ],
        ] {
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            assert_eq!(
                run(&registry, args, &mut stdout, &mut stderr),
                Exit::Success
            );
            assert_eq!(stdout, expected.as_bytes());
            assert_eq!(stderr.as_slice(), b"");
        }
    }

    #[test]
    fn group_help_uses_the_descriptions_from_the_group_table() {
        let registry = registry();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let exit = run(
            &registry,
            ["tinker", "flutter", "generate", "--help"],
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(exit, Exit::Success);
        assert_text(&stdout, "Dart code generated from assets");
        assert_eq!(stderr.as_slice(), b"");

        let tree = command(&registry);
        assert!(
            tree.find_subcommand("flutter")
                .unwrap()
                .is_subcommand_required_set()
        );
    }

    #[test]
    fn dry_run_prints_the_diff_and_writes_nothing() {
        use schemars::JsonSchema;
        use serde::{Deserialize, Serialize};

        use crate::{Change, Changes, Effect, Error, Meta, Render};

        struct WriteText;

        #[derive(clap::Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
        struct Input {}

        #[derive(JsonSchema, Serialize)]
        #[serde(transparent)]
        struct WriteOutput(Changes);

        impl crate::Command for WriteText {
            type Input = Input;
            type Output = WriteOutput;

            const META: Meta = Meta {
                path: &["write-text"],
                summary: "Write a file",
                toolset: None,
                effect: Effect::Writes { destructive: false },
                idempotent: false,
                programs: &[],
                version: 1,
                examples: &["write-text"],
            };

            fn run(&self, _ctx: &Ctx, _input: Input) -> Result<WriteOutput, Error> {
                Ok(WriteOutput(Changes(vec![Change::Create {
                    path: "nested/out.txt".into(),
                    bytes: b"hello\n".to_vec(),
                }])))
            }
        }

        impl Render for WriteOutput {
            fn render(&self, out: &mut dyn std::io::Write) -> std::io::Result<()> {
                writeln!(out, "Generated a greeting")
            }

            fn changes(&self) -> Option<&Changes> {
                Some(&self.0)
            }
        }

        let temporary = tempfile::tempdir().unwrap();
        let mut registry = Registry::new(GROUPS);
        registry.add(WriteText);
        let root = temporary.path().as_os_str();
        let args = [
            "tinker".as_ref(),
            "--root".as_ref(),
            root,
            "write-text".as_ref(),
        ];
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let exit = run(
            &registry,
            args.into_iter().chain([std::ffi::OsStr::new("--dry-run")]),
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(exit, Exit::Success);
        assert_eq!(stderr.as_slice(), b"");
        let diff = String::from_utf8(stdout).unwrap();
        assert!(diff.contains("--- /dev/null\n+++ b/nested/out.txt\n"));
        assert!(diff.contains("\n+hello\n"));
        assert!(diff.contains("Generated a greeting\n"));
        assert!(!temporary.path().join("nested").exists());

        let mut stdout = Vec::new();
        let json_dry_run = ["--dry-run", "--format", "json"].map(std::ffi::OsStr::new);
        assert_eq!(
            run(
                &registry,
                args.into_iter().chain(json_dry_run),
                &mut stdout,
                &mut stderr
            ),
            Exit::Success
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&stdout).unwrap(),
            json!([
                {"kind": "create", "path": "nested/out.txt", "bytes": "hello\n"}
            ])
        );
        assert!(std::str::from_utf8(&stderr).unwrap().contains("\n+hello\n"));
        assert!(!temporary.path().join("nested").exists());

        stdout.clear();
        stderr.clear();
        assert_eq!(
            run(&registry, args, &mut stdout, &mut stderr),
            Exit::Success
        );
        assert_eq!(stdout, b"Generated a greeting\nwrote nested/out.txt\n");
        assert_eq!(stderr.as_slice(), b"");
        assert_eq!(
            std::fs::read(temporary.path().join("nested/out.txt")).unwrap(),
            b"hello\n"
        );
    }
}

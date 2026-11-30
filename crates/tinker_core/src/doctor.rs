//! The built-in report for optional external programs.

use std::io::{self, Write};

use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Command, Ctx, Effect, Error, Meta, Render};

pub(crate) struct Doctor;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub(crate) struct Input {}

#[derive(JsonSchema, Serialize)]
#[serde(transparent)]
pub(crate) struct Report(Vec<ProgramReport>);

#[derive(JsonSchema, Serialize)]
struct ProgramReport {
    id: &'static str,
    found: bool,
    path: Option<String>,
    version: Option<String>,
    known_good: bool,
    commands: Vec<&'static [&'static str]>,
    install: Option<&'static str>,
}

impl Command for Doctor {
    type Input = Input;
    type Output = Report;

    const META: Meta = Meta {
        path: &["doctor"],
        summary: "Report optional external programs",
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &["doctor"],
    };

    fn run(&self, ctx: &Ctx, _input: Input) -> Result<Report, Error> {
        let programs = ctx
            .programs()
            .iter()
            .map(|program| {
                let found = ctx.program(program.id).ok();
                // Mutant (`mutant_doctor_omits_unlocked_commands`): drop all command paths.
                let commands = if cfg!(mutant = "mutant_doctor_omits_unlocked_commands") {
                    Vec::new()
                } else {
                    ctx.commands()
                        .iter()
                        .filter(|command| command.programs.contains(&program.id))
                        .map(|command| command.path)
                        .collect()
                };
                ProgramReport {
                    id: program.id,
                    found: found.is_some(),
                    path: found
                        .as_ref()
                        .map(|found| found.path.to_string_lossy().into_owned()),
                    version: found
                        .as_ref()
                        .and_then(|found| found.version.as_ref().map(ToString::to_string)),
                    known_good: found.as_ref().is_some_and(|found| found.known_good),
                    commands,
                    install: found.is_none().then_some(program.install),
                }
            })
            .collect();
        Ok(Report(programs))
    }
}

impl Render for Report {
    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        if self.0.is_empty() {
            return writeln!(out, "No external programs declared.");
        }
        for program in &self.0 {
            if let Some(path) = &program.path {
                write!(out, "{}: {path}", program.id)?;
                match &program.version {
                    Some(version) if program.known_good => {
                        writeln!(out, " (version {version}, known to work)")?;
                    }
                    Some(version) => writeln!(out, " (version {version}, outside known versions)")?,
                    None => writeln!(out, " (version unknown)")?,
                }
            } else if let Some(install) = program.install {
                writeln!(out, "{}: missing. {install}", program.id)?;
            }
            for path in &program.commands {
                writeln!(out, "  tinker {}", path.join(" "))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::{Value, json};

    use crate::changed::GIT;
    use crate::test_support::{
        FIXTURE_PROGRAM, MISSING_PROGRAM, NeedsProgram, fake_program, registry,
    };
    use crate::{Exit, builtin, cli};

    #[test]
    fn doctor_lists_every_program_and_the_commands_it_unlocks() {
        let temporary = tempfile::tempdir().unwrap();
        let path = fake_program(temporary.path(), "fake 1.2.3", false);
        let mut registry = registry();
        registry.add_program(&MISSING_PROGRAM);
        registry.add(NeedsProgram);
        builtin::register(&mut registry);
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let context = |root: &Path, _: Option<&Path>, _| {
            registry.context_with_program_path(root, Some(temporary.path().into()))
        };
        let exit = cli::run_with_context(
            &registry,
            ["tinker", "doctor", "--format", "json"],
            &mut stdout,
            &mut stderr,
            context,
        );
        assert_eq!(exit, Exit::Success);
        assert_eq!(stderr, Vec::<u8>::new());
        assert_eq!(
            serde_json::from_slice::<Value>(&stdout).unwrap(),
            json!([
                {
                    "id": FIXTURE_PROGRAM.id, "found": true, "path": path.to_string_lossy(),
                    "version": "1.2.3", "known_good": true,
                    "commands": [["svg", "check"]], "install": null
                },
                {
                    "id": GIT.id, "found": false, "path": null,
                    "version": null, "known_good": false,
                    "commands": [["check"]], "install": GIT.install
                },
                {
                    "id": MISSING_PROGRAM.id, "found": false, "path": null,
                    "version": null, "known_good": false,
                    "commands": [["needs-program"]], "install": MISSING_PROGRAM.install
                }
            ])
        );

        stdout.clear();
        let exit = cli::run_with_context(
            &registry,
            ["tinker", "doctor"],
            &mut stdout,
            &mut stderr,
            context,
        );
        assert_eq!(exit, Exit::Success);
        assert_eq!(stderr, Vec::<u8>::new());
        let text = String::from_utf8(stdout).unwrap();
        for part in [
            path.to_str().unwrap(),
            "version 1.2.3, known to work",
            "tinker svg check",
            "tinker needs-program",
            MISSING_PROGRAM.install,
        ] {
            assert!(text.contains(part), "{text}");
        }
    }
}

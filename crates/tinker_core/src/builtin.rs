//! Commands available in every build of tinker.

use std::io::Write;

use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Command, Ctx, Effect, Error, Meta, Registry, Render, check::CheckAll, doctor::Doctor,
    path::mcp_name,
};

pub fn register(registry: &mut Registry) {
    registry.add_config::<crate::baseline::Settings>();
    registry.add_program(&crate::changed::GIT);
    registry.add(CheckAll);
    registry.add(Commands);
    registry.add(ConfigSchema);
    registry.add(Doctor);
}

struct ConfigSchema;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
struct SchemaInput {}

#[derive(JsonSchema, Serialize)]
#[serde(transparent)]
struct SchemaOutput(serde_json::Value);

impl Command for ConfigSchema {
    type Input = SchemaInput;
    type Output = SchemaOutput;

    const META: Meta = Meta {
        path: &["config-schema"],
        summary: "Print the project configuration JSON Schema",
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &["config-schema"],
    };

    fn loads_config() -> bool {
        false
    }

    fn run(&self, ctx: &Ctx, _input: SchemaInput) -> Result<SchemaOutput, Error> {
        Ok(SchemaOutput(ctx.config_schema()))
    }
}

impl Render for SchemaOutput {
    fn render(&self, out: &mut dyn Write) -> std::io::Result<()> {
        serde_json::to_writer_pretty(&mut *out, &self.0)?;
        writeln!(out)
    }
}

struct Commands;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
struct Input {
    /// Show commands in this toolset.
    #[arg(long, value_name = "NAME")]
    toolset: Option<String>,
}

#[derive(JsonSchema, Serialize)]
#[serde(transparent)]
struct Listing(Vec<ListedCommand>);

#[derive(JsonSchema, Serialize)]
struct ListedCommand {
    path: &'static [&'static str],
    name: String,
    summary: &'static str,
    toolset: &'static str,
    effect: Effect,
    idempotent: bool,
    programs: &'static [&'static str],
}

impl Command for Commands {
    type Input = Input;
    type Output = Listing;

    const META: Meta = Meta {
        path: &["commands"],
        summary: "List registered commands",
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &["commands"],
    };

    fn run(&self, ctx: &Ctx, input: Input) -> Result<Listing, Error> {
        let commands = ctx
            .commands()
            .iter()
            .filter(|meta| {
                input
                    .toolset
                    .as_deref()
                    .is_none_or(|toolset| toolset == meta.toolset())
            })
            .map(|meta| ListedCommand {
                path: meta.path,
                name: mcp_name(meta.path),
                summary: meta.summary,
                toolset: meta.toolset(),
                effect: meta.effect,
                idempotent: meta.idempotent,
                programs: meta.programs,
            })
            .collect();
        Ok(Listing(commands))
    }
}

impl Render for Listing {
    fn render(&self, out: &mut dyn Write) -> std::io::Result<()> {
        for command in &self.0 {
            writeln!(out, "{}  {}", command.path.join(" "), command.summary)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::test_support::registry;
    use crate::{Exit, cli};

    #[test]
    fn commands_lists_every_registered_command() {
        let mut registry = registry();
        super::register(&mut registry);
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let exit = cli::run(
            &registry,
            ["tinker", "commands", "--format", "json"],
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(exit, Exit::Success);
        assert_eq!(stderr.as_slice(), b"");
        let commands: Value = serde_json::from_slice(&stdout).unwrap();
        assert_eq!(
            commands,
            json!([
                {"path": ["check"], "name": "check", "summary": "Run registered checks",
                 "toolset": "check", "effect": {"Writes": {"destructive": false}}, "idempotent": true, "programs": ["git"]},
                {"path": ["commands"], "name": "commands", "summary": "List registered commands",
                 "toolset": "commands", "effect": "ReadOnly", "idempotent": true, "programs": []},
                {"path": ["config-schema"], "name": "config-schema", "summary": "Print the project configuration JSON Schema",
                 "toolset": "config-schema", "effect": "ReadOnly", "idempotent": true, "programs": []},
                {"path": ["doctor"], "name": "doctor", "summary": "Report optional external programs",
                 "toolset": "doctor", "effect": "ReadOnly", "idempotent": true, "programs": []},
                {"path": ["flutter", "generate", "a"], "name": "flutter_generate_a", "summary": "Generate A",
                 "toolset": "flutter", "effect": "ReadOnly", "idempotent": true, "programs": []},
                {"path": ["flutter", "generate", "b"], "name": "flutter_generate_b", "summary": "Generate B",
                 "toolset": "flutter", "effect": "ReadOnly", "idempotent": true, "programs": []},
                {"path": ["svg", "check"], "name": "svg_check", "summary": "Check an SVG",
                 "toolset": "assets", "effect": {"Writes": {"destructive": true}}, "idempotent": false,
                 "programs": ["fixture-tool"]},
            ])
        );

        stdout.clear();
        let exit = cli::run(&registry, ["tinker", "commands"], &mut stdout, &mut stderr);
        assert_eq!(exit, Exit::Success);
        assert_eq!(stderr.as_slice(), b"");
        let output = String::from_utf8(stdout).unwrap();
        assert_eq!(
            output,
            concat!(
                "check  Run registered checks\n",
                "commands  List registered commands\n",
                "config-schema  Print the project configuration JSON Schema\n",
                "doctor  Report optional external programs\n",
                "flutter generate a  Generate A\n",
                "flutter generate b  Generate B\n",
                "svg check  Check an SVG\n",
            ),
        );
    }

    #[test]
    fn commands_can_filter_by_toolset() {
        let mut registry = registry();
        super::register(&mut registry);
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let exit = cli::run(
            &registry,
            ["tinker", "commands", "--toolset", "assets"],
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(exit, Exit::Success);
        assert_eq!(stderr.as_slice(), b"");
        assert_eq!(stdout, b"svg check  Check an SVG\n");
    }
}

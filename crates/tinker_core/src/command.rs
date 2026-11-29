//! A command's typed contract and the type-erased interface frontends use.

use std::io::Write;

use clap::FromArgMatches;
use clap::parser::ValueSource;
use schemars::generate::SchemaSettings;
use schemars::{JsonSchema, schema_for};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{Changes, CommandConfig, Ctx, Error, Report, Status};

pub trait Command: Send + Sync + 'static {
    type Input: clap::Args
        + DeserializeOwned
        + Serialize
        + JsonSchema
        + PartialEq
        + std::fmt::Debug
        + Send;
    type Output: Serialize + JsonSchema + Render + Send;

    const META: Meta;

    /// Declare the section at this command's path and its configurable input fields.
    #[must_use]
    fn config() -> Option<CommandConfig> {
        None
    }

    /// Whether CLI dispatch should load the project file before executing the command.
    #[must_use]
    fn loads_config() -> bool {
        true
    }

    /// Execute the command with typed input.
    ///
    /// # Errors
    ///
    /// Returns the reason the command could not complete.
    fn run(&self, ctx: &Ctx, input: Self::Input) -> Result<Self::Output, Error>;
}

#[derive(Debug, Clone, Copy)]
pub struct Meta {
    pub path: &'static [&'static str],
    pub summary: &'static str,
    pub toolset: Option<&'static str>,
    pub effect: Effect,
    pub idempotent: bool,
    pub programs: &'static [&'static str],
    pub version: u32,
    pub examples: &'static [&'static str],
}

impl Meta {
    /// The explicit toolset, or the first segment of a registered command's path.
    ///
    /// # Panics
    ///
    /// Panics if the path is empty and there is no explicit toolset.
    #[must_use]
    pub fn toolset(&self) -> &'static str {
        self.toolset.unwrap_or_else(|| self.path[0])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, JsonSchema, Serialize)]
pub enum Effect {
    ReadOnly,
    Writes { destructive: bool },
}

pub trait Render {
    /// Render the output for a human reader.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if rendering fails.
    fn render(&self, out: &mut dyn Write) -> std::io::Result<()>;

    fn status(&self) -> Status {
        Status::Success
    }

    fn changes(&self) -> Option<&Changes> {
        None
    }

    /// Require a preview even if the frontend would otherwise apply the proposed changes.
    fn force_preview(&self) -> bool {
        false
    }

    fn report(&self) -> Option<&Report> {
        None
    }
}

pub trait DynCommand: Send + Sync {
    fn meta(&self) -> Meta;
    fn augment(&self, command: clap::Command) -> clap::Command;
    fn loads_config(&self) -> bool {
        true
    }

    /// Run using arguments parsed by the command's augmented clap parser.
    ///
    /// # Errors
    ///
    /// Returns a usage error if decoding the matches fails, or an error from the command.
    fn run_matches(
        &self,
        ctx: &Ctx,
        matches: &clap::ArgMatches,
    ) -> Result<Box<dyn DynOutput>, Error>;

    /// Run using JSON input.
    ///
    /// # Errors
    ///
    /// Returns a usage error if decoding the JSON fails, or an error from the command.
    fn run_json(&self, ctx: &Ctx, input: Value) -> Result<Box<dyn DynOutput>, Error>;

    fn input_schema(&self) -> Value;
    fn output_schema(&self) -> Value;

    /// Compare the typed clap input with serde's input built from the explicit arguments.
    ///
    /// # Errors
    ///
    /// Returns a decoding error or the names of fields whose defaults differ.
    fn check_defaults(&self, matches: &clap::ArgMatches) -> Result<(), String>;
}

impl<C: Command> DynCommand for C {
    fn meta(&self) -> Meta {
        C::META
    }

    fn augment(&self, command: clap::Command) -> clap::Command {
        <C::Input as clap::Args>::augment_args(command)
    }

    fn loads_config(&self) -> bool {
        C::loads_config()
    }

    fn run_matches(
        &self,
        ctx: &Ctx,
        matches: &clap::ArgMatches,
    ) -> Result<Box<dyn DynOutput>, Error> {
        let mut input =
            C::Input::from_arg_matches(matches).map_err(|error| Error::Usage(error.to_string()))?;
        if let Some(defaults) = ctx.input_defaults(C::META.path) {
            let mut values =
                serde_json::to_value(&input).map_err(|error| Error::Usage(error.to_string()))?;
            let fields = values.as_object_mut().ok_or_else(|| {
                Error::Failed("a configurable command input must serialize as an object".into())
            })?;
            for (key, value) in defaults {
                // Mutant (`mutant_config_overrides_cli`): the file also replaces explicit CLI inputs.
                if cfg!(mutant = "mutant_config_overrides_cli")
                    || matches.value_source(key) != Some(ValueSource::CommandLine)
                {
                    fields.insert(key.clone(), value.clone());
                }
            }
            input =
                serde_json::from_value(values).map_err(|error| Error::Usage(error.to_string()))?;
        }
        self.run(ctx, input).map(erase)
    }

    fn run_json(&self, ctx: &Ctx, input: Value) -> Result<Box<dyn DynOutput>, Error> {
        // Mutant (`mutant_core_json_value_ignored`): deserialize defaults in place of the supplied input.
        let mut input = if cfg!(mutant = "mutant_core_json_value_ignored") {
            serde_json::json!({})
        } else {
            input
        };
        if let Some(defaults) = ctx.input_defaults(C::META.path)
            && let Some(fields) = input.as_object_mut()
        {
            for (key, value) in defaults {
                // Mutant (`mutant_config_overrides_json`): the file also replaces explicit JSON inputs.
                if cfg!(mutant = "mutant_config_overrides_json") || !fields.contains_key(key) {
                    fields.insert(key.clone(), value.clone());
                }
            }
        }
        let input =
            serde_json::from_value(input).map_err(|error| Error::Usage(error.to_string()))?;
        self.run(ctx, input).map(erase)
    }

    fn input_schema(&self) -> Value {
        schema_for!(C::Input).to_value()
    }

    fn output_schema(&self) -> Value {
        SchemaSettings::default()
            .for_serialize()
            .into_generator()
            .into_root_schema_for::<C::Output>()
            .to_value()
    }

    fn check_defaults(&self, matches: &clap::ArgMatches) -> Result<(), String> {
        let clap_input = C::Input::from_arg_matches(matches).map_err(|error| error.to_string())?;
        let clap_json = serde_json::to_value(&clap_input)
            .map_err(|error| format!("could not serialize clap input: {error}"))?;
        // Serde's representation preserves the typed values, including arrays and flags.
        // Only the arguments declared by the command are fields of its input.
        let parser = self.augment(clap::Command::new(
            C::META.path.last().copied().unwrap_or("input"),
        ));
        let explicit = parser
            .get_arguments()
            .map(|arg| arg.get_id().as_str())
            .filter(|id| matches.value_source(id) == Some(ValueSource::CommandLine))
            .map(|id| {
                clap_json
                    .get(id)
                    .cloned()
                    .map(|value| (id.to_owned(), value))
                    .ok_or_else(|| {
                        format!("clap argument {id:?} has no corresponding serialized input field")
                    })
            })
            .collect::<Result<serde_json::Map<_, _>, _>>()?;
        let serde_input: C::Input = serde_json::from_value(Value::Object(explicit))
            .map_err(|error| format!("could not deserialize the explicit arguments: {error}"))?;
        if clap_input == serde_input {
            return Ok(());
        }

        let serde_json = serde_json::to_value(&serde_input)
            .map_err(|error| format!("could not serialize serde input: {error}"))?;
        let fields = [clap_json.as_object(), serde_json.as_object()]
            .into_iter()
            .flatten()
            .flat_map(serde_json::Map::keys)
            .filter(|&key| clap_json.get(key) != serde_json.get(key))
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>();
        let names = fields.into_iter().collect::<Vec<_>>().join(", ");
        if names.is_empty() {
            Err(format!(
                "clap and serde inputs differ: {clap_input:?} and {serde_input:?}"
            ))
        } else {
            Err(format!("clap and serde inputs differ in fields: {names}"))
        }
    }
}

pub trait DynOutput: Send {
    /// Serialize the typed output as JSON.
    ///
    /// # Errors
    ///
    /// Returns an error if serialization fails.
    fn json(&self) -> Result<Value, Error>;

    /// Render the typed output as text.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if rendering fails.
    fn render(&self, out: &mut dyn Write) -> std::io::Result<()>;

    fn status(&self) -> Status;

    fn changes(&self) -> Option<&Changes> {
        None
    }

    fn force_preview(&self) -> bool {
        false
    }

    fn report(&self) -> Option<&Report> {
        None
    }
}

struct Output<T>(T);

impl<T: Serialize + Render + Send> DynOutput for Output<T> {
    fn json(&self) -> Result<Value, Error> {
        serde_json::to_value(&self.0)
            .map_err(|error| Error::Failed(format!("could not serialize output: {error}")))
    }

    fn render(&self, out: &mut dyn Write) -> std::io::Result<()> {
        self.0.render(out)
    }

    fn status(&self) -> Status {
        self.0.status()
    }

    fn changes(&self) -> Option<&Changes> {
        self.0.changes()
    }

    fn force_preview(&self) -> bool {
        self.0.force_preview()
    }

    fn report(&self) -> Option<&Report> {
        self.0.report()
    }
}

fn erase(output: impl Serialize + Render + Send + 'static) -> Box<dyn DynOutput> {
    Box::new(Output(output))
}

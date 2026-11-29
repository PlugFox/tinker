//! A command's typed contract and the type-erased interface frontends use.

use std::io::Write;

use clap::FromArgMatches;
use schemars::{JsonSchema, schema_for};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{Ctx, Error, Status};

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
}

pub trait DynCommand: Send + Sync {
    fn meta(&self) -> Meta;
    fn augment(&self, command: clap::Command) -> clap::Command;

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
}

impl<C: Command> DynCommand for C {
    fn meta(&self) -> Meta {
        C::META
    }

    fn augment(&self, command: clap::Command) -> clap::Command {
        <C::Input as clap::Args>::augment_args(command)
    }

    fn run_matches(
        &self,
        ctx: &Ctx,
        matches: &clap::ArgMatches,
    ) -> Result<Box<dyn DynOutput>, Error> {
        let input =
            C::Input::from_arg_matches(matches).map_err(|error| Error::Usage(error.to_string()))?;
        self.run(ctx, input).map(erase)
    }

    fn run_json(&self, ctx: &Ctx, input: Value) -> Result<Box<dyn DynOutput>, Error> {
        // Mutant (`mutant_core_json_value_ignored`): deserialize defaults in place of the supplied input.
        let input = if cfg!(mutant = "mutant_core_json_value_ignored") {
            serde_json::json!({})
        } else {
            input
        };
        let input =
            serde_json::from_value(input).map_err(|error| Error::Usage(error.to_string()))?;
        self.run(ctx, input).map(erase)
    }

    fn input_schema(&self) -> Value {
        schema_for!(C::Input).to_value()
    }

    fn output_schema(&self) -> Value {
        schema_for!(C::Output).to_value()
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
}

fn erase(output: impl Serialize + Render + Send + 'static) -> Box<dyn DynOutput> {
    Box::new(Output(output))
}

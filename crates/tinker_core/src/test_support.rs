//! Fake commands for exercising the core without linking a domain.

use std::io::Write;
use std::sync::{Arc, Mutex};

use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Command, Ctx, Effect, Error, GROUPS, Meta, Registry, Render, Status};

pub(super) const A: usize = 0;
pub(super) const B: usize = 1;
pub(super) const SVG: usize = 2;
pub(super) const DUPLICATE: usize = 3;
pub(super) const LEAF: usize = 4;
pub(super) const MISSING_GROUP: usize = 5;

const PATHS: &[&[&str]] = &[
    &["flutter", "generate", "a"],
    &["flutter", "generate", "b"],
    &["svg", "check"],
    &["svg", "check"],
    &["svg"],
    &["nowhere", "generate", "x"],
];
const SUMMARIES: &[&str] = &[
    "Generate A",
    "Generate B",
    "Check an SVG",
    "Duplicate",
    "Leaf",
    "Missing group",
];

#[derive(Default)]
pub(super) struct TestCommand<const ID: usize> {
    calls: Option<Arc<Mutex<Vec<usize>>>>,
}

impl<const ID: usize> TestCommand<ID> {
    pub(super) fn recording(calls: Arc<Mutex<Vec<usize>>>) -> Self {
        Self { calls: Some(calls) }
    }
}

#[derive(Args, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
pub(super) struct TestInput {
    #[arg(long, default_value_t)]
    #[serde(default)]
    pub(super) size: u32,
    #[serde(default)]
    pub(super) input: String,
    #[arg(long)]
    #[serde(default, skip_serializing)]
    pub(super) findings: bool,
    #[arg(long)]
    #[serde(default, skip_serializing)]
    pub(super) fail: bool,
}

#[derive(JsonSchema, Serialize)]
pub(super) struct Output {
    pub(super) path: &'static [&'static str],
    #[serde(flatten)]
    pub(super) input: TestInput,
}

impl<const ID: usize> Command for TestCommand<ID> {
    type Input = TestInput;
    type Output = Output;

    const META: Meta = Meta {
        path: PATHS[ID],
        summary: SUMMARIES[ID],
        toolset: if ID == SVG { Some("assets") } else { None },
        effect: if ID == SVG {
            Effect::Writes { destructive: true }
        } else {
            Effect::ReadOnly
        },
        idempotent: ID != SVG,
        programs: if ID == SVG { &["fixture-tool"] } else { &[] },
        version: 1,
        examples: &[],
    };

    fn run(&self, _ctx: &Ctx, input: TestInput) -> Result<Output, Error> {
        if let Some(calls) = &self.calls {
            calls.lock().unwrap().push(ID);
        }
        if input.fail {
            return Err(Error::Failed("command failed".into()));
        }
        Ok(Output {
            path: Self::META.path,
            input,
        })
    }
}

impl Render for Output {
    fn render(&self, out: &mut dyn Write) -> std::io::Result<()> {
        writeln!(
            out,
            "{}: {} {}",
            self.path.join(" "),
            self.input.size,
            self.input.input
        )
    }

    fn status(&self) -> Status {
        if self.input.findings {
            Status::Findings
        } else {
            Status::Success
        }
    }
}

pub(super) fn registry() -> Registry {
    let mut registry = Registry::new(GROUPS);
    registry.add(TestCommand::<SVG>::default());
    registry.add(TestCommand::<B>::default());
    registry.add(TestCommand::<A>::default());
    registry
}

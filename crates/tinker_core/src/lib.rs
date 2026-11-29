//! The core every tinker command stands on (docs/architecture.md):
//!
//! - the typed command (D-009): an input type and an output type from which the CLI, the
//!   TUI, the GitHub Action and the MCP server all derive what they need, so a command is
//!   written once;
//! - the registry the frontends enumerate;
//! - the context a command runs in, with its workspace root and the registry's metadata.

mod baseline;
pub mod builtin;
mod changed;
pub mod changes;
pub mod check;
pub mod cli;
pub mod command;
pub mod config;
mod cpu;
pub mod ctx;
mod doctor;
pub mod error;
mod execution;
mod fingerprint;
mod fixes;
pub mod groups;
mod imports;
pub mod path;
pub mod program;
pub mod registry;
pub mod report;
mod storage;
mod walk;

pub use changed::ChangedLines;
pub use changes::{Applied, Change, Changes, TextEdit};
pub use check::{Check, Scope};
pub use command::{Command, DynCommand, DynOutput, Effect, Meta, Render};
pub use config::{CommandConfig, ConfigSection};
pub use cpu::CpuPool;
pub use ctx::{Access, Ctx};
pub use error::{Error, Exit, Status};
pub use execution::{Cancellation, Execution, Progress};
pub use fingerprint::Fingerprints;
pub use fixes::{Applicability, Fix};
pub use groups::{GROUPS, Group};
pub use program::{Found, Program};
pub use registry::Registry;
pub use report::{Diagnostic, Location, Position, Report, Severity, Span};
pub use storage::CacheKey;

#[cfg(test)]
mod test_support;

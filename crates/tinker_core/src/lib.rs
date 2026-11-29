//! The core every tinker command stands on (docs/architecture.md):
//!
//! - the typed command (D-009): an input type and an output type from which the CLI, the
//!   TUI, the GitHub Action and the MCP server all derive what they need, so a command is
//!   written once;
//! - the registry the frontends enumerate;
//! - the context a command runs in: the workspace root, the content-hash cache, the
//!   artifact directory, progress and cancellation, the thread pools and the lookup of
//!   external programs;
//! - the diagnostic model that `check` and every other reporting command share.
//!
//! A stub: none of it exists yet. This crate depends on no domain crate, ever (D-010).

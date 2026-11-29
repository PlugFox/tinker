//! The `tinker` binary: the command line over the registry of `tinker_core`.
//!
//! Today it answers `--help` and `--version` and nothing else. The registry, and every
//! command in it, arrives through the issues (docs/architecture.md); the TUI and the MCP
//! server will be subcommands of this same binary (docs/frontends.md).

use clap::{CommandFactory, Parser};

/// A Swiss-army knife for code, assets and agents.
#[derive(Debug, Parser)]
#[command(name = "tinker", version, about, long_about = None)]
struct Cli {}

fn main() -> std::io::Result<()> {
    Cli::parse();
    // No command is registered yet, so a bare run has nothing to do but say what it is.
    Cli::command().print_help()
}

#[cfg(test)]
mod tests {
    use super::Cli;
    use clap::CommandFactory;

    #[test]
    fn the_command_line_definition_is_valid() {
        Cli::command().debug_assert();
    }
}

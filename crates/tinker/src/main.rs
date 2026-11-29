//! The `tinker` binary: the command line over the registry of `tinker_core`.

use std::process::ExitCode;

use tinker_core::{GROUPS, Registry, builtin, cli};

pub(crate) fn registry() -> Registry {
    let mut registry = Registry::new(GROUPS);
    builtin::register(&mut registry);
    #[cfg(feature = "svg")]
    tinker_svg::register(&mut registry);
    registry
}

#[cfg(not(feature = "mcp"))]
fn main() -> ExitCode {
    cli::main(registry())
}

#[cfg(feature = "mcp")]
pub(crate) fn command(registry: &Registry) -> clap::Command {
    cli::command(registry)
        .subcommand(clap::Command::new("mcp").about("Serve registered commands over MCP stdio"))
}

#[cfg(feature = "mcp")]
fn main() -> ExitCode {
    use std::io::{self, Write as _};

    let registry = registry();
    let matches = command(&registry).get_matches();
    if matches.subcommand_name() == Some("mcp") {
        match cli::frontend_root(&matches).and_then(|root| {
            tinker_mcp::serve_stdio_with_config(registry, root, cli::config_file(&matches))
        }) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                let _ = writeln!(io::stderr(), "{error}");
                error.exit().into()
            }
        }
    } else {
        cli::run_matches(
            &registry,
            &matches,
            &mut io::stdout().lock(),
            &mut io::stderr().lock(),
        )
        .into()
    }
}

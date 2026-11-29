//! The `tinker` binary: the command line over the registry of `tinker_core`.

use std::process::ExitCode;

use tinker_core::{GROUPS, Registry, builtin, cli};

pub(crate) fn registry() -> Registry {
    let mut registry = Registry::new(GROUPS);
    builtin::register(&mut registry);
    #[cfg(feature = "coverage")]
    tinker_coverage::register(&mut registry);
    #[cfg(feature = "gltf")]
    tinker_gltf::register(&mut registry);
    #[cfg(feature = "image")]
    tinker_image::register(&mut registry);
    #[cfg(feature = "l10n")]
    tinker_l10n::register(&mut registry);
    #[cfg(feature = "lint")]
    tinker_lint::register(&mut registry);
    #[cfg(feature = "shader")]
    tinker_shader::register(&mut registry);
    #[cfg(feature = "svg")]
    tinker_svg::register(&mut registry);
    registry
}

#[cfg(not(any(feature = "action", feature = "mcp")))]
fn main() -> ExitCode {
    cli::main(registry())
}

#[cfg(any(feature = "action", feature = "mcp"))]
pub(crate) fn command(registry: &Registry) -> clap::Command {
    let command = cli::command(registry);
    #[cfg(feature = "mcp")]
    let command = command
        .subcommand(clap::Command::new("mcp").about("Serve registered commands over MCP stdio"));
    #[cfg(feature = "action")]
    let command = command.subcommand(
        clap::Command::new("action").hide(true).arg(
            clap::Arg::new("publish-review")
                .long("publish-review")
                .action(clap::ArgAction::SetTrue),
        ),
    );
    command
}

#[cfg(any(feature = "action", feature = "mcp"))]
fn main() -> ExitCode {
    use std::io::{self, Write as _};

    let registry = registry();
    let matches = command(&registry).get_matches();
    let outcome = match matches.subcommand() {
        #[cfg(feature = "mcp")]
        Some(("mcp", _)) => {
            let (cache, artifacts) = cli::frontend_storage(&matches);
            cli::frontend_root(&matches)
                .and_then(|root| registry.context_with_config(root, cli::config_file(&matches)))
                .and_then(|context| context.with_storage(cache, artifacts))
                .and_then(|context| tinker_mcp::serve_stdio_with_context(registry, context))
        }
        #[cfg(feature = "action")]
        Some(("action", args)) => cli::frontend_root(&matches).and_then(|root| {
            if args.get_flag("publish-review") {
                tinker_action::publish_review(root)
            } else {
                tinker_action::run(&registry, root)
            }
        }),
        _ => return cli::main_matches(&registry, &matches),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr(), "{error}");
            error.exit().into()
        }
    }
}

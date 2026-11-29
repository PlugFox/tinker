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

fn main() -> ExitCode {
    cli::main(registry())
}

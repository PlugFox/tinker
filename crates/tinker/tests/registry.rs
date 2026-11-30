//! Check the actual registrations of the binary, including those behind enabled features.

use std::collections::BTreeSet;
use std::process::Command;

use tinker_core::{cli, path::mcp_name};

#[path = "../src/main.rs"]
#[expect(
    dead_code,
    reason = "reuse the binary's registry without calling its main function"
)]
mod binary;

#[test]
fn the_built_binary_reports_its_version() {
    let output = Command::new(env!("CARGO_BIN_EXE_tinker"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stderr, Vec::<u8>::new());
    assert_eq!(
        std::str::from_utf8(&output.stdout).unwrap().trim_end(),
        concat!("tinker ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn the_registry_of_the_binary_is_valid() {
    let registry = binary::registry();
    cli::command(&registry).debug_assert();

    let mut names = BTreeSet::new();
    for command in registry.iter() {
        let name = mcp_name(command.meta().path);
        assert!(
            command.input_schema().is_object(),
            "invalid input schema for {name}"
        );
        assert!(
            command.output_schema().is_object() || command.output_schema().is_boolean(),
            "invalid output schema for {name}"
        );
        assert!(names.insert(name.clone()), "duplicate MCP tool name {name}");
    }
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_launch_uses_the_global_root_and_keeps_cli_options_separate() {
    use std::path::Path;

    let registry = binary::registry();
    let command = binary::command(&registry);
    command.clone().debug_assert();
    assert!(registry.get(&["mcp"]).is_none());
    for args in [
        ["tinker", "--root", "example workspace", "mcp"],
        ["tinker", "mcp", "--root", "example workspace"],
    ] {
        let matches = command.clone().try_get_matches_from(args).unwrap();
        assert_eq!(matches.subcommand_name(), Some("mcp"));
        assert_eq!(
            cli::frontend_root(&matches).unwrap(),
            Path::new("example workspace")
        );
    }
    let matches = command
        .clone()
        .try_get_matches_from(["tinker", "mcp"])
        .unwrap();
    assert_eq!(cli::frontend_root(&matches).unwrap(), Path::new("."));
    for (args, flag) in [
        (&["tinker", "--dry-run", "mcp"][..], "--dry-run"),
        (&["tinker", "mcp", "--format", "text"][..], "--format"),
    ] {
        let matches = command.clone().try_get_matches_from(args).unwrap();
        let error = cli::frontend_root(&matches).unwrap_err();
        assert_eq!(error.exit(), tinker_core::Exit::Usage);
        assert!(error.to_string().contains(flag));
    }
}

//! Check the actual registrations of the binary, including those behind enabled features.

use std::collections::BTreeSet;

use tinker_core::{cli, path::mcp_name};

#[path = "../src/main.rs"]
#[expect(
    dead_code,
    reason = "reuse the binary's registry without calling its main function"
)]
mod binary;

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

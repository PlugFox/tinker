//! Verify that every command registered by a crate is usable by the frontends.

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};

use tinker_core::{Registry, cli, path};

use crate::{registry, words};

/// Check the CLI, schemas, first example, input defaults, and MCP name of each command.
///
/// # Panics
///
/// Panics with a list of contract violations if any checks fail.
pub fn contract(register: fn(&mut Registry)) {
    let mut registry = registry(|_| {});
    let builtins: BTreeSet<_> = registry.iter().map(|command| command.meta().path).collect();
    register(&mut registry);

    let mut violations = Vec::new();
    let cli = cli::command(&registry);
    let cli_valid = check(&mut violations, "CLI definition", || {
        cli.clone().debug_assert();
        Ok(())
    });
    let mut names = BTreeSet::new();
    for command in registry.iter() {
        let meta = command.meta();
        if builtins.contains(meta.path) {
            continue;
        }
        let label = meta.path.join(" ");
        let name = path::mcp_name(meta.path);
        if !path::is_valid(meta.path) || !names.insert(name.clone()) {
            violations.push(format!("{label}: invalid or duplicate MCP name {name:?}"));
        }
        check(&mut violations, &format!("{label}: input schema"), || {
            if command
                .input_schema()
                .get("type")
                .and_then(serde_json::Value::as_str)
                == Some("object")
            {
                Ok(())
            } else {
                Err("the root type must be object".to_owned())
            }
        });
        check(&mut violations, &format!("{label}: output schema"), || {
            command.output_schema();
            Ok(())
        });
        check(&mut violations, &format!("{label}: first example"), || {
            let example = meta.examples.first().ok_or("no examples declared")?;
            let args = words(example)?;
            if !cli_valid {
                return Ok(());
            }
            let args = std::iter::once("tinker").chain(args.iter().map(String::as_str));
            let matches = cli
                .clone()
                .try_get_matches_from(args)
                .map_err(|error| error.to_string())?;
            let mut leaf = &matches;
            let mut path = Vec::new();
            while let Some((name, child)) = leaf.subcommand() {
                path.push(name);
                leaf = child;
            }
            if path != meta.path {
                return Err(format!("routes to {:?}", path.join(" ")));
            }
            // Mutant (`mutant_testkit_defaults_unchecked`): skip the comparison of defaults.
            if !cfg!(mutant = "mutant_testkit_defaults_unchecked") {
                command.check_defaults(leaf)?;
            }
            Ok(())
        });
    }
    assert!(
        violations.is_empty(),
        "command contract failed:\n{}",
        violations.join("\n")
    );
}

fn check(
    violations: &mut Vec<String>,
    label: &str,
    check: impl FnOnce() -> Result<(), String>,
) -> bool {
    let message = match catch_unwind(AssertUnwindSafe(check)) {
        Ok(Ok(())) => return true,
        Ok(Err(message)) => message,
        Err(panic) => panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or("check panicked")
            .to_owned(),
    };
    violations.push(format!("{label}: {message}"));
    false
}

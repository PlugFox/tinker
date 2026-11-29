//! Snapshots and typed command contracts for fragment shaders.

use std::path::Path;

use tinker_core::Exit;

fn case(cmd: &Path) -> datatest_stable::Result<()> {
    let outcome = tinker_testkit::cli(tinker_shader::register, cmd.parent().unwrap());
    if !matches!(outcome.exit, Exit::Success | Exit::Findings) {
        return Err(format!("{}: {outcome}", cmd.display()).into());
    }
    insta::assert_snapshot!(tinker_testkit::snapshot_name(cmd), outcome.to_string());
    Ok(())
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "datatest-stable requires a result"
)]
fn command_contract(_: &Path) -> datatest_stable::Result<()> {
    tinker_testkit::contract(tinker_shader::register);
    Ok(())
}

datatest_stable::harness! {
    { test = case, root = "tests/fixtures", pattern = r"/cmd$" },
    { test = command_contract, root = ".", pattern = r"^Cargo\.toml$" },
}

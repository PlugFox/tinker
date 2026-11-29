//! Snapshot each SVG conversion and check the registered command contract.

use std::path::Path;

fn case(cmd: &Path) -> datatest_stable::Result<()> {
    let outcome = tinker_testkit::cli(tinker_svg::register, cmd.parent().unwrap());
    if outcome.exit != tinker_core::Exit::Success {
        return Err(format!("{}: {outcome}", cmd.display()).into());
    }
    insta::assert_snapshot!(tinker_testkit::snapshot_name(cmd), outcome.to_string());
    Ok(())
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "datatest-stable requires this return type"
)]
fn command_contract(_: &Path) -> datatest_stable::Result<()> {
    tinker_testkit::contract(tinker_svg::register);
    Ok(())
}

datatest_stable::harness! {
    { test = case, root = "tests/fixtures", pattern = r"/cmd$" },
    { test = command_contract, root = ".", pattern = r"^Cargo\.toml$" },
}

//! Snapshot the SVG commands and check their registered command contract.

use std::path::Path;

use tinker_core::Exit;

fn case(cmd: &Path) -> datatest_stable::Result<()> {
    let case_dir = cmd.parent().unwrap();
    let outcome = tinker_testkit::cli(tinker_svg::register, case_dir);
    let is_check = case_dir
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| matches!(name.to_str(), Some("svg-check" | "svg-outline")));
    if !(outcome.exit == Exit::Success || is_check && outcome.exit == Exit::Findings) {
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

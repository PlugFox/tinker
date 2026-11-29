# Debt

What is knowingly owed. An entry names what is wrong, what it costs, and what would pay it.
An entry that is no longer true is deleted, not updated.

- **The issue workflow needs a token.** `.github/workflows/issues.yml` adds new issues to
  the board with the repository secret `ADD_TO_PROJECT_TOKEN`, because `GITHUB_TOKEN` cannot
  reach a user's project. Until the secret is set the job skips with a notice and issues are
  added to the board by hand.
- **A mutant rebuilds every dependency.** `cargo xtask mutants` passes the cfg through
  `RUSTFLAGS` in a target directory of its own (as bosun does), so each mutant compiles the
  package's whole dependency graph again: cheap today, minutes once a crate links a C++ encoder,
  wgpu or many grammars. `RUSTC_WORKSPACE_WRAPPER` reaches workspace members only; if cargo
  hashes it into their artifacts, a wrapper that adds the cfg -- one wrapper path per mutant,
  since cargo does not see what the wrapper adds -- would share the dependencies with the
  baseline. Verify that and measure it when the first heavy crate lands.

# Release archives

A release starts with a closed milestone and a green pre-release gate (D-023). Set the
workspace version in [Cargo.toml](../Cargo.toml) and update the lockfile in the release
commit. Push the candidate branch and dispatch `gh workflow run gate.yml --ref BRANCH`.
Use the run ID returned by GitHub with `gh run watch RUN_ID --exit-status`. Verify that
`gh run view RUN_ID --json headSha --jq .headSha` returns the candidate commit's full SHA
before tagging that commit. Rerun the gate if the candidate changes.

A matching `vX.Y.Z` tag triggers the [release workflow](../.github/workflows/release.yml).
It calls the gate on the tagged commit before planning or building the release. When the
gate and all builds finish successfully, the workflow uploads the archives to the GitHub
Release for that tag. `dist plan --tag vX.Y.Z` validates the version and shows the planned
artifacts before the tag exists.

[dist](../dist-workspace.toml) builds the default features of `tinker` on native runners.
Linux uses statically linked musl so one archive per architecture works across Linux
distributions, including distributions with different libc versions. The same archives
serve local installations and the GitHub Action (D-005).

| Runner | Architecture | Release asset | Executable inside |
|---|---|---|---|
| macOS | ARM64 | `tinker-aarch64-apple-darwin.tar.gz` | `tinker-aarch64-apple-darwin/tinker` |
| macOS | x64 | `tinker-x86_64-apple-darwin.tar.gz` | `tinker-x86_64-apple-darwin/tinker` |
| Linux | ARM64 | `tinker-aarch64-unknown-linux-musl.tar.gz` | `tinker-aarch64-unknown-linux-musl/tinker` |
| Linux | x64 | `tinker-x86_64-unknown-linux-musl.tar.gz` | `tinker-x86_64-unknown-linux-musl/tinker` |
| Windows | x64 | `tinker-x86_64-pc-windows-msvc.zip` | `tinker.exe` |

Each archive has a sibling named by appending `.sha256` to its complete filename.
The sidecar uses the `sha256sum` binary-mode format with a 64-character lowercase hash,
one space, `*`, and the archive basename. dist adds a trailing blank line. Download both
files from the same version tag and verify the archive before extracting it.

Run `cargo xtask release-workflow` with the configured version of dist on `PATH`, or
select the executable with `--dist PATH`. Generation runs in a temporary checkout and
applies the repository's gate ordering, tag handling, and publishing permissions to
dist's output. Pass `--check` to compare the checked-in workflow with a fresh generation.

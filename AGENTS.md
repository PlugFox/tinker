# tinker

A Swiss-army knife for code, assets and agents, in Rust (D-001, D-003): one binary whose
commands check, generate and convert what a project carries beside its source -- shaders,
SVGs, images and textures, glTF models, regular expressions, coverage reports, localization
files -- and inspect what runs: a Flutter app, a phone over adb, a profiler trace. Four
frontends share one definition of every command: a CLI, a TUI on ratatui, a GitHub Action
and an MCP server for coding agents (D-004). tinker complements the established tools and
never replaces them (D-002).

Code, comments, docs and commits: English (D-008).

These docs and this file are the agents' memory, kept for the agents' own use: update them
whenever something they say stops being true, without asking. `CLAUDE.md` only imports this
file; edit this one.

**Status: Asset pipeline.** The CLI, MCP server and GitHub Action share the command registry.
`tinker check` aggregates native and imported diagnostics, supports baselines and
changed files, and can preview or apply rule fixes. `tinker_lint` runs configurable
pattern rules for Dart, Rust, TypeScript, Python and YAML. The asset commands check and
optimize raster images, generate shader bindings and Flutter CustomPainters, and manage
ARB localization bundles. They also convert SVG strokes to closed fills and pack sprites into
PNG or lossless WebP atlases. The coverage commands merge line reports and measure changed
lines, and the badge command reads numeric JSON output. The glTF commands measure geometry
density, check named target profiles and optimize models with a Rust meshoptimizer port.
See [docs/commands.md](docs/commands.md)
for their contracts and [docs/releases.md](docs/releases.md) for the release workflow.
`tinker_testkit` supports command fixtures, contract checks and slow tests. The design lives in
docs/ and upcoming work in GitHub issues.

## Where things are written down

| | |
|---|---|
| [docs/vision.md](docs/vision.md) | what tinker is for, and what it is not |
| [docs/architecture.md](docs/architecture.md) | crates, the typed command, threads, cache, artifacts, external programs |
| [docs/commands.md](docs/commands.md) | the command families and what each is meant to do |
| [docs/check.md](docs/check.md) | the `check` family: rules, cross-file invariants, baselines, fixes |
| [docs/frontends.md](docs/frontends.md) | the CLI, the TUI, the GitHub Action and the MCP server |
| [docs/releases.md](docs/releases.md) | version tags, release archives and their checksum format |
| [docs/decisions.md](docs/decisions.md) | every decision and why, and the open questions |
| [docs/references.md](docs/references.md) | the projects tinker depends on, ports from or runs, with licences |
| [docs/debt.md](docs/debt.md) | what is knowingly owed |
| [docs/unattended.md](docs/unattended.md) | the rules of a card worked on unattended, and what a Ready card contains |
| GitHub issues | the roadmap, features and bugs -- never Markdown (D-007); milestones are the releases (D-023) |

## Invariants

- **A command is written once** (D-009). Its input and output are types in its crate; the
  CLI arguments, the MCP tool schema, the TUI form and the Action's outputs are derived from
  them. A frontend never grows a command of its own. Its path -- `tinker flutter generate
  svg2canvas` -- is its own metadata, not its crate's name (D-018).
- **Complement, never replace** (D-002). Where an established tool does the job -- a
  formatter, a type checker, a mainstream linter -- tinker runs it or reads its output. Its
  own code goes where nothing exists.
- **A crate per group of commands that share dependencies** (D-010, D-019):
  `crates/tinker_<name>`, its layer declared in `[package.metadata.tinker]`. `tinker_core`
  depends on no workspace crate; a domain crate depends on core and lib crates and on no other
  domain unless a decision says so; a frontend never depends on a domain; a heavy dependency
  gets a crate of its own. `cargo xtask check-deps` enforces it.
- **Writing is explicit** (D-014). A command that changes files says what it would change
  before it does; under MCP it runs as a dry run unless asked otherwise; it never writes
  outside the workspace root it was given.
- **Ported code keeps its licence** (D-011). Code taken from an MIT, Apache-2.0 or BSD
  project keeps its notice, and docs/references.md names the source. A copyleft or
  proprietary tool is run as an external program, never linked and never copied.
- **External programs are optional** (D-015). A command that needs one (adb, a shader
  compiler, a profiler's exporter) declares it, `tinker doctor` reports it, and a missing
  one fails with what to install -- never with a raw spawn error.
- **A green check is green for the wrong reason until you have watched it go red.** Before
  believing a test, disable the mechanism it covers and see the test fail. In a card that is a
  registered mutant per acceptance item (D-022, docs/unattended.md).
- **The repository is public.** Fixtures are synthetic or made for the purpose: no real
  user data, tokens or private paths, and nothing copied from a private repository.
  Examples in docs and fixtures are generic and name no product or company; a third-party
  tool is named where tinker depends on it, ports from it or runs it.
- Decisions live in docs/decisions.md. `[user]` entries change only with the user's
  approval; don't reopen settled ones. Open questions are `O-N`.
- Docs record decisions, contracts, measurements and links. Never restate code; point to
  paths.

## Toolchain

rustc **1.100.0**, pinned in rust-toolchain.toml with rust-analyzer so LSP works, edition
2024; `rust-version = "1.100"` is a floor cargo enforces (D-012). Non-Rust tools are pinned
in mise.toml by backend and version: `mise trust && mise install`, then `lefthook install`
for the commit hook.

## Commands

```sh
cargo build                                     # the workspace
cargo tinker -- --help                          # the binary from source (.cargo/config.toml)
cargo nextest run -p <crate>                    # one crate's tests: what a card runs
cargo nextest run --workspace                   # every fast test: what CI runs
cargo test --workspace --doc                    # doc tests (nextest does not run them)
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
cargo xtask check-deps                          # the layers of the crates (D-019)
cargo xtask mutants --issue <N>                 # an issue's mutants go red (D-022)
cargo xtask lint-fixtures                       # fixtures are synthetic
mise exec -- cargo-deny check                   # licences, bans, sources, advisories
mise exec -- cargo-machete                      # unused dependencies
mise exec -- typos                              # typos, in code and docs
```

The commit hook (lefthook.yml) checks secrets, typos and formatting of the staged files in
seconds. CI (.github/workflows/ci.yml) runs after landing: fmt, clippy and the fast tests on
Linux, macOS and Windows, and a policy job for licences, unused dependencies, typos, the
dependency rules and the fixtures. The pre-release gate (.github/workflows/gate.yml, run by
hand) runs the rest: the slow tests, every mutant, coverage, every feature alone (D-023).

## Tests

The runner is cargo-nextest (`.config/nextest.toml`); docs/architecture.md, "Testing", has the
whole picture.

- Iterate on the crates you touch, never the whole workspace:
  - `cargo nextest run -p <crate>` -- the fast tier of a crate;
  - `cargo nextest run -p <crate> -E 'test(/svg2canvas/)'` -- one command's tests;
  - `cargo nextest run -p tinker --no-default-features --features <domain>` -- the binary with
    one domain, when you registered a command there;
  - `cargo nextest run -p <crate> --run-ignored all` -- with the slow tier, which needs the
    reference tools of `mise.gate.toml`;
  - `cargo llvm-cov nextest -p <crate> --summary-only` -- the crate's line coverage.
- A new case of a command is a folder `tests/fixtures/<command path>/<case>/` with a `cmd` file
  and its inputs; read a new snapshot before accepting it (`cargo insta review`).
- Every acceptance item names a mutant: `cfg!(mutant = "mutant_<name>")` in the code, an entry
  in `xtask/mutants/<issue>.toml`, and `cargo xtask mutants <name>` to watch it go red. The
  keys are in the module doc of `xtask/src/mutants.rs`; `cargo xtask mutants --list` prints the
  registry.
- Tests work in temporary directories only, never in the checkout or the user's home.

## Commits and issues

- A commit that settles an issue starts with its number: `#12: what is now true`. One that
  records a decision starts with it: `D-016: what was decided`.
- Roadmap, features and bugs are issues (D-007). New issues land in the board's Backlog by
  themselves (.github/workflows/issues.yml); an issue is work once the user moves it to Ready.
  A milestone is a release (D-023).
- An issue says what it needs itself: a session working on it may not be able to read
  GitHub, so it quotes what it depends on rather than pointing at another issue. A card
  worked on unattended follows docs/unattended.md, which also says what a Ready card contains.

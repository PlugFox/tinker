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

**Status: design.** The workspace builds, the binary prints its help, and nothing else
exists yet. What is planned is in docs/; what is next is the GitHub issues.

## Where things are written down

| | |
|---|---|
| [docs/vision.md](docs/vision.md) | what tinker is for, and what it is not |
| [docs/architecture.md](docs/architecture.md) | crates, the typed command, threads, cache, artifacts, external programs |
| [docs/commands.md](docs/commands.md) | the command families and what each is meant to do |
| [docs/check.md](docs/check.md) | the `check` family: rules, cross-file invariants, baselines, fixes |
| [docs/frontends.md](docs/frontends.md) | the CLI, the TUI, the GitHub Action and the MCP server |
| [docs/decisions.md](docs/decisions.md) | every decision and why, and the open questions |
| [docs/references.md](docs/references.md) | the projects tinker depends on, ports from or runs, with licences |
| [docs/debt.md](docs/debt.md) | what is knowingly owed |
| GitHub issues | the roadmap, features and bugs -- never Markdown (D-007) |

## Invariants

- **A command is written once** (D-009). Its input and output are types in its crate; the
  CLI arguments, the MCP tool schema, the TUI form and the Action's outputs are derived from
  them. A frontend never grows a command of its own.
- **Complement, never replace** (D-002). Where an established tool does the job -- a
  formatter, a type checker, a mainstream linter -- tinker runs it or reads its output. Its
  own code goes where nothing exists.
- **One crate per domain** (D-010): `crates/tinker_<domain>`. `tinker_core` depends on no
  domain crate; a domain crate depends on `tinker_core` and on no other domain crate unless
  a decision says so; the frontends depend on the domains.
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
  believing a test, disable the mechanism it covers and see the test fail.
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
cargo test --workspace                          # the tests
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
mise exec -- cargo-deny check                   # licences, bans, sources, advisories
mise exec -- cargo-machete                      # unused dependencies
mise exec -- typos                              # typos, in code and docs
```

The commit hook (lefthook.yml) checks secrets, typos and formatting of the staged files in
seconds. The gate is CI (.github/workflows/ci.yml): fmt, clippy and tests on Linux, macOS
and Windows, and a policy job for licences, unused dependencies and typos.

## Commits and issues

- A commit that settles an issue starts with its number: `#12: what is now true`. One that
  records a decision starts with it: `D-016: what was decided`.
- Roadmap, features and bugs are issues (D-007). New issues land in the board's Backlog by
  themselves (.github/workflows/issues.yml); an issue is work once it is moved to Ready.
- An issue says what it needs itself: a session working on it may not be able to read
  GitHub, so it quotes what it depends on rather than pointing at another issue.

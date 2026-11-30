# Architecture

The CLI, GitHub Action and MCP server share a registry. The binary enables the lint, SVG,
shader, image, localization and coverage domains by default. See `crates/tinker/Cargo.toml`
for feature selection and the issues for future domains.

## Layers

Every crate declares its layer in its manifest, and `cargo xtask check-deps` checks the
resolved graph against this table (D-019):

```toml
[package.metadata.tinker]
layer = "domain"
```

| Layer | Crates | May depend on |
|---|---|---|
| bin | `tinker`: the CLI, and `tinker mcp`, `tinker tui` | everything but tools; each domain behind a cargo feature, all on by default |
| frontend | `tinker_action`, `tinker_mcp`, `tinker_tui` | core and libs. The binary supplies their registry. |
| domain | `tinker_svg`, `tinker_lint`, `tinker_shader`, ... | core and libs, never another domain unless a decision says so (D-010) |
| lib | `tinker_testkit` (dev-only), `tinker_syntax`, ... | core; a lib registers no commands |
| core | `tinker_core` | no workspace crate, and no async runtime |
| tool | `xtask` | anything; nothing depends on it |

- **What a domain crate holds** (D-019): a group of commands that share inputs and
  dependencies. Raster atlases use the same codecs as the other `tinker_image` commands.
  A command gets a crate of its own when it brings a heavy dependency its neighbours do
  not need or slow tests. For example, the headless shader renderer would use wgpu in
  `tinker_shader_render`. `cargo nextest run -p <crate>` then builds one feature and the core.
- **A lib crate** is code that domains share and that registers no commands -- the tree-sitter
  grammars (`tinker_syntax`, each grammar behind a cargo feature), the test kit. It is made when
  a second domain needs the code, not before. A lib marked `dev-only = true` in the same table is
  never a normal dependency of anything.
- **The binary** pulls each domain in through a cargo feature, all on by default, so a build
  can leave out a domain whose dependencies are heavy, and a card can build the binary with its
  own domain alone (`--no-default-features --features <domain>`).
- **Names**: `tinker` and `tinker_<name>` (D-006); `xtask` is the one exception.
- Every crate inherits the workspace lints (`[lints] workspace = true`).

## The typed command

A command is one typed function (D-009). Its input defines the CLI arguments, JSON
input schema and TUI form. Its output defines the text and JSON results, output schema
and status. See [the command contract](../crates/tinker_core/src/command.rs).

- **The path** (D-018). `Meta::path` names the command as the user calls it:
  - one to four segments of `[a-z0-9-]`, each starting and ending with a lowercase ASCII
    letter or digit, read as namespace, group and command:
    `["flutter", "generate", "svg2canvas"]`, `["dart", "lint", "check"]`;
  - the path is independent of the crate: `tinker_svg` and `tinker_shader` both add commands
    under `flutter generate`;
  - the inner nodes (`flutter`, `flutter generate`) are described once, in a table in
    `tinker_core`;
  - the MCP tool name is the path joined with `_` (`flutter_generate_svg2canvas`) and can
    have up to 51 characters. The default toolset is the first segment.
- **The registry** collects every command. The CLI and Action use its argument parser, the
  MCP server uses it to build tools, and the TUI to build menus.
  - Registration is explicit (D-020): each domain crate has `pub fn register(&mut Registry)`,
    and the binary calls it under the domain's feature.
  - The registry refuses invalid paths, two commands with one path, a path inside another,
    and an inner node the table does not describe.
- **The CLI is built in `tinker_core`**, so a domain crate tests its commands end to end without
  the binary (below):
  - a leaf is `Input::augment_args` on a clap command named by the last segment;
  - an inner node requires a subcommand;
  - the global flags `--format` and `--root` belong to core;
  - dispatch follows `subcommand()` to the leaf, then `FromArgMatches`, then `run`.
- **`Meta`** carries what the frontends need to treat a command safely: MCP annotations
  (`readOnlyHint`, `destructiveHint`, `idempotentHint`), the toolset, the external programs
  `tinker doctor` checks, a version that is part of the cache key, and examples -- the first a
  minimal command line, which the contract test parses (below).
- **A writing command** returns what it would change -- edits, files to replace, files to
  create -- as [`Changes`](../crates/tinker_core/src/changes.rs), and the frontend decides
  whether to apply it (D-014). The CLI applies the changes proposed by command arguments
  such as `-o` and `--fix`. It shows a diff with `--dry-run`. Applying changes validates the
  whole set before writing and replaces each file atomically. The MCP server will apply
  changes only with `apply: true`.
- **A checking command** implements `Check`, returns a report of diagnostics and registers
  with `Registry::add_check`. It receives workspace paths through `Check::input_for` when
  invoked by `tinker check`. Baselines, SARIF and the Action share the diagnostic model.
- **Exit codes**: 0 success, 1 findings, 2 usage error, 3 a missing external program, 4 a
  failure.
- **Adding a command** is one module in its domain crate plus a line in that crate's
  `register()`; adding a domain is a crate with `layer = "domain"`, a feature of the binary and
  a line in its `registry()`.

## The context

`Ctx` is what a command may touch:

- the **workspace root** -- relative inputs resolve inside it. Explicit absolute reads may
  reach outside it. Writes and walks stay inside the resolved root. Output paths use `/`;
- the **cache** -- entries keyed by blake3 of file contents and paths, canonical options,
  and the command's path and version. The git-ignored `.tinker/cache/` directory can be
  overridden with `--cache-dir`. Cache entries are internal and written atomically.
- the **artifact directory** -- `.tinker/out/` by default or `--artifact-dir`. A command
  names proposed artifact changes by workspace-relative path.
- **progress and cancellation** -- a command can check cancellation between units and
  report progress through its invocation's context. Ctrl-C cancels the CLI command.
  MCP uses the request's cancellation and progress token. A future TUI can supply its
  own reporter and cancellation source.
- a **walk** of the files under a path. It applies local ignore rules and the standard
  global Git excludes file, skips `.tinker/` at any depth, and sorts the results;
- the **thread pools** (below);
- the **lookup of external programs** (below).

## Project configuration

The registry reads `tinker.toml` once when it builds a workspace context. An explicit
`--config` selects another file. Relative names resolve from the workspace root.
Declared sections are deserialized into their Rust types. Unknown keys and wrong
types fail with the file and dotted key.

A command can declare a section at its path and choose which settings supply input
defaults. Explicit CLI and MCP inputs override file settings. Absent settings use
the command's ordinary input defaults. Domains can also register a typed shared
section, such as `[lint]`, alongside sections at command paths. The context gives
commands access to the loaded sections, including defaults for missing sections.

`tinker config-schema` prints the registry's JSON Schema for editor integration.
It works before the workspace configuration is valid.

## Diagnostics

The [diagnostic report](../crates/tinker_core/src/report.rs) represents file locations,
JSON pointers and model nodes. File spans start at line one and column one. Text and
JSON order findings by path, starting position and rule code. JSON includes the counts
by severity and any proposed fixes. An error makes the report exit with status 1.

`tinker check [PATH]...` collects reports from every registered checker. An empty
selection checks the workspace root. A checker failure is a workspace error diagnostic
that includes the checker name and the original error. The remaining checkers still run.
SARIF and GitHub annotations use the same model (docs/frontends.md).

## Threads

Two worlds, never mixed (D-003):

- **CPU work** -- decoding, packing, encoding, parsing, mesh analysis -- runs on a rayon
  pool. The pool is bounded by **memory as well as cores**: a decoded 4096 x 4096 RGBA
  image is 64 MiB, and eight of them at once on an eight-core runner is half a gigabyte, so
  a task declares its estimated peak working bytes to [`Ctx::cpu`](../crates/tinker_core/src/ctx.rs).
  One process shares a lazily started pool with the available CPU count and a 256 MiB budget.
  Tasks reserve in arrival order, and an oversized task reserves the whole budget and runs alone.
  Keep large intermediate allocations inside the reservation. Async callers await a blocking task.
- **I/O** -- the Flutter VM Service, adb, the MCP transport, external processes -- runs on
  tokio. CPU work reached from async code is handed to the rayon pool, never run on a
  runtime thread.
- `tinker_core` does not depend on tokio. `run` is synchronous: a command that does
  asynchronous I/O starts its runtime inside `run`, and every frontend calls `run` off its
  own runtime's threads (the MCP server through `spawn_blocking`).

Walking a tree uses the `ignore` crate's parallel walker, which honours `.gitignore`.

## External programs

Some commands run a program tinker does not contain: adb, a shader compiler, a profiler's
exporter, a GPU vendor's offline compiler (D-015). Each program is declared once -- how to
find it, how to read its version, which versions are known to work, what to install --
and:

- `tinker doctor` lists every declared program, whether it was found, its version, and the
  commands it unlocks. The report exits successfully even when a program is missing;
- `Ctx::program` looks up declared executable names on PATH and probes the version with a
  ten-second timeout. A found program can have an unknown version;
- a command whose program is missing fails with that install hint;
- wrapping a program is a normal way to build a command (D-002). A program tinker could
  never link -- copyleft or proprietary -- is only ever run (D-011).

## Binary inputs and outputs

Images, textures and models are files, not text: a fix to one replaces the file, and a
generator creates new ones (a mip chain, a level of detail, a 2x variant). The output of
such a command carries the before and after sizes and, where it helps, a preview image the
TUI and an agent can look at.

## Compile time

The workspace will hold a GPU stack, image codecs, a C++ texture encoder and many
tree-sitter grammars, and agents work in short build-and-test loops. So, from the start:

- a crate per group of commands that share dependencies, so a change rebuilds its crate and
  the binary only, and a heavy dependency stays in the crate that needs it (D-010, D-019);
- heavy dependencies behind cargo features of the binary;
- dependencies at opt-level 2 and without debug info in the dev profile, our crates at 0 with
  it (Cargo.toml);
- `serde_json`'s `preserve_order` is on in `tinker_core` on purpose: a feature another crate
  turns on would otherwise change the order of keys in snapshots between a `-p` run and a
  `--workspace` run;
- tree-sitter is linked once per build (`links = "tree-sitter"`), so every grammar has to
  build against the one version ast-grep uses. [`tinker_syntax`](../crates/tinker_syntax/)
  has no default grammars and enables each grammar through its language feature. The
  Rust APIs use tree-sitter's C runtime, generated C tables and C scanners;
- a build cache (sccache) is welcome on a developer's machine and never required.

## Testing

What runs where (D-021, D-023):

| Who | What |
|---|---|
| a card session | the fast tier of the crates it touches (`cargo nextest run -p <crate>`), the binary with its domain alone, its own mutants |
| CI, after landing | the fast tier of the whole workspace on Linux, macOS and Windows |
| the pre-release gate | everything, the slow tier included, on all three; every mutant; coverage against per-crate floors; every feature of the binary built alone |

A domain crate has at most three test binaries (`autotests = false`); each one links the crate
and its dependencies again:

| Binary | What | Runs by default |
|---|---|---|
| unit tests in `src/` | names that read as sentences | yes |
| `tests/fixtures.rs` | `harness = false`, datatest-stable. Each folder under `tests/fixtures/<command path>/<case>/` holds a `cmd` file and the inputs. Nextest runs a test per case and one for the crate's command contracts. Insta snapshots record the exit code, output streams, and new or changed files. | yes |
| `tests/slow.rs` | `harness = false`, libtest-mimic: differential tests against the tool a command was ported from, renders, corpora. Each test is listed as ignored; the gate runs them with `--run-ignored all`, where a missing tool fails with its install hint instead of passing | no |

- **The test kit** (`tinker_testkit`, a dev-only lib) registers the core built-ins and the
  crate's commands. Both runners use a temporary copy of the inputs. `cli` runs the command
  line after `tinker` from the one-line `cmd` file. Double quotes group words. The fixture
  runner supplies `--root` and treats a second workspace root as a malformed fixture.
  `json` runs the command at the given path with JSON input and renders its output as text.
  The outcome replaces the temporary root in both streams with `[ROOT]` and lists file
  paths in order with forward slashes. It records changed text in full and binary file sizes.
- **The contract** checks clap's tree with its global flags and verifies each domain
  command's schemas and MCP name. It parses the first example and deserializes its explicit
  arguments with serde, then compares the results to check the defaults.
- **Slow tests** wrap each case with `tinker_testkit::slow::trial`, then call
  `tinker_testkit::slow::main` with the trials from the `tests/slow.rs` entry point. The
  slow tier can also analyze a generator's output with tools such as `flutter analyze`.
  The release gate primes the Flutter Pub cache from the analyzer fixture's
  [pubspec](../crates/tinker_svg/tests/flutter_analyzer/pubspec.yaml) before running the
  offline trial.
- **Snapshots** are named explicitly, since nextest runs every test in a process of its own
  (insta's automatic names restart in each); for the same reason a cache in a `OnceLock`
  saves nothing between tests.
- **Differential tests.** A command ported from another tool is run against that tool on a
  corpus and the outputs compared: the decisive evidence that a port is faithful.
- **Watched failures are mutants** (D-022). Every acceptance item of a card names a mutant: a
  value of the cfg key `mutant` that disables the mechanism, registered in
  `xtask/mutants/<issue>.toml`. `cargo xtask mutants` builds the package's tests with and
  without it and requires the named check to be green without it and red with it; a mutant
  that breaks the build is broken, not red.
- **Coverage.** `cargo llvm-cov nextest -p <crate>` measures one crate; the gate measures the
  workspace and requires a measured result and a floor in `xtask/coverage.toml` for each
  workspace crate (`cargo xtask coverage target/coverage.json --check`).
  The two differ: under `--workspace` a domain's tests also cover core.
- **Real data stays out.** Fixtures are synthetic or made for the purpose; the repository
  is public. `cargo xtask lint-fixtures` refuses a real home directory, e-mail address or
  token, a file over 256 KiB and a binary of an unlisted kind. Binary fixtures are small files
  in plain git; corpora are downloaded by checksum and never committed (D-021).

A domain registers its fixture target and adds the test dependencies to its manifest.

```toml
[package]
autotests = false

[[test]]
name = "fixtures"
harness = false

[dev-dependencies]
tinker_testkit.workspace = true
datatest-stable.workspace = true
insta.workspace = true
```

The second datatest entry uses the crate's manifest to run the contract once as its own test.

```rust
// tests/fixtures.rs
fn case(cmd: &std::path::Path) -> datatest_stable::Result<()> {
    let outcome = tinker_testkit::cli(tinker_svg::register, cmd.parent().unwrap());
    insta::assert_snapshot!(tinker_testkit::snapshot_name(cmd), outcome.to_string());
    Ok(())
}

fn command_contract(_: &std::path::Path) -> datatest_stable::Result<()> {
    tinker_testkit::contract(tinker_svg::register);
    Ok(())
}

datatest_stable::harness! {
    { test = case, root = "tests/fixtures", pattern = r"/cmd$" },
    { test = command_contract, root = ".", pattern = r"^Cargo\.toml$" },
}
```

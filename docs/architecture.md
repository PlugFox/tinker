# Architecture

The intended shape. Only the first two crates exist; the rest is the plan the issues build.

## Layers

```
 frontends   tinker (the binary: CLI, and `tinker tui`, `tinker mcp`)   GitHub Action (the binary + an adapter)
                 │                                                        │
 registry    every command, its metadata and its schemas ────────────────┘
                 │
 domains     tinker_check  tinker_github  tinker_figma  tinker_shader  tinker_svg  tinker_image
             tinker_gltf  tinker_regex  tinker_coverage  tinker_l10n  tinker_flutter
             tinker_device  tinker_profile
                 │
 core        tinker_core: the typed command, the context, diagnostics, cache, artifacts
```

- `tinker_core` depends on no domain crate (D-010).
- A domain crate depends on `tinker_core` and on no other domain crate unless a decision
  says so. A small family lives in the nearest domain: badges are SVG generated and
  rasterized, so they live in `tinker_svg`.
- The frontends (`tinker_mcp`, `tinker_tui`, and the CLI inside `tinker`) depend on the
  registry, never on a command's internals.
- The binary pulls each domain in through a cargo feature, all on by default, so a build
  can leave out a domain whose dependencies are heavy (a GPU stack, a C++ encoder).

## The typed command

A command is one typed function (D-009):

```rust
pub trait Command {
    /// What the command takes. The CLI arguments, the MCP input schema and the TUI form
    /// are derived from this one type.
    type Input: clap::Args + serde::de::DeserializeOwned + schemars::JsonSchema;
    /// What it returns: rendered as text by the CLI, as JSON for agents and scripts, as
    /// the MCP tool result, and as the Action's outputs.
    type Output: serde::Serialize + schemars::JsonSchema;

    /// Name, family, one-line summary, and how it behaves: read-only or writing,
    /// destructive or not, idempotent or not, which external programs it needs.
    const META: Meta;

    fn run(&self, ctx: &Ctx, input: Self::Input) -> Result<Self::Output, Error>;
}
```

- **The registry** collects every command. The CLI builds its subcommands from it, the MCP
  server its tools, the TUI its menus; none of them has a list of its own.
- **`Meta`** carries what the frontends need to treat a command safely: MCP annotations
  (`readOnlyHint`, `destructiveHint`, `idempotentHint`), the toolset an agent enables it
  through, and the external programs `tinker doctor` checks.
- **A writing command** returns what it would change -- edits, files to replace, files to
  create -- and the frontend decides whether to apply it (D-014). The same output is a diff
  in the CLI, a preview in the TUI, a suggestion in a pull request.
- **Adding a command** is one module in its domain crate plus a registration line; that is
  the whole surface an agent has to learn.

## The context

`Ctx` is what a command may touch:

- the **workspace root** -- nothing is read or written outside it unless an input names a
  path explicitly;
- the **cache** -- results keyed by a content hash (blake3) of the inputs, the options and
  the command's version, under `.tinker/cache/` at the workspace root (git-ignored) or a
  directory the caller names; CI keeps it between runs with its cache action;
- the **artifact directory** -- where generated files go, `.tinker/out/` by default; an
  output names its artifacts by path;
- **progress and cancellation** -- a long command reports progress and stops when asked
  (the TUI's cancel key, an MCP cancellation, Ctrl-C);
- the **thread pools** (below);
- the **lookup of external programs** (below).

## Diagnostics

One model for everything that reports a finding, shared by `check` and by every domain
command that inspects something: a location (file, range, or a node path for a model, a
JSON pointer for a document), a severity, a code naming the rule, a message, an optional
fix, and the provenance of the rule. The CLI renders it as text, JSON, SARIF and GitHub
annotations (docs/frontends.md).

## Threads

Two worlds, never mixed (D-003):

- **CPU work** -- decoding, packing, encoding, parsing, mesh analysis -- runs on a rayon
  pool. The pool is bounded by **memory as well as cores**: a decoded 4096 x 4096 RGBA
  image is 64 MiB, and eight of them at once on an eight-core runner is half a gigabyte, so
  a task declares its estimated footprint and waits for budget.
- **I/O** -- the Flutter VM Service, adb, the MCP transport, external processes -- runs on
  tokio. CPU work reached from async code is handed to the rayon pool, never run on a
  runtime thread.

Walking a tree uses the `ignore` crate's parallel walker, which honours `.gitignore`.

## External programs

Some commands run a program tinker does not contain: adb, a shader compiler, a profiler's
exporter, a GPU vendor's offline compiler (D-015). Each program is declared once -- how to
find it, how to read its version, which versions are known to work, what to install --
and:

- `tinker doctor` lists every declared program, whether it was found, its version, and the
  commands it unlocks;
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

- one crate per domain, so a change rebuilds its domain and the binary only (D-010);
- heavy dependencies behind cargo features of the binary;
- dependencies at opt-level 2 in the dev profile, our crates at 0 (Cargo.toml);
- a build cache (sccache) is welcome on a developer's machine and never required.

## Testing

- **Fixtures and snapshots.** Every command has fixtures -- small synthetic inputs made for
  the purpose -- and snapshot tests of its output.
- **Differential tests.** A command ported from another tool is run against that tool on a
  corpus and the outputs compared: the decisive evidence that a port is faithful.
- **Watched failures.** A test is trusted once it has been seen failing with the mechanism
  it covers disabled (AGENTS.md).
- **Real data stays out.** Fixtures are synthetic or made for the purpose; the repository
  is public.

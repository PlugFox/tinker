# tinker

A Swiss-army knife for code, assets and agents.

One binary, many small tools:

- **checks and fixes** for shaders, SVGs, images, glTF models, regular expressions,
  localization files and the invariants that tie several files together;
- **generators** that turn an SVG into Flutter `Path` code, or a fragment shader's uniforms
  into a typed setter;
- **converters**: texture atlases in KTX2, badges in SVG and WebP, coverage reports merged
  across languages;
- **runtime inspection**: the repaint boundaries and layers of a running Flutter app, a
  phone over adb, a profiler trace.

Every command has one definition shared by the **CLI** and the planned **TUI**,
**GitHub Action**, and **MCP server** for coding agents.

tinker complements the tools a project already has -- formatters, type checkers, mainstream
linters -- and covers what they leave out. It does not replace them.

**Status: foundation.** The CLI builds from the typed command registry.
`tinker commands` lists the available commands. Generate a Flutter painter with
`tinker flutter generate svg2canvas icon.svg -o lib/icon_painter.dart`.
The design lives in [docs/](docs/) and upcoming work in GitHub issues.

## Setting up

```sh
rustup show                       # installs the toolchain rust-toolchain.toml pins
mise trust && mise install        # the pinned checkers (mise.toml)
lefthook install                  # the commit hook (lefthook.yml)
```

## Building

```sh
cargo build
cargo tinker -- --help            # the binary from source
cargo nextest run --workspace     # the tests (cargo-nextest, pinned in mise.toml)
```

## Where things are written down

| | |
|---|---|
| [AGENTS.md](AGENTS.md) | invariants, toolchain, commands; read by coding agents and by people |
| [docs/vision.md](docs/vision.md) | what tinker is for, and what it is not |
| [docs/architecture.md](docs/architecture.md) | crates, the typed command, threads, cache, artifacts |
| [docs/commands.md](docs/commands.md) | the command families |
| [docs/check.md](docs/check.md) | rules, cross-file invariants, baselines, fixes |
| [docs/frontends.md](docs/frontends.md) | CLI, TUI, GitHub Action, MCP |
| [docs/decisions.md](docs/decisions.md) | every decision and why, and the open questions |
| [docs/references.md](docs/references.md) | what tinker depends on, ports from or runs |
| [docs/debt.md](docs/debt.md) | what is knowingly owed |
| [docs/unattended.md](docs/unattended.md) | the rules of a card worked on unattended |

## License

[MIT](LICENSE).

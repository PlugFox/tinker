# tinker

A Swiss-army knife for code, assets and agents.

One binary checks shaders, SVGs, raster images, glTF models and localization files. It
generates Flutter painters and shader bindings, converts SVG strokes to icon outlines,
packs sprite atlases, and combines coverage reports. Its `check` command runs configured
pattern rules and combines diagnostics from existing linters.

The CLI, GitHub Action and MCP server use the same command registry. Run `tinker commands`
to list the commands, `tinker doctor` to check for optional tools, or `tinker mcp` to
start the stdio server for coding agents.

Download a [checksummed release archive](https://github.com/PlugFox/tinker/releases)
for macOS, Linux or Windows. [GitHub Action setup](docs/frontends.md#github-action)
uses the same archives. The [command reference](docs/commands.md) describes the inputs
and outputs.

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
| [docs/releases.md](docs/releases.md) | release archives and checksums |
| [docs/decisions.md](docs/decisions.md) | every decision and why, and the open questions |
| [docs/references.md](docs/references.md) | what tinker depends on, ports from or runs |
| [docs/debt.md](docs/debt.md) | what is knowingly owed |
| [docs/unattended.md](docs/unattended.md) | the rules of a card worked on unattended |

## License

[MIT](LICENSE).

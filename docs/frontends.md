# Frontends

Four ways to reach the same commands (D-004). None defines a command of its own; each is
derived from the registry (D-009, docs/architecture.md).

## CLI

The binary itself: `tinker <namespace> <group> <command> [args]`, the path each command
declares (D-018) -- a namespace where the user works, a group that is a verb, the command:

```sh
tinker flutter generate svg2canvas icon.svg -o lib/icon_painter.dart
tinker dart lint check lib/
tinker check                      # every check that applies: what CI and the Action run
tinker commands --format json     # the registry
```

- A path is one to four segments; `commands`, `doctor` and `check` are one. The tree and its
  help come from the registry, the descriptions of `flutter`, `flutter generate` and the other
  inner nodes from one table in `tinker_core` (docs/architecture.md).
- **Output** as text for people and JSON for scripts and agents. Diagnostic reports
  also support `--format sarif` (SARIF 2.1.0 with workspace-relative URIs and stable
  fingerprints) and `--format github` (workflow commands, at most ten per severity per
  step, with an explicit count of omitted annotations).
- `--dry-run` previews proposed file changes. With `--format json`, the command result goes
  to stdout and the diff or written paths go to stderr.
- `--config <FILE>` selects project settings for the CLI or a launched MCP server.
  `tinker config-schema` prints a schema for the optional workspace `tinker.toml`.
- **Exit codes** a script can branch on: success, findings, usage error, a missing
  external program.
- `check --fix` applies safe fixes. `--unsafe-fixes RULE` applies a named unsafe fix.
  `--diff` previews the selected fixes and reports the original findings (docs/check.md).
- A baseline file and a changed-files mode, so it can be adopted on an old repository.
- `tinker doctor` reports the external programs and the commands they unlock.

## TUI

`tinker tui`, on ratatui.

- Browse results by family, file and severity; read a rule's documentation; manage the
  baseline.
- Preview a fix as a diff and apply or skip it, one at a time.
- **Images in the terminal** through ratatui-image (the kitty, iTerm2 and sixel graphics
  protocols, with a block-character fallback elsewhere): an image before and after
  optimization, a rendered shader frame, a model's density heat map.
- A watch mode that re-runs what changed (the `notify` crate).
- Results stream in as the worker threads finish; a long command shows progress and can
  be cancelled.

## GitHub Action

The [composite Action](../action.yml) verifies the runner's [release archive](releases.md)
before starting the prebuilt binary. It uses the checked-out workspace and keeps
`.tinker/cache` between runs. Use `pull_request` for contributions from forks.

```yaml
name: tinker
on: [pull_request, push]
permissions:
  contents: read
jobs:
  check:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - uses: PlugFox/tinker@v0.5.0
        with:
          version: v0.5.0
```

The default command is `check`. Set `command` to a registered path such as `svg check`
and pass the ordinary command arguments as a JSON string array, for example
`args: '["assets/icon.svg"]'`. Arguments go directly to the typed CLI parser.

The Action always writes a step summary and returns the command's status. It emits up to
ten annotations per severity and counts those omitted. Set `overflow: sarif` to send the
full report to code scanning when that limit is reached. For uploads from `push`,
`workflow_dispatch` or a same-repository pull request, enable code scanning and grant
`security-events: write` to the job.

The Action previews proposed changes. Set `suggestions: 'true'` to post text suggestions
on a same-repository pull request with `pull-requests: write`. Check out the pull
request's `github.event.pull_request.head.sha` with `fetch-depth: 0` so suggestions can be
anchored to the diff. The review step uses Git and GitHub CLI. Set `binary-fixes: 'true'`
to upload proposed binary files under their workspace-relative paths. The fix options
request safe fixes when running `check`.

## MCP server

`tinker mcp --root <DIR>` serves every registered command as a tool over stdio. The
workspace defaults to the current directory. The binary includes the frontend through
its default `mcp` feature.

- **Schemas** come from the same input and output types as the CLI (D-009). The frontend
  inlines local schema definitions before passing JSON values to the SDK. An output
  schema for an array or scalar describes the result inside a `result` field, which lets
  clients that require object-shaped structured content receive the same results.
- **Names.** A tool is named by its command's path joined with `_`
  (`flutter_generate_svg2canvas`, D-018); with a client's prefix (`mcp__tinker__`) a name
  stays within 64 characters.
- **Toolsets** are listed in `_meta.io.github.plugfox.tinker/toolset` and default to the
  first segment of the command path. Filtering and the `list_commands` and `run` meta-tools
  are planned to reduce the number of tool schemas a client needs to load.
- **Stdio.** The process reserves its original stdout for protocol messages and sends
  ordinary stdout to stderr. Command panics return tool errors while the service stays open.
- **Safety.** Every tool carries the MCP annotations (`readOnlyHint`, `destructiveHint`,
  `idempotentHint`) from its metadata. A writing tool returns a diff and applies its
  proposed changes within the workspace only when the caller sends `"apply": true` (D-014).
  For `check`, `"diff": true` forces a preview.
- **Results.** The response carries structured JSON and a text copy for clients. Returning
  long results as paths and images as image content is planned for later commands.
- **Long operations** -- a trace capture, a screen recording -- report progress and stop
  when cancelled, or follow a start and stop pair of tools.
- **Feedback loop.** An agent's hook can run `check` on the files it just edited and get
  the findings as JSON before it moves on; that is how a rule mined from an agent's
  mistake corrects the next agent (docs/check.md).

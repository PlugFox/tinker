# Decisions

Tags: `[user]` decided by the user, changed only with approval · `[accepted]` proposed by an
agent, accepted by the user · `[agent]` an implementation choice, revisit freely.
Never renumber. A replaced entry keeps its text and gets `superseded by D-NNN`.

An entry is defined as `[[D-NNN]]` or `[[O-N]]` at the start of its line and cited
everywhere else as a bare `D-NNN`, so the bracketed form is a search that lands on exactly
one line. Scan the log with `grep -n '^\[\[D-' docs/decisions.md`; read one entry with
`grep -n '\[\[D-009\]\]' -A6 docs/decisions.md`.
An entry is one line plus at most `why:`, `consequence:`, `rejected:` and `→`; the detail
lives where the `→` points, never here twice.

[[D-001]] [user] tinker is a Swiss-army knife, not a linter product: one binary with many commands that check, generate, convert and inspect. The linter is one family, `check`. Decided 2026-11-29.
  why: most of the useful work found while designing a linter was not linting -- SVG to code, texture atlases, coverage badges, a repaint audit, trace analysis. A linter product would have to win on rules against mature tools; a toolbox only has to be useful to its users.
  → docs/vision.md, docs/commands.md

[[D-002]] [user] tinker complements established tools and never replaces them. Formatters, type checkers and mainstream linters are run or read; tinker's own code goes where no tool exists.
  why: replacing one of them is years of work per tool; filling the gaps between them is months, and the gaps are where the unclaimed problems are.
  → docs/vision.md

[[D-003]] [user] Rust, multi-threaded.
  consequence: CPU work on a rayon pool bounded by memory as well as cores, I/O on tokio, never on the same threads.
  → docs/architecture.md, "Threads"

[[D-004]] [user] Four frontends over one set of commands: a CLI, a TUI on ratatui, a GitHub Action, and an MCP server for coding agents.
  → docs/frontends.md

[[D-005]] [user] Open source under the MIT licence, built for its maintainer and the maintainer's coding agents. Not sold, not promoted, not published to crates.io.
  consequence: every crate is `publish = false`; no package-manager wrappers; no stability promise on the command surface before it is needed. Release archives exist because the GitHub Action downloads one.

[[D-006]] [user] The name is `tinker`: the binary, the repository, and the crate prefix `tinker_`.

[[D-007]] [user] The roadmap, features and bugs are GitHub issues on the project board, never Markdown. Every new issue is added to the board's Backlog by `.github/workflows/issues.yml`.
  consequence: docs/ holds ideas, contracts and decisions, not plans or status; an issue becomes work when it is moved to Ready.

[[D-008]] [user] Code, comments, docs and commits are English.

[[D-009]] [agent] A command is one typed function: an input type and an output type (clap, serde, schemars) and its metadata. The CLI, the TUI, the Action and the MCP server are derived from the registry; none defines a command of its own.
  why: four frontends over dozens of commands drift apart unless they are generated from one definition, and an agent adding a command then has one module to write.
  → docs/architecture.md, "The typed command"

[[D-010]] [user] One crate per domain, `crates/tinker_<domain>`, with `tinker_core` beneath them and the frontends above. `tinker_core` depends on no domain crate; a domain crate depends on no other domain crate without a decision.
  why: the domains have heavy, unrelated dependencies -- a GPU stack, C++ encoders, many grammars. A crate per domain keeps a change's rebuild local and lets a feature leave a domain out of a build.
  → docs/architecture.md, "Layers"

[[D-011]] [agent] Code may be ported from projects under MIT, Apache-2.0, BSD or similarly permissive licences, keeping their notices and naming the source in docs/references.md. A copyleft or proprietary tool is only run as an external program, never linked or copied. deny.toml enforces the dependency half.
  → docs/references.md, deny.toml

[[D-012]] [agent] rustc 1.100.0 pinned, edition 2024, `rust-version` a floor; non-Rust tools pinned in mise.toml by backend; lefthook for the commit hook; CI on Linux, macOS and Windows with a separate policy job.
  → rust-toolchain.toml, mise.toml, lefthook.yml, .github/workflows/ci.yml

[[D-013]] [user] Agent configuration is committed -- AGENTS.md, CLAUDE.md, `.claude/`, `.codex/` -- and its per-machine and personal parts are git-ignored: local settings and memory files, worktrees, sessions, logs, history and credentials.
  consequence: AGENTS.md is the one source; CLAUDE.md imports it.
  → .gitignore

[[D-014]] [agent] Writing is explicit. A writing command returns what it would change and the frontend decides whether to apply it; under MCP it runs as a dry run unless the call asks otherwise; nothing is written outside the workspace root. Outputs larger than a summary are files returned as paths; images are returned as images.
  → docs/frontends.md, "MCP server"

[[D-015]] [agent] External programs are optional dependencies, declared once with how to find and version them and what to install. `tinker doctor` reports them; a missing one fails its command with the install hint.
  → docs/architecture.md, "External programs"

[[D-016]] [user] The rules of `check` and the hazards the domain commands look for come from real bugs found in real code, from the rules of other linters, and from mistakes coding agents make repeatedly. Fixes are part of the design; formatting is delegated to each language's formatter.
  → docs/check.md

[[D-017]] [user] tinker covers domains no linter does: project-aware image checks, 3D model budgets, shaders, and invariants across files and formats -- alongside code in Rust, Dart, TypeScript and Python, GitHub workflows, actions and issues, and designs in Figma.
  consequence: GitHub issues and Figma files are remote sources, not files; a fix there is a proposal, never an edit made on someone's behalf.
  → docs/commands.md

## Open questions

[[O-1]] What "shader code generation" covers first: typed uniform setters, a function library inserted with its dependencies, or translation between shading languages.

[[O-2]] Which targets the glTF budget profiles are written for: a game engine, three.js and model-viewer on the web, Flutter's 3D renderer, AR viewers.

[[O-3]] Whether `learn` is a command that calls a language model with the user's key, or a maintainer's method for curating built-in rules.

[[O-4]] Plugins: declarative rules only, or WASM plugins as well, and when.

[[O-5]] External programs: found on PATH only, or downloaded and cached by tinker itself.

[[O-6]] Traces: Perfetto and Chrome traces first (what Flutter and Android emit), or Tracy first.

[[O-7]] Binary fixtures -- images, textures, models: plain git or Git LFS.

[[O-8]] The Flutter repaint audit relies on flags that exist in debug builds, while performance is measured in profile builds: which signals survive in profile mode.

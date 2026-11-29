# check

The linter family: what tinker finds in code and configuration that the established
linters do not, and how a finding becomes a rule, a fix and a test. It complements those
linters; it never re-implements one (D-002).

## Rules

Three tiers, from cheapest to write to most powerful:

1. **Pattern rules** -- YAML over tree-sitter syntax trees, matched with ast-grep's core
   library: a pattern, constraints, a message, an optional rewrite. Most rules mined from a
   bug are this, and an agent can write one with its fixtures in minutes. Languages are the
   tree-sitter grammars: Rust, Dart, TypeScript, Python, YAML, GLSL, WGSL and more.
2. **Rules in Rust** -- for what a pattern cannot say: flow within a function, counting,
   reading a second file.
3. **Invariants across files** -- declarative facts that must hold in several files at
   once, in several formats (JSON, YAML, TOML, plist, XML), addressed by path:
   - a host claimed for app links must agree across the iOS entitlements, the Android
     manifest and the web hosting configuration;
   - a shader's uniform layout must match the code that sets it;
   - every translation key used in code exists in every locale, and every key in a
     locale is used;
   - every icon name used in code exists in the icon font;
   - a change to a CI workflow comes with a change to the document that describes it.

   No single-language linter sees these, and they are where configuration breaks.

Semantic rules that need types are out of reach of tree-sitter: they belong to the
language's own analyzer (a Dart analyzer plugin, clippy, a TypeScript type-aware linter),
and tinker reads that analyzer's output instead (below).

### Project pattern rules

Set `rule_dirs` in `tinker.toml` to the workspace directories that hold your rule files.
Each `.yaml` or `.yml` file can hold one or more YAML documents. Rule IDs are unique
across the project and become the diagnostic codes.

```toml
[lint]
rule_dirs = ["rules"]
preview = true
```

A rule declares a language, a message and its provenance. Write a top-level `pattern`
for a simple ast-grep match or a `rule` object for a compound match. Use ast-grep's
`constraints` to refine metavariables. Omitted severity defaults to `warning`. The
accepted levels are `error`, `warning`, `info`, `hint` and `off`. Hints use informational
diagnostics. A YAML lint check skips the files configured as rule definitions.

Run `tinker rust lint check [PATH]...` to check selected files or the whole workspace.
The same commands exist under `dart`, `ts`, `python` and `yaml`. TypeScript and TSX rules
select their own grammar. Each checker joins `tinker check`. A direct check also accepts
`--preview`. Aggregate checks read the project setting. Rules default to preview and
`preview: false` marks a stable rule. The corresponding `lint rules` command lists both
active and inactive rules with their provenance and rewrite applicability.

A `fix` stores a proposed edit on the diagnostic. If a rule offers alternative fixes,
the diagnostic carries the first one. Rule authors may declare
`applicability: safe` for a behavior-preserving fix. An omitted applicability is
`unsafe`. These checks are read-only.

## Where rules come from

(D-016)

- **Real bugs.** A fix commit is the best source: the code before is the failing fixture,
  the code after is the passing one. Each rule records its provenance -- what broke, and
  where the fix is described -- so "why does this rule exist" has an answer.
- **Other linters.** Ideas from ESLint plugins, Ruff, Clippy and others, re-implemented
  for a language or format they do not cover. Ideas are free; code is ported only under a
  permissive licence (D-011).
- **Agents' mistakes.** What coding agents get wrong again and again, collected from their
  sessions and from review comments. A rule that catches it immediately, through the MCP
  server or a hook after every edit, corrects the agent in the same session.
- **`learn`.** A command that reads a repository's fix commits and review comments and
  proposes rules with fixtures for a person to accept. Whether it calls a language model
  with the user's key or stays a maintainer's method is open (O-3).

A proposed rule is run over a whole repository before it is enabled: a rule that fires on
nothing real is noise, and noise teaches people and agents to ignore the tool.

## Other linters' output

Pass a tool's report to `tinker check` with `--sarif FILE`, `--clippy-json FILE`
(`cargo clippy --message-format=json`), `--dart-machine FILE`
(`dart analyze --format=machine`), or `--actionlint-json FILE`
(`actionlint -format '{{json .}}'`). Each option can be repeated. The findings join
the diagnostics from native checks and use paths relative to the selected workspace.
Run a report producer from that workspace when its output contains relative paths.

## Baselines and changed files

Adopting a linter on an old repository fails without two things:

- `tinker check --baseline FILE` accepts the recorded findings by rule, file, and
  normalized-source fingerprint. `--update-baseline` records the current findings
  in that file, the path configured as `[check].baseline`, or `tinker-baseline.json`
  when no path was chosen. Use `--dry-run` to preview an update. A stale entry in the
  files being checked is reported.
- `tinker check --changed-from REF` checks paths changed since Git's merge base
  with the ref, including working-tree and untracked changes. An explicit path
  selection narrows that set. A scoped baseline update preserves entries from files
  outside the selection.

An aggregate check also honors a rule and file exception declared in
`tinker.toml`. It reports unused suppressions for the selected files.

```toml
[[check.suppressions]]
rule = "example/legacy-syntax"
path = "fixtures/legacy.yaml"
reason = "The migration still reads this format"
```

## Fixes

- A fix edits or replaces existing workspace files. Disjoint edits share a round.
  Conflicting fixes wait for fresh findings from the next round. The checker reads each
  round's provisional contents through `Ctx::read`. A cycle or ten rounds without
  convergence fails before the frontend writes.
- `check --fix` selects safe fixes. `--unsafe-fixes RULE` selects the named unsafe rule.
  Pass both options to select both kinds. `--diff` previews safe fixes by default.
  With `--unsafe-fixes`, it previews the selected rules.
- Previews keep the original report. Applied fixes report the findings that remain.
  Binary replacements show the before and after sizes and use atomic writes.
- `tinker_testkit::assert_fix_idempotent` applies a fixture's fix twice in one temporary
  workspace and checks that the second pass leaves its files unchanged.
- Formatting is not a fix: it is delegated to each language's formatter.

## New rules are previews

A new rule ships as a preview and is promoted once it has run quietly on real
repositories; promotion is a decision recorded in docs/decisions.md. A project opts into
previews explicitly.

## Testing a rule

- Fixtures: invalid code that must be found, valid code that must not, and for a fix, the
  expected result. Snapshot tests of the messages.
- The rule is seen failing: disable the match and watch the invalid fixture pass
  (AGENTS.md).
- Fixtures mined from a private repository are reduced to a minimal synthetic example
  before they enter this public one.

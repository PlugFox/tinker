# Vision

## What tinker is

A toolbox, not a product (D-001). One binary with many commands that check, generate,
convert and inspect -- each small, each useful on its own -- for the files a project carries
beside its source and for the programs it runs. `check`, the linter, is one family among
them (docs/check.md).

It is built for its maintainer and the maintainer's coding agents (D-005). It is open
source because there is no reason for it not to be; it is not sold, not promoted and not
published to crates.io. Anyone may use it; nobody is courted.

## What it covers

The domains where established tools stop (D-017):

- **shaders** -- typed uniform setters generated from a fragment shader, compilation for
  every target, portability and NaN hazards, render tests, static cost;
- **vector and raster images** -- SVG to Flutter `Path` code, renderer compatibility of an
  SVG, image budgets, formats and metadata, asset variants and store icons, lossless
  optimization, texture atlases in KTX2, badges;
- **3D models** -- where a glTF model spends its triangles, budgets per target, fixes
  through mesh simplification;
- **code beside code** -- regular expressions checked per flavour and for catastrophic
  backtracking, coverage reports merged across languages;
- **localization** -- ARB consistency, ICU messages, hard-coded strings, exchange with
  translators, pseudo-localization;
- **what runs** -- the widget, render and layer trees of a running Flutter app, a phone or
  a simulator, a profiler trace;
- **GitHub and Figma** -- workflows and actions, which are files, beside issues and design
  files, which are remote sources read through their APIs and where a fix is a proposal
  rather than an edit;
- **invariants across files** -- facts that must hold in several files at once, in several
  formats, which no single-language linter sees.

The full catalogue is docs/commands.md.

## What it is not

- **Not a replacement** (D-002). Formatters, type checkers and mainstream linters are run
  or read; their work is never redone. Replacing one of them is years of work per tool;
  filling the gaps between them is months.
- **Not a formatter.** Autoformatting is delegated to each language's own formatter;
  tinker's fixes are edits to what its own commands found.
- **Not an editor plugin**, for now. Results reach an editor through the CLI, the TUI and
  the agents; a language server is not planned until a command needs one.
- **Not a service.** Everything runs locally or on a CI runner; nothing is uploaded.

## Principles

- **Complement.** The first question for any command is whether a tool already does it.
  If one does, tinker runs it or reads its output, and adds what it lacks.
- **One definition per command** (D-009). The four frontends are derived from it, so they
  cannot drift apart, and adding a command is one file.
- **Agents are first-class users** (D-004). Every command has structured output, an MCP
  tool and a dry run; large results are files, images are images.
- **Port before inventing** (D-011). Most of what tinker needs exists somewhere under a
  permissive licence. Ported code keeps its notice and is checked against the tool it came
  from (docs/architecture.md, "Testing").
- **Budgets are decisions.** How many kilobytes an image may weigh, how many triangles a
  model may have, how many cycles a shader may cost -- tinker measures and checks; the
  numbers come from the project. Profiles ship sensible defaults.
- **Measured, not guessed.** A rule that fires on nothing real is noise; a check that never
  failed proves nothing (AGENTS.md).

## Where the rules come from

The rules of `check` and the hazards the domain commands look for come from three places
(D-016):

1. **real bugs** found in real code -- each rule carries the before and after of the fix
   that motivated it;
2. **the rules of other linters**, re-implemented where the idea applies to a language or
   format they do not cover, with licences respected;
3. **mistakes coding agents make repeatedly**, collected from their sessions and reviews.

docs/check.md describes how a finding becomes a rule.

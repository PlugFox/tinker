# Rules of an unattended card

A card on the board "AI" whose `## Rules` section says "The rules of `docs/unattended.md`
apply" runs under the rules below, as they stand at the commit its session starts from. The
card's own `## Rules` lines come after these and win over them. One file means a change of a
rule is one commit, not an edit of every queued card (#17).

## Before you start

- You cannot read GitHub from the session: everything the card depends on is quoted in it, in
  this file or in the docs it names. Read the card in full first, then AGENTS.md.
- Follow the style of the crate you touch: module docs, test names that read as sentences,
  `// Mutant (`name`): ...` comments at the mutated line.

## Mutants (D-022)

- Every acceptance item names a mutant: a value of the cfg key `mutant` that disables the
  mechanism the item is about, and the test that must then go red.
- Register each one in `xtask/mutants/<the card's number>.toml`, one `[[mutant]]` per mutant:
  `name`, `breaks`, `package`, and `test` (the full name of the test that goes red) or `cargo`
  (arguments to cargo); `platform` only when the check can go red on one platform alone. The
  module doc of `xtask/src/mutants.rs` has the details.
- Switch it on in the code with `cfg!(mutant = "<name>")` or `#[cfg(mutant = "<name>")]`. Never
  edit `Cargo.toml` for a mutant, except a `[target.'cfg(mutant = "<name>")'.dependencies]`
  table when what the mutant breaks is a dependency edge.
- Watch each go red: `cargo xtask mutants <name>`, or all of the card's with
  `cargo xtask mutants --issue <N>`. A mutant that breaks the build is broken, not red. The
  runner deletes a judged mutant's build, `target/mutants/<name>`; `--keep` keeps it for a rerun.
- Before you finish, `git grep -q "<name>" -- xtask` must find each one: the verdict checks it
  that way.

## Tests (D-021)

- The runner is cargo-nextest (`.config/nextest.toml`). Run the crates you touch, never the
  whole workspace -- CI runs it after landing, and the pre-release gate runs everything (D-023):
  - `cargo nextest run -p <crate>` -- the fast tier of a crate;
  - `cargo nextest run -p <crate> -E 'test(/<command>/)'` -- one command's tests while you
    iterate;
  - `cargo nextest run -p tinker --no-default-features --features <domain>` -- when you
    registered a command in the binary;
  - `cargo nextest run -p <crate> --run-ignored all` -- the slow tier, only when the card
    touches it; it needs the reference tools of `mise.gate.toml`.
- Doc tests of a crate: `cargo test -p <crate> --doc`.
- A new case of a command is a folder `tests/fixtures/<command path>/<case>/` with a `cmd` file
  and its inputs. Read every new or changed snapshot before you accept it
  (`cargo insta review`, or `cargo insta accept` once read).
- Tests work in temporary directories only. Never write into the checkout, the user's home or
  another repository.

## Before you finish

- `cargo fmt --all`
- `cargo clippy -p <each crate you touched> --all-targets -- -D warnings`
- `cargo xtask check-deps`
- `cargo xtask lint-fixtures`, when you added or changed a fixture or a snapshot
- the tests of the crates you touched, as above, and `cargo nextest run -p xtask` when you
  touched the xtask
- `cargo xtask mutants --issue <N>`: every mutant of the card goes red

## What you may change

- The docs are the agents' memory: when something they say stops being true, fix it in the same
  commit.
- `.github/`, `deny.toml`, `rust-toolchain.toml`, `mise.toml`, `mise.gate.toml` and the `[user]`
  entries of docs/decisions.md are protected: do not edit them unless the card says so.
- A new dependency only when the card names it, with its licence in the commit message and
  allowed by deny.toml (D-011). A heavy one -- C or C++, a GPU stack, a network client -- only in
  a crate of its own (D-019).
- Fixtures are synthetic or made for the purpose: paths under `/home/user`, `/Users/user` or
  `C:\Users\user`, e-mail addresses at `example.com`, nothing copied from a real project
  (AGENTS.md, D-021).

## Working in the checkout

- Change files with the Edit or Write tool rather than a heredoc into a file or an interpreter:
  Edit and Write are byte-exact and leave a reviewable diff.
- A command that may take more than a few minutes runs in the background; wait for its
  notification and read its output once. Never poll an output file in a sleep loop.
- Never run two cargo commands at once: the machine is low on memory.
- Run cargo only from the repository root, and never set `CARGO_TARGET_DIR`: a build below the
  root leaves a `target/` there.
- Never run `git worktree`, `git branch`, `git stash`, `git config` or `git update-ref` in this
  checkout itself, only in temporary repositories your tests create.
- Never kill a process by name; kill only the processes your test spawned.
- Commit with a message that starts with the card's number and says what is now true:
  `#36: an SVG becomes a CustomPainter`. One commit per numbered part of the card is welcome.

## What a Ready card contains

For whoever writes a card; only the user moves it to Ready.

- `Parent: #N.` and, quoted rather than linked, what the card relies on: the decisions word for
  word, the parts of the docs, the API of earlier cards as it is in the code.
- `## Scope`: what the card delivers, the files and crates it touches, and what it does not do.
- `## What to do`: the tests by their full names, each with what it asserts; each mutant with its
  name, what it breaks and the test that goes red.
- `## Rules`: "The rules of `docs/unattended.md` apply." and the card's own lines.
- `## Acceptance`: checkable items, each observable from outside the code, and `### Mutants`
  with a checkbox per mutant.
- The verdict bosun runs, which uses nothing beyond cargo and git, so it holds in any checkout:

  ````
  ```bosun
  verdict = '''git grep -q mutant_<a> -- xtask && git grep -q mutant_<b> -- xtask && cargo test -q -p <crate> --locked && cargo xtask check-deps'''
  verdict-timeout = "30m"
  ```
  ````

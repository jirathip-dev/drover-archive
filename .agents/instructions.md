# drover

A Rust CLI that runs a fleet of coding-agent lanes over an issue queue: spawn, review, gates and merge, with state in
an append-only event log. `README.md` says what is on staging today.

## Layout

- `crates/core`: the drover library and CLI (`src/cli.rs` the verbs); `crates/api`, `crates/server`: the page and
  `/api/v1`; `crates/serve/tests`: the test suite (one `suite` binary).
- `roles/`: role prompts, briefs and the usage doc's parts (`drover help --agent`).
- `web/`: the board (TypeScript); `docs/`: one page per area.

## Commands

- `cargo fmt` before each commit; `just gen` after a change to roles/, web/src or a brief.
- Targeted tests: `cargo test -p drover-serve --test suite -- <module>`; never the whole suite or `just check`
  in a lane: CI runs them.
- One cheap gate: `./.gatekeeper/run check --gate <id>`; `drover arch-check`, `drover skill-check`.

## Read next

- `.drover/rules.md`: the enforced "don't X" lines.
- `.drover/recipes.md`: what to edit, rerun and prove for a common change.
- `.drover/docs.md`: the docs you may trust.
- Skills: `shed skill ls`, then `shed skill read <name>`.

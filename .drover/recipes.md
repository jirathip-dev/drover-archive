### A new fleet.toml key

- Edit: the field on `Fleet` (or its table's struct) in crates/core/src/config.rs, its example in the right fleet.example.d/*.toml part, its section in docs/config/ (one file per area; docs/config.md is frozen).
- Rerun: `just gen` (fleet.example.toml is built from fleet.example.d/).
- Proof: a crates/serve/tests/ test that loads a config with the key through `ctx` and asserts what it changes; a bad value shows in crates/serve/tests/config_invalid.rs's banner path.
- Don't: hand-edit fleet.example.toml, or rename a key without a retired-key line (crates/serve/tests/retired_keys.rs).

### A new [limits] key

- Edit: the field on `Limits` in crates/core/src/config.rs, its line in `LIMIT_DOCS` (crates/core/src/config/limit_docs.rs), its example in fleet.example.d/60-limits.toml.
- Rerun: `just gen` (docs/config/limits.md and fleet.example.toml).
- Proof: crates/serve/tests/limits.rs (every key documented and shown by `config show`) plus a test of the behaviour it times, on the fake clock.
- Don't: hard-code the Duration in crates/core/src or read the clock outside crates/core/src/clock.rs.

### A new CLI verb

- Edit: its variant on `Cmd` in crates/core/src/cli.rs (clap's doc line is its `drover help` line) and the module that runs it under crates/core/src/; a state change logs an event.
- Rerun: `just gen` when it changes a brief or role prompt under roles/ (the brief goldens).
- Proof: a crates/serve/tests/<area>.rs test that calls `run(&c, &fake, &["<verb>", …])` and asserts the exit code and the logged event or output.
- Don't: print but through `stderr!`, spawn a process outside crates/core/src/runner.rs, or call git or gh from serve's request path.

### A new refusal code

- Edit: `refuse("CODE", "why")` (crates/core/src/gate.rs) where it is refused, and its doc roles/usage/30-refusals/<CODE>.md.
- Rerun: nothing to regenerate: crates/core/build.rs collects roles/usage/ into `drover help --agent`.
- Proof: a crates/serve/tests/ test that hits the real refusing path and asserts exit 3 and `REFUSED CODE`; crates/serve/tests/flow_shadow.rs checks a flow row's code has its doc.
- Don't: reuse a code for a different reason, or refuse without naming what fixes it.

### A new screen or block

- Edit: its builder in crates/api/src/serve/screens/<area>.rs (the route in `build_screen`, crates/api/src/serve/screens/mod.rs), its renderer in web/src/blocks.ts, its doc in docs/serve/screens.md; a mockup first under docs/design/<slug>/ when the issue asks for one.
- Rerun: `just types` (assets/types/api.d.ts), `just gen` (web/dist), `BLESS=1 cargo test -p drover-serve --test screen_fixtures` (fixtures/screens), then `just guard`.
- Proof: crates/serve/tests/screen_fixtures.rs and the 390 px UI gates (crates/serve/tests/ui/).
- Don't: build HTML in crates/api or crates/server, hand-copy a generated type, or retype a key of crates/serve/tests/golden/contract/v1/.

### A new event kind

- Edit: `Event::new(ts, fleet, issue, "kind", data)` where it happens (crates/core/src/events.rs), with `.passive()` or `.push()` set at that call; a kind that moves an issue gets its row in crates/core/flow/<flow>/<state>.toml; an alerting kind its line in roles/usage/80-events.md.
- Rerun: `just gen` (docs/flow.md, docs/workflow.md).
- Proof: a crates/serve/tests/ test that drives the real command or tick and asserts the logged event; crates/serve/tests/flow_table.rs for a new row.
- Don't: add a kind to crates/core/src/events/passive.rs or push.rs (frozen), or write the next-step line outside crate::promise::Say.

### A new job

- Edit: roles/jobs/<name>.toml (title, body, role, every, check), its line in roles/usage/34-jobs.md, docs/config/jobs.md; a new role's prompt in roles/<role>.md.
- Rerun: nothing to regenerate: crates/core/build.rs collects roles/jobs/; `just gen` only if a brief under roles/ changed.
- Proof: crates/serve/tests/jobs.rs or crates/serve/tests/drive_jobs.rs: a tick on the fake clock files the issue once and spawns its role.
- Don't: hard-code its schedule in Rust, or file a second open issue for the same title.

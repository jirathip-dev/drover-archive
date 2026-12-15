# Shapes, layouts and boundaries (#2943)

Drawn over staging `e269d004b`. S1 changes behaviour; S2 to S5 move text and code only.

## S1: the names-only baseline

### How the callers read, after

A PR that shortens `dispatch` touches `cli.rs` and nothing else. The baseline file is untouched:

```text
$ drover arch-check --base origin/integration
ok
```

A PR that touches `dispatch` and does not shorten it:

```text
crates/core/src/cli.rs:dispatch: touched, so it must shrink: 727 lines at the base, 727 now
```

A PR that brings `waiting.rs:waits` under 150 must delete its name in the same PR:

```text
crates/core/src/waiting.rs:waits: 148 lines, under its limit 150: delete it from .drover/arch-baseline.txt
```

In `arch.rs`, the ratchet reads the base instead of the recorded number:

```rust
let listed = Allowed::parse(&base_text);
let grew = |key: &SizeKey| since.and_then(|rev| base_len(r, rev, key)).filter(|&b| n >= b);
match (listed.has(&key), n > max) {
    (true, true) => if let Some(b) = grew(&key).filter(|_| touched) { bad.push(must_shrink(&key, b, n)) },
    (true, false) => bad.push(stale(&key, max, n)),
    (false, true) => bad.push(over(&key, max, n)),
    (false, false) => {}
}
```

### Shapes

```rust
/// A file, or a function in a file: what a `[[size]]` rule measures.
enum SizeKey {
    File(String),
    Fn { file: String, name: String },
}

/// `.drover/arch-baseline.txt`: the names allowed over their limit, and the layer crossings allowed.
struct Allowed {
    sizes: BTreeSet<SizeKey>,
    crossings: BTreeSet<String>,
}

impl Allowed {
    /// Each line's first field is the name (a `path` or `path:fn`); a line holding ` -> ` is a crossing; a
    /// trailing number from the old format is ignored.
    fn parse(text: &str) -> Allowed;
    fn has(&self, key: &SizeKey) -> bool;
    /// One name per line, sorted: what `--write-baseline` writes.
    fn render(&self) -> String;
}

/// The key's length at `rev`: `git show <rev>:<file>`, measured by today's `fns`. None: absent at `rev`.
fn base_len(r: &dyn Runner, rev: &str, key: &SizeKey) -> Option<usize>;
```

The file, after:

```text
crates/api/src/serve.rs
crates/api/src/serve.rs:cards
crates/api/src/serve.rs:queue_tab
crates/core/src/cli.rs:dispatch
…
```

### A listed name, per PR

```mermaid
stateDiagram-v2
    [*] --> listed: in the baseline
    listed --> listed: diff does not touch it (any length passes)
    listed --> refused: touched, and not shorter than at the base
    listed --> listed: touched and shorter, still over its limit
    listed --> stale: under its limit at the head
    stale --> refused: name still in the file
    stale --> [*]: the same PR deletes the name
    refused --> [*]: arch-check exits 1
    state unlisted {
        [*] --> over: over its limit
        over --> refusedNew: never baselined (the file is frozen)
    }
```

No path adds a name: `frozen` refuses an added line, and `--write-baseline` is for a repo's first setup.

## S2: pipelines

| file | from today | what |
|---|---|---|
| `pipelines/mod.rs` | the `mod` lines, `home`, `cache_root`, `tree`, `paths`, `label`, `host_for` | the folder's face; re-exports what callers use today |
| `pipelines/want.rs` | `resolve`, `Want`, `Wanted`, `reuses`, `row`, `reuse`, `want`, `give_parts`, `run_now` | asking for a run, reusing result rows |
| `pipelines/verdict.rs` | `reds`, `Verdict`, `verdict`, `tiers`, `not_green` | reading an ended run |
| `pipelines/run/mod.rs` | `run`, `resolved`, `start`, `report`, `last_why`, `expand`, `what`, `write_log`, `each`, `parts`, the consts | the run loop and its report |
| `pipelines/run/end.rs` | `End`, `last_end`, `first_red`, `red_since`, `settled`, `step_end`, `skip`, `failed`, `red_list`, `reds` | how a step and a run end |
| `pipelines/run/step.rs` | `step`, `scope_skip`, `step_verdict`, `decide`, `record`, `infra`, `reuse_chain`, `changed_paths`, `base_tree`, `no_host` | one step: reuse, run, judge, record |
| `pipelines/run/exec.rs` | `exec`, `local`, `placed`, `wait_for`, `placed_exit`, `part_script`, `limit`, `ended`, `low_disk` | where and how a part runs |
| `pipelines/run/flaky.rs` | `flaky_rerun`, `flaky_prefix` | the flaky rerun |
| `pipelines/run/secrets.rs` | `untrusted`, `no_secrets`, `secrets`, `secrets_file`, `names_set`, `scrub`, `holds_secret` | secrets never reach an untrusted run |
| `pipelines/run/approve.rs` | `ask`, `approve_cmd` | an `approve` step's card |
| `pipelines/kept.rs` (exists) | gains `files`, `keep`, `restore`, `copy_kept` | kept files, one place |

## S3: the local check

| file | from today | what |
|---|---|---|
| `forge/checks/mod.rs` | `Check`, `time`, `entry`, `log_path`, `deciding`, `of_run`, `get`, `rows`, `rollup`, `slot_wait`, `queue`, `rerun` | a head's check row and how `drover pr` shows it |
| `forge/checks/gate.rs` | `pr_at`, `issue_at`, `note`, `expand`, `gate_sh`, `Leg`, `GateMeta`, `gate_meta`, `gate`, `pass`, `run` | the gate script and running it |
| `forge/checks/lines.rs` | `full_findings`, `tail`, `lines`, `daily_note` | what a fix round and a sweep quote |

## S4: the database

| file | from today | what |
|---|---|---|
| `db/mod.rs` | `file`, `Memory`, `Scratch`, `pool`, `with`, `Tuning`, `tune`, `tuned`, `open`; the `mod` lines and re-exports | open a connection |
| `db/schema.rs` | `SCHEMA`, `LANE_COLUMNS`, `LANE_KEYS`, `CHECKS_TO_RUNS`, `RESULTS`, `upgrade`, `lanes_to_5`, `add_columns`, `offload_all` | the schema and its version ladder |
| `db/project.rs` | `insert`, `log`, `project`, `lane`, `pulse`, `pulses_in`, `project_ask`, `done`, `numbered`, `projected`, `rebuild_in`, `rebuild` | events into tables |
| `db/query.rs` | `lanes`, `lanes_sql`, `view_sql`, `RECENT`, `SHOWN`, `SHUT`, `floor`, `shown`, `scoped`, `issues`, the `fleet_*` reads, `state_done`, `endings`, `asks_since`, `since`, `asks`, `events`, `issue_rows`, `issue` | the reads |
| `db/archive.rs` | `BATCH`, `batches`, `compact`, `checkpoint`, `wal_size`, `zstd_append`, `archived`, `last`, `append`, `archive_events`, `append_all`, `append_if`, `ask`, `rename_fleet` | appends, compaction, WAL, archive |
| `db/store.rs` | `changed`, `ROWS`, `rows`, `CLAIM`, `claim`, `processed`, `view_put`, `view_prune`, `view`, `tracker`, `get`, `stamp`, `version`, `last_seq`, `put`, `list`, `try_list`, `store`, `store_now`, `replace` | view rows and keyed values |
| `db/lease.rs` | `Lease`, `host`, `leases`, `LEASE`, `lease`, `take`, `renew`, `release`, `retire` | leases |
| `db/legacy.rs` | `CLEAN`, `legacy`, `LIVE`, `live`, `import`, `migrate` | the event-file import |

The tests module stays with the code it tests (`db/mod.rs`'s, or split by the functions each test calls).
A helper the tables put in one file but another file also needs goes in the file that owns its concept; the
boundaries below hold, not the exact rows.

## Who may call whom

| module | may call | may not | held by |
|---|---|---|---|
| code outside a folder (`crate::…`) | the folder's `mod.rs` face: `db::take`, `checks::pass`, `pipelines::want` exactly as today | a submodule by path | the compiler: submodules are private `mod`, the face is `pub use` |
| a submodule | its siblings through `super::`, the rest of the crate | — | — |
| `db/*` | `rusqlite`, `crate::events` types, `crate::search` (the ladder) | anything that spawns a process | the `[[layer]]` rules and the runner ban, as today |
| `pipelines/run/*` | `pipelines::{checkout, place, runs, spec, trust, kept, want, verdict}`, `forge::git`, the runner | `forge::checks` | as today: no new edge |
| `forge/checks/*` | `pipelines::*` faces, `forge::{git, local}` | `pipelines::run`'s submodules | the compiler |

No module gains an edge it lacks today; each split only draws today's edges inside one folder.

## S5: the usage events, after

`roles/usage/80-events/` is joined by `crates/core/build.rs` as `30-refusals/` is (sorted names, no separator):

```text
roles/usage/80-events/00-head.md           ## Events, a blank line
roles/usage/80-events/check-stall.md       - `stall` (`drover check`): …
roles/usage/80-events/check-lane-dead.md   - `lane-dead` (`drover check`): …
roles/usage/80-events/drive-starts-down.md - `starts-down` (drive, #1997): …
roles/usage/80-events/merge-evidence-missing.md
roles/usage/80-events/mirror-diverged.md
roles/usage/80-events/pipeline-failed.md
…
roles/usage/80-events/zz-notify.md         Notifiers get one plain line, …; a fleet's own `[[fleet.<name>.notify]]` …
roles/usage/85-owner-only.md               ## Owner-only, then today's line
```

A new event is one new file. `docs/releases/`: one file per today's `##` section (`mode.md`, `github.md`,
`local.md`, `local-parts.md` for the #2453 to #2738 paragraphs, `mirror.md`, `publish.md`, `self-update.md`,
`manual.md`, `watch.md`, `cut.md`), under `docs/releases.md`: its title and "Each section is a file in
docs/releases/.", as `docs/serve.md` reads.

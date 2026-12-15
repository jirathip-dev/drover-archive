# ADR: hotspots week of 2026-12-07 (#2943)

## Summary

Decision: the size baseline stops holding line counts: it lists only the names of the files and functions allowed over their limit, and "a touched one must shrink" is checked against its real size before the change, so a normal PR never edits that file again. The demo screen fixture becomes generated output (regenerated, never hand-merged). The release doc and the events part of the agents' usage doc each become a folder of small files. The four busy code files (the pipeline step runner, the pipelines module, the local check, the state database) are each split into one file per concern by a pure move. Each split re-points, in its own PR, every rule that names the old path (bans, the perf gate's paths, the gatekeeper baselines, doc links).
Slices: S1 the names-only baseline; S2 the pipelines split; S3 the local-check split; S4 the database split; S5 the docs, usage and fixture conversions. Each is one PR; S2 to S4 are moves with no behaviour change.
Open questions: none.

Status: proposed 2026-12-15 (architect lane), revised per q6682: rules re-pointed. Read on staging `e269d004b`. Read `README.md` first.

## Question

Eight files passed the bar (18 of 365 merged PRs in 14 days). For each: why do PRs share it, and what layout stops
them sharing it? They fall in three classes:

| file | PRs | class | why PRs share it |
|---|---|---|---|
| `.drover/arch-baseline.txt` | 36 | central list | the shrink rule (#1650) makes every PR that touches an over-limit file or function lower its number here |
| `crates/core/src/pipelines/run.rs` | 34 | code, many concerns | one file runs a step, places it, retries flakes, guards secrets and keeps files |
| `crates/core/src/forge/checks.rs` | 30 | code, many concerns | the check's rows, its gate script and its fix-round lines in one file |
| `fixtures/screens/workflow.demo.json` | 23 | generated | written by the screen-fixtures test under `BLESS=1`; every flow-table change changes it |
| `docs/releases.md` | 22 | doc | one 495-line page for release modes, the local CI's parts, mirrors, self-update and `drover release` |
| `crates/core/src/pipelines/mod.rs` | 21 | code, many concerns | asking for a run and reading its verdict, beside the paths helpers |
| `crates/core/src/db.rs` | 20 | code, many concerns | open, schema ladder, projection, queries, archive, view store, leases and legacy import in 1,585 lines |
| `roles/usage/80-events.md` | 18 | doc | 18 lines, one of them 2,262 characters listing every `drover check` event |

## Options

### The baseline

1. **One file per source file** (`.drover/arch-baseline/crates/core/src/cli.rs.txt`). PRs on different files stop
   sharing, but `cli.rs` alone had 29 entry edits in the window (its file entry and `dispatch`): that one file
   would be next week's row.
2. **One file per entry.** `cli.rs:dispatch` alone had 15 edits: on the bar, and still one shared line.
3. **List it `shared`.** Hides it; every PR still edits it.
4. **Names only; the shrink rule reads the base (chosen).** The number in each entry only repeats what git already
   knows: the file's or function's length at the PR's base. `arch-check --base <rev>` reads that length from
   `git show <rev>:<file>` and the same function finder it uses today. The baseline keeps only the names that may be
   over their limit. A PR edits it only to delete a name once its file or function is back under the limit.
   Root cause, fewer lines, no new folder.

### The code files

1. **`shared`.** These files are not shared by nature; they are four or five concerns each.
2. **Split by concern, outside callers unchanged (chosen).** Each file becomes a folder of private modules,
   re-exported from its `mod.rs`, so `db::take` or `checks::pass` stays the only path. A PR on flaky reruns no
   longer touches the file a PR on placement does.
3. **Split and migrate every caller to the new paths.** `db::` alone has about 250 call sites; that touches
   dozens of files for no gain, and every open PR then needs an update round.

### The fixture

1. **Generated (chosen).** It already is: `screen_fixtures` writes the whole `fixtures/screens/` folder under
   `BLESS=1`. `scripts/gen.sh` runs it; arch.toml lists the folder under `generated`.
2. **Drop the workflow fixture.** It is the statechart screen's only fixture; `served` in the test requires it.

### The docs

1. **A folder of sections (chosen).** The pattern of `docs/serve/`, `docs/lanes/`, `roles/usage/30-refusals/`:
   the old path becomes a one-line index (`docs/releases.md`) or a folder (`80-events/`), frozen.

## Decision

- **S1, the baseline.** `.drover/arch-baseline.txt` holds one name per line (`crates/core/src/cli.rs`,
  `crates/core/src/cli.rs:dispatch`, a crossing `a -> layer` as today). With `--base`, a listed name whose file the
  diff touches (a function: a changed line inside it) fails unless it is now shorter than at the base. A name not
  over its limit at the head fails as stale ("delete it"), so the list only shrinks. A name not listed and over its
  limit fails, as today. Without `--base`, a listed name passes at any length: only a PR can grow a file, and every
  PR runs with `--base`. `--write-baseline` writes names only. The reader takes each line's first field as the name, so
  a repo's old file (`<name> <lines>`) keeps working until it writes it again. The file is frozen: a line may be deleted,
  never added. Shapes and the statechart: `shapes.md`.
- **S2, pipelines.** `pipelines/run.rs` becomes `pipelines/run/` (`mod.rs`, `end.rs`, `step.rs`, `exec.rs`,
  `flaky.rs`, `secrets.rs`, `approve.rs`); its kept-file helpers move into the existing `pipelines/kept.rs`.
  `pipelines/mod.rs` keeps its `mod` lines and the paths helpers; asking for a run moves to `pipelines/want.rs`,
  reading its verdict to `pipelines/verdict.rs`.
- **S3, the local check.** `forge/checks.rs` becomes `forge/checks/` (`mod.rs`: the `Check` row and its rollup;
  `gate.rs`: the gate script, `Leg`, `pass`, `run`; `lines.rs`: the fix-round lines and log tails).
- **S4, the database.** `db.rs` becomes `db/` (`mod.rs`: open, pool, tuning; `schema.rs`: the schema and the
  version ladder; `project.rs`: events into tables; `query.rs`: the read queries; `archive.rs`: compaction, WAL,
  archived events; `store.rs`: the view and key-value rows; `lease.rs`; `legacy.rs`: import and `migrate`).
- **S5, docs, usage and fixture.** `docs/releases.md` becomes a one-line index over `docs/releases/*.md`, one file
  per section. `roles/usage/80-events.md` becomes `roles/usage/80-events/`: `00-head.md`, then one list line per
  event in its own file, named `<emitter>-<event>.md` so they sort by emitter, and `zz-notify.md`; the Owner-only
  line moves to `roles/usage/85-owner-only.md`. `scripts/gen.sh` blesses the screen fixtures; arch.toml lists
  them `generated`.
- **S2 to S4 are pure moves**, queued `--refactor`: no behaviour change, tests only renamed or moved, every public
  path the same. A lane whose file integration changed under it takes integration's file and repeats the move,
  never hand-merges. Module layout and who may call whom: `shapes.md`.

## Consequences

- A PR that touches `cli.rs:dispatch` still has to shrink it, but no longer edits a shared file to say so. The
  baseline changes only when a name leaves it. Today's 18 lines lose their numbers in S1's PR.
- The shrink is measured against the base's real length, not a recorded number that could carry slack: a
  function the baseline lists at 420 but that is 410 long must now go to 409, not 419. Stricter by the slack only.
- `docs/arch-check.md` and the `setup` hygiene message change with S1; `crates/serve/tests/arch_check.rs` and
  `timer.rs` follow. A fleet repo's own baseline keeps working (the number is ignored) until its next
  `--write-baseline`.
- The usage doc's events text is reworded into one list line per event (each names its emitter), so the brief
  goldens change: `just gen`, never by hand.
- The screen fixtures are regenerated by `just gen`; a PR that changes a screen commits gen's output, and an
  update round reruns gen instead of merging JSON.
- S2 to S4 each cost every open PR on their file one update round. Queue them after the PRs open on those files
  today land, or accept the rounds; they touch disjoint files, so they may run in parallel.
- `src/` net: S1 about −10 (the number bookkeeping goes, a base read comes); S2 to S4 about +60 each (module and
  `use` lines); S5 none.
- Each new `mod.rs` gets a size rule so it cannot grow back into the old file.
- No rule keeps naming a path that is gone: each split's PR re-points the rules below and proves it with
  `rg -n '<old path>' .drover .gatekeeper docs roles` printing nothing (exit 1). A ban whose `paths` named a gone
  file would silently stop guarding; an `except` naming one would refuse the moved code.

## Rules re-pointed (owner, q6682)

Every rule that names a split file moves with the split, in the same PR. Read on staging `e269d004b`; the impl
lane runs `rg` again at its base and re-points any rule added since.

| slice | file | line today | after |
|---|---|---|---|
| S2 | `.drover/arch.toml` `runs::start(` ban (#2458) | `except = ["crates/core/src/pipelines/mod.rs"]` | `except = ["crates/core/src/pipelines/want.rs"]` (`run_now` moves there) |
| S4 | `.drover/arch.toml` `Shas` ban (#1121) | `paths = [… "crates/core/src/db.rs"]` | `… "crates/core/src/db/**"` |
| S4 | `.drover/arch.toml` `lane_view` ban (#1309) | `except = [… "crates/core/src/db.rs"]` | `… "crates/core/src/db/**"` |
| S4 | `.drover/arch.toml` `check_results` ban (#2444) | `except = [… "crates/core/src/db.rs"]` | `… "crates/core/src/db/**"` |
| S4 | `.drover/arch.toml` `pipeline_steps` ban (#2459) | `except = [… "crates/core/src/db.rs"]` | `… "crates/core/src/db/**"` |
| S4 | `.gatekeeper/gates/perf-pr.toml` `paths` | `"crates/core/src/db.rs"` | `"crates/core/src/db/**"` |
| S4 | `.gatekeeper/baseline/rust-complexity.txt` | `crates/core/src/db.rs: fn project_ask: over 60 lines` | `crates/core/src/db/project.rs: fn project_ask: over 60 lines` |
| S4 | `.gatekeeper/baseline/rust-dead-code.txt` | `crates/core/src/db.rs: pub fn archive_events: …`, `… rename_fleet: …` | `crates/core/src/db/archive.rs: …` (both) |
| S4 | `.gatekeeper/baseline/rust-dead-code.txt` | `crates/core/src/db.rs: pub fn store_now: …`, `… try_list: …` | `crates/core/src/db/store.rs: …` (both) |
| S5 | `.drover/recipes.md` events recipe | `its line in roles/usage/80-events.md` | `its own file in roles/usage/80-events/ (<emitter>-<event>.md)` |
| S5 | `.drover/recipes.md` screens recipe | `BLESS=1 cargo test -p drover-serve --test screen_fixtures (fixtures/screens)` | `just gen (fixtures/screens)` |
| S5 | `docs/setup.md:61`, `docs/lanes/spawn.md:116` | `releases.md#a-manual-install` | `releases/manual.md` |

`db/**` keeps each ban's scope what it is today (the whole old file); a ban narrower than the folder is a later
issue's call, not a move's. The bans on `pipelines/**` and `forge/**` (`CARGO_TARGET_DIR`, `"clean"`,
`--match-head-commit`) already cover the new folders and do not change; no rule names `pipelines/run.rs` or
`forge/checks.rs`, and `.drover/arch-baseline.txt` lists none of the four code files. The `rg` proof in each PR
body is the check that the table is complete.

## The `.drover/arch.toml` lines

S1 adds to `frozen` (lines may only be deleted):

```toml
frozen = [
    # … today's entries …
    ".drover/arch-baseline.txt",
]
```

S2, S3 and S4 each add their own size rule, in the PR that makes the folder:

```toml
[[size]]
paths = ["crates/core/src/pipelines/mod.rs"]
max_file_lines = 200

[[size]]
paths = ["crates/core/src/pipelines/run/mod.rs"]
max_file_lines = 400

[[size]]
paths = ["crates/core/src/forge/checks/mod.rs"]
max_file_lines = 300

[[size]]
paths = ["crates/core/src/db/mod.rs"]
max_file_lines = 400
```

S5 adds:

```toml
frozen = [
    # … today's entries …
    "docs/releases.md",
    "roles/usage/80-events.md",
]
generated = [
    # … today's entries …
    "fixtures/screens/**/*.demo.json",
]

[[collect]]
dir = "docs/releases"
glob = "*.md"

[[collect]]
dir = "roles/usage/80-events"
glob = "*.md"
```

and to `scripts/gen.sh`, after the two `BLESS=1` lines (`generate` stays `sh scripts/arch-gen.sh`; `local/gen`
runs `scripts/gen.sh`, as for the brief goldens):

```sh
BLESS=1 run_test -p drover-serve --test suite -E 'test(/^screen_fixtures::every_served_screen/)'
```

S2 and S4 also change these existing `[[ban]]` lines in place (whole entries, `reason` unchanged):

```toml
[[ban]]
pattern = "runs::start("
paths = ["crates/*/src/**"]
except = ["crates/core/src/pipelines/want.rs"]

[[ban]]
pattern = "Shas"
paths = ["crates/core/src/gate.rs", "crates/core/src/events.rs", "crates/core/src/db/**"]

[[ban]]
pattern = "lane_view"
paths = ["crates/*/src/**"]
except = ["crates/core/src/link/**", "crates/core/src/db/**"]

[[ban]]
pattern = "check_results"
paths = ["crates/*/src/**"]
except = ["crates/core/src/pipelines/results.rs", "crates/core/src/db/**"]

[[ban]]
pattern = "pipeline_steps"
paths = ["crates/*/src/**"]
except = ["crates/core/src/pipelines/runs.rs", "crates/core/src/pipelines/stats.rs", "crates/core/src/db/**"]
```

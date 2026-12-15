# hotspots week of 2026-12-07 (#2943)

## Summary

Decision: the size baseline stops holding line counts: it lists only the names of the files and functions allowed over their limit, and "a touched one must shrink" is checked against its real size before the change, so a normal PR never edits that file again. The demo screen fixture becomes generated output (regenerated, never hand-merged). The release doc and the events part of the agents' usage doc each become a folder of small files. The four busy code files (the pipeline step runner, the pipelines module, the local check, the state database) are each split into one file per concern by a pure move. Each split re-points, in its own PR, every rule that names the old path (bans, the perf gate's paths, the gatekeeper baselines, doc links).
Slices: S1 the names-only baseline; S2 the pipelines split; S3 the local-check split; S4 the database split; S5 the docs, usage and fixture conversions. Each is one PR; S2 to S4 are moves with no behaviour change.
Open questions: none.

## The folder

| file | what |
|---|---|
| [adr.md](adr.md) | the question, the options, the decision, its consequences, the `.drover/arch.toml` lines |
| [shapes.md](shapes.md) | S1's shapes, callers and statechart; each split's file table; who may call whom; S5's layouts |

## The report, file by file

| file | PRs | answer | slice |
|---|---|---|---|
| `.drover/arch-baseline.txt` | 36 | names only, the shrink measured at the base; frozen | S1 |
| `crates/core/src/pipelines/run.rs` | 34 | `pipelines/run/`: loop, end, step, exec, flaky, secrets, approve | S2 |
| `crates/core/src/pipelines/mod.rs` | 21 | `want.rs` and `verdict.rs` move out | S2 |
| `crates/core/src/forge/checks.rs` | 30 | `forge/checks/`: row, gate, lines | S3 |
| `crates/core/src/db.rs` | 20 | `db/`: open, schema, project, query, archive, store, lease, legacy | S4 |
| `docs/releases.md` | 22 | one-line index over `docs/releases/*.md`; frozen, collected | S5 |
| `roles/usage/80-events.md` | 18 | `roles/usage/80-events/`, one file per event; frozen, collected | S5 |
| `fixtures/screens/workflow.demo.json` | 23 | `generated` (the folder), blessed by `scripts/gen.sh` | S5 |

## Why the baseline is not a folder

Its 36 PRs each lowered a number. Of the entry edits in December, 29 were `cli.rs` and `cli.rs:dispatch`, which
are one file in any per-file or per-entry layout, so a folder would put a baseline file on next week's list. The
number repeats what git knows (the length at the PR's base), so S1 drops it: the file changes only when a name
leaves it.

## Rules that name a moved path

Each split re-points them in its own PR (owner, q6682): the `runs::start(` exception becomes `pipelines/want.rs`;
the `Shas`, `lane_view`, `check_results` and `pipeline_steps` bans and `perf-pr`'s paths name `db/**`; the
`rust-complexity` and `rust-dead-code` baseline lines name the `db/` file their function lands in. The full table
is in [adr.md](adr.md#rules-re-pointed-owner-q6682).

## Order

The slices touch disjoint files and may run in parallel. S1 first is best: S2 to S4 then add no baseline line
(none of their files is listed). S2 to S4 are queued `--refactor`; each costs the PRs open on its file one update
round.

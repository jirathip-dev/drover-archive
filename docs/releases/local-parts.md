## Local releases: how a part runs

#2453: a step is red only with proof it ran in its run's own checkout: `pipelines::checkout` makes, verifies (`HEAD`'s
tree is the run's tree) and removes it, and `pipelines::place` checks it before the command and after any result. A
checkout that cannot be made (a stale lock first gets a fresh folder), one gone or changed under a step, no heavy
slot, or a step's first timeout on its tree is an infra try: the run is queued again, with no failed step, no red
check and no fix round. A second timeout of that step is red, `timed out twice`. After `[limits] check_infra_tries`
(3) the run is `held` and `checks-down` is pushed once per fleet, place and episode (`checks-up` ends it); a held run is
queued again on a new drover build, a rerun (`drover forge rerun`), after `start_hold_hours`, or, held on a gate
killed at its load-scaled budget, after `ci_start_minutes`; `drover waiting` names the hold. A local check's
`held` and `error` roll up as pending with their reason (`drover pr` names it), never as a failed check; `error`
goes to the fleet's orchestrator once, then one pushed owner card (`check-error`).

#2456: a check or pipeline run is parts, and a part that passed on a tree is a result row (`check_results`: fleet,
tree, the merge base's tree for a gate, the part's sha256 of name and command, platform). The next ask at that tree
reuses it: the step is `reused`, its log one line naming the run that passed it, and a run whose parts all have a row
ends `success` as it is queued, with nothing started. Only a pass is a row: a red part, an infra try, a step with
`secrets` or `approve`, a step with `reuse = false` and a gate gatekeeper lists as `cache = false` never are. The
built-in check is a set (each `done_checks` entry, fast, then `local_check` or one part per gatekeeper gate; a red part
ends its tier, the others in it still run); a pipeline file's steps are a chain, reused whole or not at all, so a
release (its sign step holds secrets) builds again at a tree it built. A step may say `fast = true` (the fast tier)
or `reuse = false`. A row older than `[limits] result_max_age_days` (14) is not reused and is deleted. A schedule's or
a run card's run reuses nothing. `drover pr` and `drover pipeline show` print the tiers (`fast 4/4 · full 11/19 (3
reused)`) and each part that is not green; #2457: the rollup marks each fast part `"tier": "fast"`, and a PR's
review starts once those are green while the full tier still runs; `drover forge rerun` runs the parts with no row, `--all` forgets the tree's
rows first. A part sent through runners is a row for its tag's platform; one the main host ran in its stead never is.

#2685: a pipeline file and each of its steps may say `paths = ["glob", …]` and `paths_ignore = ["glob", …]` (`**`
any path, `*` anything but `/`, `?` one char; relative to the repo's root). A file concerns them when a `paths` glob
matches it (no `paths`: any file) and no `paths_ignore` glob does. The changed files are counted from a head's merge
base with the integration branch, or from the pipeline's last run that ran on a merge's or tag's line (else the
branch's head before the merge). A head, merge or tag none of whose changed files concerns the pipeline records a run
`skipped (paths)` (`pipeline runs`, `pipeline ls`): no step runs and no alert fires. A step none of whose changed files
concerns it is `skipped (paths)`, its log says so, and the run's state comes from its other steps. A step with a
filter is a result row keyed by its inputs (the sha256 of the files it concerns at the run's sha, with its command),
not the whole tree: a green row for the same inputs reuses it even inside a chain, and `pipeline stats` counts it as
reused. A `schedule` or `card` run ignores every filter and runs in full. A bad glob is `pipeline-invalid`, and the
`check` file takes `paths` only on its steps (it is a PR's CI). For example, Rust and web legs that skip each other's
merges:

```toml
on = ["merge"]
paths = ["crates/**", "web/**", "Cargo.*"]
paths_ignore = ["**/*.md"]

[[step]]
name = "clippy"
run = "cargo clippy --workspace"
paths = ["crates/**", "Cargo.*"]

[[step]]
name = "web"
run = "pnpm -C web test"
paths = ["web/**"]
```

#2507: a gate part the main host runs passes gatekeeper `--results <state dir>/checks/results/<fleet>`, so CI keeps
its own gate records and never takes the answers a lane's `check --gate` left in the host's; a lane's line names no
folder, and a part sent through runners keeps that machine's default.

#2460: a reviewer reads the head's parts in `drover pr` and never reruns them. A command it must run itself (a
`Repro: run` or `Perf:` block's) goes through `drover forge run <fleet> <sha> -- <cmd>`: one part, `plan::adhoc`, run
by Pipelines in its own checkout of `sha` through `pipelines::place`, never in the reviewer's worktree. It prints the
exit code and the log's path, and exits with that code (`75` when it did not run to an end: an infra try, a hold, or
another process running it). Its pass is a result row, so the same command at the same tree is answered from it; a
red run is never kept and the next ask runs it again. The verdict quotes those logs.

#2454: with `[fleet.<n>] check_on` (or a step's `on`) a part runs through `runners run --tag <on>` on a build
machine, and the main host runs it only when runners sends it back (`docs/config/check-on.md`): `75` at once, `64`,
`78` and `79` with `checks-down` for the tag. Its log names the machine (`# ran on air`), or why the main host ran it
(`# ran on the Mini: <why>`); its exit code, log and kept files land where a main-host run's do. A `65` (the tree's
own `.runners/needs.toml` refused) is red; a `69` (a need no machine meets) is one `checks-down` card and an infra
try; a `76` (lost) is an infra try. Away, a part holds no heavy slot of the main host; there it runs `runners run
--local` in one. The ssh path to another drover host is gone: a step's `needs` pick the main host or wait (or skip,
`optional`).

#2504: a run that builds on the main host (a `heavy` part not sent away) holds one slot from its first part to its
last: `<cache>/<fleet>/slot-<n>/co`, a working copy of the forge with its build folder inside (`co/target`), no
variable naming a build folder. It takes the free slot its line (the PR's branch) used last, else the one used most
recently, else a new one while the fleet has fewer than `check_slots` (3); with none free, or under `min_free_gb`, the
run stays `queued`, never an infra try. Git moves the slot to the run's tree (`checkout --force --detach`), then
everything the last run left goes but cargo's profile folders. A new slot is cloned copy-on-write from the newest
idle one, its sources then made newer than the clone. A step's log says it under its first line: `# drover slot <n>:
warm from <line> at <sha>`, `new, cloned from slot <m>`, `new, empty` or `cold (<why>)`. A red part on a slot, warm or
cold, whose log has a cache sign (rustc's "can't find crate" family, E0514 included, an internal compiler error, an
sccache error) is no red: the slot is deleted (`slot-dropped`) and the run queued again cold, an empty new slot with
`RUSTC_WRAPPER` empty, as an infra try; one still showing the sign after `check_infra_tries` is held, `checks-down`,
never red (#3261). #3185: before each part, a slot whose checkout lost or changed a tracked file is
checked out again at the run's sha (`slot-repaired`); one still not its tree is dropped and the run queued again cold.
A run whose every red part is a gatekeeper gate that exited 2 (its config or usage exit: no gate ran) is an infra try,
never red, so it never counts toward STUCK. A timeout in a slot's first run never counts toward "timed out twice". `forge rerun` and
`pipeline rerun` start cold. A run with a `secrets` or `approve` part (a release), with no `heavy` part, or whose parts
all run away takes no slot: a checkout of its own, made and removed by the run; a release's builds with
`RUSTC_WRAPPER` empty, from its sources alone. Housekeeping deletes an idle slot made over
`pipeline_cache_max_age_days` (14) ago, and the old per-pipeline keys and build-folder slots (no `co/`).

#2713: drover trusts its own checkouts for mise. Every part the main host runs (a check's, a pipeline step's, a
`forge run`'s) gets `MISE_TRUSTED_CONFIG_PATHS` set to its checkout's parent (the slot folder, or the state root a
checkout of its own sits in), ahead of any value the env already had; the user's mise config is never changed. A red
part whose log carries mise's refusal (`... is not trusted`) is an infra try, never red and never a fix round.

#2725: a red part whose log says the disk is full (`No space left on device`, `os error 28`), or that ends while `/`
has under `min_free_gb` free, is an infra try too; the run is queued again and waits for disk before it starts, and
that wait shows in `drover pr` and `drover waiting`. No infra part leaves a result row, so `forge rerun` runs it again.

#3008: a red part whose log shows its build killed by a signal (`Terminated: 15`, `signal: 15`, `Killed: 9`) is an
infra try as well, retried under `check_infra_tries`; and `drover check`'s serve cleanup counts only a process whose
program is `drover-serve` or `drover serve`, never a `cargo build -p drover-serve` that only names it.

#2738: the refs a step's checkout has. A slot (or a run's own checkout) is a worktree of the forge's bare repo: its
`refs/heads/<b>` are the forge's own, and before each run drover writes `refs/remotes/origin/<b>` for every branch the
forge has (removing those of deleted branches), so `origin/<b>` and `<b>` name the same commit. A merge's `premerge`
runs in its stack's worktree of the fleet clone: before its parts run, `<integration>` and `origin/<integration>`
point at the exact integration sha the merge commit is built on, a warm worktree from an older run included (the
clone's own `<integration>` branch only moves forward, so a commit of yours on it is never dropped). Every part gets
`DROVER_BASE_SHA` (that sha for a premerge, the merge base a gatekeeper check split on, else empty: a plain push run
has none) and `DROVER_HEAD_SHA` (the PR head; with no PR, the sha the run checks out). A premerge run records its base:
`drover pipeline show` prints it as `base <sha>`.

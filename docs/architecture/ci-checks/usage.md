# ci-checks: the callers, first

Five callers, one door. Each sketch is how the code reads after its slice (`issues.md`).

## The door

```rust
/// Ask for `plan`'s result on `tree`. Parts with a row are reused; a run is queued for the rest, once per tree and line.
pub fn want(ctx: &Ctx, cfg: &Config, r: &dyn Runner, w: &Want) -> Result<Wanted>;

/// What is known now about `plan` on `tree`, for one tier or all of it. Reads rows and the run; starts nothing.
pub fn verdict(ctx: &Ctx, fleet: &str, tree: &Tree, plan: &Plan, tier: Option<Tier>) -> Result<Verdict>;

pub enum Verdict {
    Green { reused: usize, ran: usize },
    Red(Vec<RedPart>),          // each with its exit code and log: the tree's fault, proven
    Pending(Hold),              // the run has the clock: queued, running, retrying or held; `Hold` says which
}
```

## 1. `turn done`

```rust
pub fn turn(ctx, cfg, r, (fleet, n), role) -> Result<Option<String>> {
    let pr = open_pr_at_unreviewed_head(ctx, cfg, r, (fleet, n))?;
    instant_rules(ctx, cfg, r, &pr)?;       // push first, lane files, PR body: refused as today, in under a second
    pipelines::want(ctx, cfg, r, &Want::head(f, &pr))?;
    Ok(Some(pr.head))
}
```

- No gate runs in the lane's worktree and `turn done` waits for no slot. The worktree stays the lane's.
- `Want::head` is the head's commit and tree, the PR's merge base, the line `Pr(branch)` and the plan `plan::check`.
- The lane sees `turn done: accepted at 1a2b3c4, check started`. A red fast part ends the run and comes back as
  today's red-CI fix round (`ci-red-fix`, each red part's tail in the prompt), minutes after the push and before
  any review.

## 2. CI and the review start (drive)

The `gates` check is the same run. Drive reads it as facts, and the flow table's own rows act (`boundaries.md`):

```rust
// flow/facts.rs: the head's fast tier, beside today's `pr` fact
let fast = match pipelines::verdict(ctx, fleet, &tree, &plan, Some(Tier::Fast))? {
    Verdict::Green { .. } => Fast::Green,     // `build/pushed` starts the review; the full tier runs on
    Verdict::Pending(_)   => Fast::Pending,   // `build/waiting-ci`, held on CHECK_PENDING: the run has the clock
    Verdict::Red(_)       => Fast::None,      // the run ended `failure`: the PR reads red, `build/ci-red-fix` acts
};
```

`drover pr` prints one line for the run and one per part that is not green:

```text
check gates running at 1a2b3c4 · fast 4/4 · full 11/19 (3 reused) · log <state>/checks/drover-1a2b3c4…-gates.log
  rust/test-2 running 6 min on lane-2
```

## 3. Review

The reviewer reads `drover pr`. It does not rerun the gates. A command it must run itself (a `--repro` test at
commit 1 and at the head, a `--perf` baseline) goes through the door, never its worktree:

```sh
drover forge run drover 9f8e7d6 -- cargo nextest run -p drover-core flow::decide   # exit code, the log's path
```

The run has its own checkout and goes through runners. The same command at the same tree is answered from its
row. `Repro: run` quotes the two logs.

## 4. Merge

```rust
let plan = plan::premerge(f, &diff);                         // the fleet's `premerge` entries whose `when` matches
let w = Want::tree(f, &layer.commit, layer.tree.clone(), Line::Alone, plan);
match pipelines::run_now(ctx, cfg, r, &w, &stack.checkout)? {   // under the merge lock, in the stack's own checkout
    Verdict::Green { .. } => land(..),
    Verdict::Red(parts)   => charge(.., &parts),             // today's premerge-failed: an uncounted fix round
    Verdict::Pending(h)   => Ok(Err(held("CHECKS_DOWN", h))),   // the merge step tries again; never a FAIL
}
```

A stack whose top tree has rows for every part runs nothing. `batch.rs` loses its scan of `batch-checked` events.
The `integration` job's check is the same `want` at the integration head: after a merge it finds the merge's rows.

## 5. Release and the other pipelines

A pipeline file's steps are parts, run by the same loop. Two new keys:

```toml
# .drover/pipelines/release.toml
on = ["merge"]
branch = ["main"]              # decided 2026-12-06: was ["staging", "main"]
coalesce = "running"           # a newer head of the branch supersedes the queued and the running run

[[step]]
name = "build-macos"
timeout = "90m"                # every part has a budget; a part with none gets `gate_check_minutes`
run = "cargo build --release --locked -p drover && …"
```

A step may say `on = "linux"` or `on = "macos"` to run on a build machine, `fast = true` and `reuse = false`.
A step with `secrets` or `approve` runs on the Mini and is never reused. The release steps name no `on`: what ships
is built and signed on the Mini.

## The loop every run goes through

```rust
let checkout = Checkout::create(ctx, r, &run)?;              // an error here is Infra
for part in run.parts() {
    if let Some(row) = run.row(ctx, part)? {                 // a set: per part. A chain: only when every part has one
        runs::reused(ctx, &run, part, &row)?;
        continue;
    }
    match place::run(ctx, cfg, r, (&run, part), &checkout)? {
        Outcome::Green(ran)  => results::record(ctx, &run.key(part), &ran)?,
        Outcome::Red(ran)    => runs::red(ctx, &run, part, &ran)?,
        Outcome::Infra(why)  => return again(ctx, cfg, &run, part, why),   // the stuck rule, `adr.md` decision 6
    }
}
```

`place::run` is the only code that can build a `Ran`, so a row or a red step cannot exist without the proof.

## The owner

```toml
[fleet.drover]
check_on = "linux"             # unset: the Mini, as today. A runners tag: "linux" or "macos"
```

```text
$ drover waiting drover
#2501 review   waits: fast check running at 1a2b3c4 (2 of 4 parts, on lane-2), started 3 min ago
#2498 ready    waits: check queued at 77aa001: no linux machine free, the Mini's heavy slots 5/5; next try in 40 s
#2490 ready    held: checks down on linux (runners: no VM created: boats unhealthy) · 3 tries · alert sent 12 min ago
```

One alert per place, not one per issue: `checks-down linux: runners: no VM created: boats unhealthy (6 runs wait)`.
`drover forge rerun <fleet> <sha>` runs the parts with no row again; `--all` forgets the tree's rows first.

## Tests, as a reader sees them

```rust
#[test]
fn a_checkout_removed_under_a_part_is_an_infra_try_and_never_a_red_step() { .. }      // slice 1, #2436's test kept
#[test]
fn a_part_that_times_out_once_is_run_again_and_twice_is_red() { .. }                   // slice 1
#[test]
fn a_part_runs_through_runners_and_takes_no_mini_heavy_slot() { .. }                   // slice 2
#[test]
fn runners_exit_75_runs_the_part_on_the_mini_in_a_heavy_slot_and_the_log_says_so() { .. }   // slice 2
#[test]
fn a_newer_head_supersedes_the_queued_and_the_running_run_of_its_line() { .. }         // slice 3
#[test]
fn a_retried_run_reuses_its_green_parts_and_a_red_part_is_never_a_row() { .. }         // slice 4
#[test]
fn an_up_to_date_prs_merge_runs_no_premerge_part_the_head_already_passed() { .. }      // slice 6
```

Each drives the real entry point (`drover turn done`, `drover forge check`, `drover merge`) on a fixture runner.

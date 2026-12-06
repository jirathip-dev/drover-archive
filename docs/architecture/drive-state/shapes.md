# drive-state: data shapes (#2228)

Changes to the flow-table shapes (`docs/architecture/flow-table/shapes.md`). What is not named here stays.

## The step

```rust
/// An open issue's one current step. `decide` returns it for every state and condition: no `Option`.
pub struct Step {
    pub row: RowId,
    pub owner: Owner,          // whose move: drive, lane, orchestrator, owner
    pub now: Now,
    pub deadline: Deadline,    // was Option<u64>
    pub exit: Exit,            // new: what happens at the deadline
    pub tries: u8,
    pub level: Level,
    pub say: String,
}

pub enum Now {
    Due(Action),               // drive runs it this pass
    Wait,                      // someone else's move (a lane, CI, a person), or the gap before a retry
    Held(Hold),                // the action is due, and something that clears by itself is in the way
}

pub enum Deadline {
    At(u64),                   // a time
    Holder,                    // the hold's holder has the clock (`Release::holder`)
}

pub enum Exit {
    Retry(Action),             // the next try: the row's `then`, or the same start again
    Escalate(Rung),            // Orchestrator (once per row and episode), then Owner: one card
    Hold(Release),             // it stays held, quietly, until the named release
}
```

`deadline` and `exit` are not optional, so a step with no end cannot be built. Today's `Step` has
`deadline: Option<u64>` and `act: Option<Action>`, and both are `None` for a start refused `LANE_LIVE` (#2205).

## The hold

```rust
pub struct Hold {
    pub code: &'static str,    // the refusal code: old readers and the line keep it
    pub release: Release,
    pub since: u64,
    pub limit: Option<(u64, Exit)>,   // its own limit and what happens then; None: the holder has the clock
    pub why: String,           // who holds it, in the code file's words
}

/// What ends a hold. Closed: each value has one checker and one clock.
pub enum Release {
    Slot,                      // a start slot frees and the plan reaches the issue
    Host,                      // the host has room, is back or is signed in
    Lands(Vec<IssueRef>),      // each named issue merges or closes
    Owner(&'static str),       // the owner's verb: resume, unpark, an answer
    Target(String),            // a lane's `turn waiting --on`: a release tag, CI getting a runner
    At(u64),                   // a time: another pass is on the same step
    Sweep,                     // the orphan sweep adopts or closes the terminal in the way (#2205)
    Repair,                    // `start-held`: an issue edit, a new build, the host back, an owner's or orchestrator's spawn
}
```

| Release | Whose clock | The limit, and then |
|---|---|---|
| `Slot` | the slot's: `slot/held/stale` | a lease older than `spawn_pending_max_secs` is dropped |
| `Host` | the host's: `host/holding/refusing` | `host_wait_minutes`, then one card for the host, never one per issue |
| `Lands` | the named issues' own steps | theirs; a blocker that can no longer land (`queue::stranded`) goes up the ladder |
| `Owner` | none: the owner's own stop | a reminder for an open card; none for `parked` and `paused` |
| `Target` | its own | `wait_max_hours`, then one owner card (#2202) |
| `At` | its own | the time itself, then the action is due |
| `Sweep` | its own | `start_minutes`, then the ladder |
| `Repair` | its own | `start_hold_hours`, then one more start (#1997) |

The first four have `limit = "holder"`. The loader refuses `holder` on the last four, and a hold with no
release.

## Code files replace the refusal lists

One file per refusal code in `crates/core/flow/code/`, read by the same `build.rs` step as the rows. A file is
a hold (a release and a limit) or `final = true`. The folder replaces `outcomes.toml`, which is deleted, and
with it `pending::SOFT`, `SKIP`, `DISK`, `starts::stops`, `starts::ROOM`, `respawn::HOST_WIDE` and
`waiting::HOST_WAIT`.

```toml
# crates/core/flow/code/spawn-pending.toml
code    = "SPAWN_PENDING"
release = "slot"
limit   = "holder"
say     = "no start slot on {host} ({used}/{max}){behind}"
```

| Code | Release | Limit | Then |
|---|---|---|---|
| `SPAWN_PENDING` | slot | holder | |
| `HOST_BUSY`, `HOST_FULL`, `HOST_OFFLINE`, `MEM_LOW`, `DISK_LOW`, `DISK_BUDGET`, `LOGIN_NEEDED`, `RUNTIME_DOWN` | host | holder | |
| `SERIAL_BUSY`, `BLOCKED_ON`, `CAP`, `IN_FLIGHT_CAP` (until #2227: `CHURN_GUARD`) | lands | holder | |
| `PAUSED`, `PR_ADOPT` (new, #2220: another author's PR links the issue, or two do) | owner | holder | |
| `IN_FLIGHT`, `ALREADY_DONE` | at | `pass_max_secs` | retry |
| `LANE_LIVE` (was `final`) | sweep | `start_minutes` | ladder |
| `RESPAWN_LOOP` | repair | `start_hold_hours` | retry |
| `WAITING_ON` (new, #2202's wait) | target | `wait_max_hours` | owner |

`final = true`, as today: `STUCK`, `SERIAL_UNMARKED`, `DESIGN_MAIN_ONLY`, `MCP_FORBIDDEN`, `ACP_UNGUARDED`,
`SECRET_IN_WIP`, `MERGED`. A code with no file is `failed`: a try, or a start, is spent.

```rust
pub enum Outcome {
    Done,
    Started,                                      // q5331: a start, review start or CI rerun launched; read back on a later pass
    Held(Hold),                                   // replaces Queued and Held: no hold without a release
    Failed { code: &'static str, why: String },
    Final  { code: &'static str, why: String },
}
```

## The start count

An action that starts a lane (`start`, `spawn-build`, `spawn-check`, `respawn`, `respawn-check`, `move`,
`update`) counts its failures per issue and role, across rows and across spawns. It is `respawn::walk` moved
into `flow::episode`, with its rules kept (#1997):

```rust
pub struct Starts {                    // Episode.starts[role], read from the log
    pub failed: Vec<(u64, String)>,    // since the last push, turn end or verdict; a host's fault never counts
    pub repaired: bool,                // `start-repaired` seen since
    pub held: Option<u64>,             // a standing `start-held`
}
```

| Failed starts | The step |
|---|---|
| under `respawn_max` in `respawn_window_minutes` | `Wait` until last failure + `fast_secs` doubled per failure (at most `stall_minutes`); exit `Retry` |
| `respawn_max`, not yet repaired | `Due(Repair)`: stale locks cleared, a `wip/` snapshot, a fresh worktree, the brief rendered again |
| a failure after the repair | `Held`, release `Repair`, limit `start_hold_hours`, exit `Retry` |

A start in flight (`Outcome::Started`) is `Wait` with `Deadline::At(launched + spawn_pending_max_secs)` and exit
`Retry`: no `spawn` or `spawn-error` by then and its marker is swept (`stale-marker`) and counted as one failed
start at once. `stuck_start`'s wait of `stall_minutes` more goes (q5331).

Every other action keeps the row's three tries and the ladder. The row episode still restarts at a `spawn`;
the start count does not, so a lane that starts and dies is counted.

The role is the one the lane is spawned as. After #2229 that is `job` for every upkeep issue, whichever job
filed it; a job has no count of its own. A spike's lane (#2158) counts the same way under its role.

## What the scheduler takes and gives (#2219's types, fed differently)

```rust
impl Candidate {                       // schedule.rs
    /// A step whose action needs a slot and that has no hold of its own.
    pub fn of(issue: &IssueKey, step: &Step, rank: Rank) -> Option<Candidate>;
}
// first  = the row is `queued/start`
// since  = when the step became due (`row-entered`); a first start: when it was queued
// held   = gone: a step with a hold of its own is no candidate
```

`Decision::Admit(host)` lets `act` run the spawn. `Decision::Wait` and `Decision::Held` become a `Hold` with
the same code and text. `rank` is #2219's until #2166 puts the score in the tier's place.

## Facts, rows, actions

| Change | Why |
|---|---|
| `Turn::Waiting` | #2202's `turn waiting --on` |
| row `build/waiting-on`: `turn = ["waiting"]`, `do = "await-target"`, `owner = "lane"`, `timeout = "wait_max_hours"`, `escalate = "owner"` | the wait is a step, not a string `drive.rs` matches |
| `Action::AwaitTarget` | checks the target once a pass; cleared: prompts the lane once, logs `wait-cleared`; else `Held`, release `Target` |
| `Action::Repair` | the start count's repair, today inside `respawn::guard` |

No lifecycle state is added. #2203's `closed-dup` leads to `closed`, which `issue/ended` already covers.

Later behaviour comes the same way, never as a line in `drive.rs` (`adr.md`, decision 8): #2220 adds the code
file `pr-adopt.toml` and a first part to `start`; #2158 adds its rows and one action that files its ask.

## Events and API

| Event | Data | Logged |
|---|---|---|
| `row-held` (new, passive) | `row`, `code`, `release`, `limit`, `why` | by `act`, when a hold begins or its code or release changes; by shadow, marked `shadow`, until cut-over |

`start-repaired`, `start-held`, `start-released`, `spawn-error` and `wait-cleared` keep their names and data: the
start count and `await-target` read them.

`/api/v1`'s `Waiting` gains `exit` and `hold` (`code`, `release`, `limit`) beside the flow table's `row`, `try`,
`deadline` and `level`. Keys are only added.

## `[limits]`

No new key. `wait_max_hours` is #2202's. q5331's 5 minutes is `spawn_pending_max_secs` (300), today's stale
marker; a CI rerun's deadline is `ci_start_minutes`; the merge lease's is `gate_clock::lease_secs`. `respawn_max`, `respawn_window_minutes`, `start_hold_hours` and
`fast_secs` stay; the flow-table ADR's "three tries everywhere" now means everywhere but starts.

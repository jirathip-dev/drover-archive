# drive-skip: a fleet with nothing changed gets no pass (#1942)

## Summary

Decision: each finished pass saves what it read (the log's last event number, a fingerprint of the repo's open
PRs, fleet.toml's stamp) and when it must run again whatever happens. The next tick compares first and leaves if
nothing moved and nothing is due. An unchanged fleet still gets a full pass about every 5 minutes.
Slices: time checks that say when they are due; the saved record; the gate on both schedulers, the old quiet-fleet skip deleted; the audit and docs.
Open questions: keep the 5-minute pass for unchanged fleets (recommended)? Accept board Host rows up to 5 minutes old when every fleet is unchanged? File the kick loop found while measuring as its own bug?

Read this page first, then `adr.md` (the four answers the issue asks for, the options, the slices, the
questions), `shapes.md` (the record, the fingerprint, the new limit) and `boundaries.md` (who calls whom, the
statechart).

## The numbers today

Measured on the main host on 2026-11-30 over the six hours before 04:00, from the live `state.db`, read-only.
Eleven fleets passed in that time. With the service running, its 15-second poll wakes every fleet's loop, so each
fleet passes every 15 to 18 seconds, not every `fast_secs`.

| Fleets | Passes each | With no event of the fleet since the pass before | Pass time each | Would skip (1) |
|---|---|---|---|---|
| four with no open issue | 1,225 to 1,234 | all of them | 2.4 h | 100% |
| one with a single needs-human issue | 1,227 | 97% | 2.6 h | 95% |
| the four busy ones | 983 to 1,637 | 54% to 83% | 3.5 to 4.4 h | 39% to 77% |
| two small ones | 61 and 124 | 92% and 98% | 0.2 h | 85% and 95% |
| **all eleven** | **11,550** | | **29.0 h** | **9,537 passes (83%), 21.6 h (75%)** |

(1) By the event rule alone, counted as: nothing new before this pass and nothing new before the one before it. PR
and CI changes and due deadlines are not in the log, and every unchanged fleet keeps its 5-minute pass, so the real
saving is lower: about three quarters of the passes.

Four facts explain the table:

1. **29 hours of pass time in 6 hours is 4.8 passes running at any moment.** The issue saw six.
2. **A pass that finds nothing costs 7 seconds** of wall time; its own steps take 1.3 of them.
3. **The skip that exists never runs.** `start_pass` skips a fleet whose every issue is settled, but it returns
   at the service's wake before it reaches that test, and the four idle fleets hold 2 to 25 issues that are
   done and not settled.
4. **A busy fleet repeats itself.** In two hours every pass of the four busy fleets carried an action, and
   almost all were the same two: a start refused `IN_FLIGHT_CAP` (2,475 times) and a kick of an issue whose kick
   then answered "nothing due" (2,291 times). Neither can end differently until an event arrives.

## The design on one screen

```text
 tick (the fast job, or the service's loop for the fleet): drover drive <fleet> --due
   │
   ▼
 gate ── reads the fleet's record and compares, in this order ───────────────────────────────┐
   │       1 no record yet                 4 a new event of the fleet after the record's seq │ any one: pass
   │       2 fleet.toml moved              5 the open PRs' fingerprint moved                 │
   │       3 the record's due time reached                                                   │
   │ none                                                                                    ▼
   ▼                                                                    pass: as today, every step
 skip: stamps the fleet's `last pass`, prints one line on the           │ each time check that says "not yet" records its time
 first skip of a run, writes nothing to state.db                        │ each wait drive polls records "the next tick"
                                                                        ▼
                                             record saved: the inputs as read before the pass,
                                             due = the earliest recorded time, at most 5 minutes on
```

| Today | After |
|---|---|
| Every fleet passes every tick | A fleet passes when an input moved, a recorded time came, or 5 minutes went by |
| A quiet fleet is skipped only when every issue is settled, and never under the service | One gate, in the fleet's own process, for the tick and the service alike |
| A refused start and a no-op kick repeat every 15 s | They repeat when something changes, or at the 5-minute pass |
| Passes are parallel, a process per fleet | The same; the gate runs in that process, so gates are parallel too |
| A typed `drover drive <fleet>`, the board's press and a kick always pass | The same: none is gated |

## How the code that uses it reads

The gate is the first thing a scheduled pass does, before its lease and before any read of the log:

```rust
// drive.rs, drive(): `asked` is Run::IfDue for `--due`, Run::Now for a typed pass, Run::Press for the board's
let run = match due::check(ctx, cfg, r, fleet, asked) {
    due::Due::Later(record) => return due::skip(ctx, out, fleet, &record),   // state.db is not written
    due::Due::Now(run) => run,                        // the inputs as read now, and why this pass runs
};
let _held = lease(ctx, r, out, &lock, …)?;           // unchanged from here on
…
let seen = crate::snapshot::take(ctx, cfg, r);
let _waits = crate::clock::waits();                  // until dropped: this thread's time checks record when they are due
let res = one(ctx, cfg, (r, &seen), out, (fleet, &run), &mark);
```

```rust
// drive.rs, one(): after the `drive-pass` event, in a pass that is no kick
due::save(ctx, cfg, fleet, &run, crate::clock::horizon())?;
```

A time check says when it is due where it is made. With no pass collecting, it is a plain comparison:

```rust
// lanes.rs, health(): was `ctx.now >= since + cfg.limits.stall_minutes * 60`
let due = live == Status::Failed || crate::clock::reached(ctx.now, since + cfg.limits.stall_minutes * 60, "stall");

// limit.rs, due(): was `ctx.now < at`
if !crate::clock::reached(ctx.now, at, "limit reset") || sent || !limited { continue; }
```

A wait that drive polls asks for the next tick:

```rust
// drive.rs, act(): the refusal classes are the flow table's, crates/core/flow/outcomes.toml
if code.is_some_and(|c| matches!(outcomes.class(c), "held" | "failed")) {
    crate::clock::due(ctx.now, code.unwrap_or_default());          // HOST_BUSY, SPAWN_PENDING, an error: come back next tick
}
```

The two schedulers add one word, and the old skip goes:

```rust
// drive.rs, start_pass(): `quiet()` and db::quiet are deleted
let args = crate::runner::argv(&["drive", fleet, "--due"]);
// service/loops.rs, fleet(): the same argv
```

## What the tests prove, and what only the real log can

- **The AC's test** (`crates/cli/tests/drive_due.rs`, through `drover drive <fleet> --due`): after a pass and its
  settling pass, a tick with no new event, the same PRs and no due time logs no `drive-pass`, leaves the log's
  last seq where it was and prints the one line; the tick after prints nothing. Then one case each gets exactly
  one pass: a lane's `turn-end`, a check of the PR going green, the clock reaching the lane's stall time, an edit
  of fleet.toml, the idle time. A second fleet in the same config is skipped while the first passes.
- **Passes stay parallel:** `drover drive` with two fleets starts `drive <fleet> --due` for each and waits for
  neither; the existing hung-pass test (`drive_loops.rs`) still holds.
- **A wait drive polls is never skipped:** for every code in the `held` list of `outcomes.toml`, a pass that gets
  it is due at the next tick.
- **The event read stays on the key:** the gate's statement has no scan of `events` in its plan beyond the range
  after the record's seq.
- **A real log has waits no fixture has.** A pass that runs only because its 5 minutes are up should find nothing
  to do. When such a pass does run a step, it logs one `skip-missed` naming the step: a time check that does
  not yet say when it is due. That event is the standing proof on the owner's log, and the list to fix.

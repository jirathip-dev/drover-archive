# ADR: drive-skip: a fleet with nothing changed gets no pass (#1942)

## Summary

Decision: each finished pass saves what it read (the log's last event number, a fingerprint of the repo's open
PRs, fleet.toml's stamp) and when it must run again whatever happens. The next tick compares first and leaves if
nothing moved and nothing is due. An unchanged fleet still gets a full pass about every 5 minutes.
Slices: time checks that say when they are due; the saved record; the gate on both schedulers, the old quiet-fleet skip deleted; the audit and docs.
Open questions: keep the 5-minute pass for unchanged fleets (recommended)? Accept board Host rows up to 5 minutes old when every fleet is unchanged? File the kick loop found while measuring as its own bug?

## The question

Every tick starts one pass per fleet, in parallel. Most find nothing new and still do the full work: 11,550
passes and 29 hours of pass time in six hours on the main host (`README.md`). The owner decided: keep the passes
parallel, and skip a fleet with no new event and no PR or CI change since its last finished pass, while
time-based work still runs on time.

The hard part is not the comparison. A pass depends on more than events and PRs: on the clock (about 40 time
checks reachable from a pass), on hosts with no room, on GitHub facts outside the PR list, on fleet.toml. A skip
is safe only if each of those either shows up in the comparison or names the time the pass must come back.

## Options

| | Option | Why not, or why |
|---|---|---|
| A | Make each pass cheaper and keep running all of them | Worth doing (see "Found on the way"), but the floor stays: fleets × ticks × a process that loads state |
| B | Widen today's quiet-fleet skip: skip fleets with no open issue | Simple, but it is 10 of the 29 hours; a busy fleet's repeated passes, four in ten to three quarters of its own, stay |
| C | Skip on events alone and trust webhooks for PRs | Wrong on a host with no webhook secret, and a missed delivery waits for the 10-minute catch-up |
| D | A second function that works out every deadline from the log | Two copies of about 40 time rules; the copy drifts and a missed rule is a silent stall |
| E | No ticks: pass only on a wake | A larger redesign; the tick is also what notices everything that is no event |
| **F** | **A record per finished pass, a gate before the next: inputs compared, the pass's own due time, an idle limit** | **Chosen** |

## Decision

A finished pass leaves a record. The next scheduled pass of the fleet reads it first and skips unless an input
moved or the record's due time has come. The four things the issue asks the ADR to settle:

### 1. What "changed" means

Three inputs, read by the gate before the pass reads anything, and saved by the pass when it finishes:

- **Events:** the log's last `seq` when the pass began. Changed: an event of this fleet with a higher `seq`,
  whoever wrote it. Three kinds never count, because they only say that a pass or kick ran: `drive-pass`,
  `kick`, `kick-in-flight` (and the audit's `skip-missed`). An event the pass wrote itself does count: a pass that
  acted is followed by one more, which settles.
- **PRs and CI:** one hash over the repo's open PRs as `gh::snapshot` returns them: each PR's number, head sha,
  base, draft flag, `mergeable`, merge state, labels, and each check's name, id and state. The gate calls
  `gh::snapshot` exactly as a pass does today, so the existing rules decide when GitHub is asked: a read under 60
  seconds old is reused, webhooks spare the read until the catch-up, else three conditional requests. A read
  that fails is never equal: the pass runs and reports it, as today. The hash covers every open PR of the repo,
  not only the fleet's issues': simpler, it includes revert PRs, and a stranger's PR costs one pass.
- **fleet.toml:** its modified time and length. A pause, a cap or a limit changed is a reason to look again.

The watermark is the seq at the pass's start, not its end, so an event that lands while the pass runs is seen by
the next gate. A pass that is killed at `pass_max_secs`, crashes or finds the lock busy saves nothing: the old
record stands and the same reason holds at the next tick.

### 2. Where the record is stored

One row per fleet in `state.db`'s `snapshot` table (the key-value table that holds the board's snapshot), key
`pass-<fleet>`, written once by each finished pass that is no kick. `shapes.md` has the type.

Not a file beside the database: a restored or rebuilt database would then disagree with it. Not the `drive-pass`
event: kicks log that kind too, so finding the last full pass means parsing JSON in SQL, which #1940 banned. If
the log's last seq is below the record's (a restored database), the gate treats the fleet as changed.

### 3. Which time-based checks force a pass

The record carries one time, `due`: the pass runs then even if nothing moved. The pass works it out itself while
it runs, from three sources, earliest wins:

**a. A time check that says "not yet" records its time.** The comparison and the deadline are one expression
(`clock::reached(now, at, name)`), so they cannot drift apart. These sites are converted:

| Check | Clock starts at | Limit | Site |
|---|---|---|---|
| lane never started | its spawn | 600 s | `lanes.rs` health, `drive/pickup.rs` |
| lane stalled: nudge, respawn, card | last heard; then the nudge | `stall_minutes` | `lanes.rs` health, `stall.rs` rung, stale_check |
| ACP turn silent | last session event | `silent_minutes`, 1 h window | `stall.rs` silent |
| turn reports: go-on prompt, done and need-input nudges | the `turn-end`; the last prompt | `stall_minutes`, 600 s | `waiting.rs` turned, rev_exited |
| ended lane: respawn, job lane close | the spawn; the last prompt | 120 s, 1800 s | `waiting.rs` |
| usage limit: `continue` | shed's reset time | the reset | `limit.rs` due |
| CI not started, CI stuck | the push; the check's start | `ci_start_minutes`, `ci_stuck_minutes` | `gh.rs` missing, unstick |
| promise missed | the promise | `promise_passes` × `slow_secs` | `promise.rs` pass |
| pending extend or requeue stalled | its start | 1800 s, `stall_minutes` | `pending.rs` |
| repro refusal stuck; hand-off idle | the refusal; the wait | `stall_minutes`; 120 s | `drive.rs` repro_stuck, handoff |
| nothing drives an issue | its last step | 1800 s | `waiting.rs` undriven |
| a blocker in another repo | the last look | 300 s | `drive.rs` ext_closed |
| the flow table's row deadline (a fleet not on `flow = "legacy"`) | the row's own clock | the row's `timeout` | `flow/shadow.rs` plan |

The last row keeps the shadow report measuring the table and not the gate, and means nothing changes here when
the table takes over from today's drive.

**b. A wait that drive polls records "the next tick".** Nothing in the log or the PRs says when these end, so the
fleet is not skipped while one is open:

- an action refused with a code the flow table classes `held` (`HOST_BUSY`, `HOST_FULL`, `HOST_OFFLINE`,
  `MEM_LOW`, `DISK_LOW`, `DISK_BUDGET`, `LOGIN_NEEDED`, `SPAWN_PENDING`, `RUNTIME_DOWN`) or `failed` (any code
  not in `outcomes.toml`: `SPAWN_BACKOFF`, `RESPAWN_PACED`, an exit code, an error). `queued` (`IN_FLIGHT_CAP`,
  `SERIAL_BUSY`, `CAP`, `IN_FLIGHT`, `PAUSED`) and `final` codes do not: only an event or fleet.toml ends them;
- a row the pass's scan gives to drive on which the pass ran no step;
- a step or the pass itself ending in an error; the main host giving no word;
- a prompt not sent because the pane is asleep; a design round's worktree not read yet;
- a fast-first fleet with a landing or a revert not settled (`land::watch` reads GitHub for it).

**c. The idle limit.** `due` is never later than the pass's start plus `[limits] pass_idle_secs` (default 300).
Each fleet waits 75% to 100% of it, fixed by its name, so unchanged fleets do not all pass on the same tick.
This is what covers an input nobody listed, and it keeps the waiting lines honest: they already say "next pass ≤
5 min". `pass_idle_secs = 0` turns skipping off; a value above `slow_secs` is refused, because the stall
alerts, the start line and the promise deadlines all assume a full pass per slow tick.

Time-based work outside a pass is untouched and needs no entry here: the fast step's host work runs every
tick; housekeeping (`ask-waiting`, an ask's default and expiry, stall alerts, scheduled jobs, clean) runs every
`slow_secs`; a kick runs when its trigger fires. What they log is an event, and the gate sees it.

### 4. How a skip is logged

A skip writes nothing to `state.db`: no event, no lease, no row. It stamps `drive-<fleet>.last`, as today's
quiet-fleet skip does, so `no pass`, `drive-stalled` and the board's "last pass" keep meaning "drive looked". The
first skip after a pass prints one line to the pass's output (`drive.log`): the fleet, since when it is unchanged,
and when and why it is next due. Later skips of the same run print nothing. The pass that ends the run says so in
the `drive-pass` event it already writes: `ran` (why it ran) and `idle` (seconds since the last finished pass).

### What is not gated

A kick, a typed `drover drive <fleet>` and the board's press always pass. Only the two schedulers ask with
`--due`. A kick never reads or writes the record; what it does is an event, so the next tick passes.

## Consequences

- **Fewer passes, same parallelism.** A process per fleet per tick still starts; one that skips costs a config
  load, two keyed reads and at most the PR probe a pass makes anyway.
- **One settling pass.** A pass that logs anything of its own is followed by one more. A refusal that repeats is
  logged once an hour (`driven`), so a fleet waiting on `IN_FLIGHT_CAP` settles after two passes.
- **Lateness is bounded and visible.** A time check that is not converted fires at most `pass_idle_secs` late.
  When the idle pass runs a step, it logs `skip-missed` with the step: one event per hole, on a real pass. The
  two bans below keep the converted files converted.
- **Three facts outside the comparison are seen within 5 minutes, not within one:** an issue closed on GitHub by
  hand (the housekeeping check also looks every `slow_secs`), the hot-files list housekeeping writes, and a
  branch's CI run link before its PR exists. The gate asks GitHub no more often than a pass does today.
- **`drive-pass` events get rarer.** Their readers hold with one full pass per 5 minutes: the start line reads
  the last pass within `stall_minutes`; an undriven card needs two passes after its 30 minutes, so it can come
  up to 10 minutes later than today.
- **The board's saved snapshot is as old as the newest pass of any fleet.** A pass takes it, a skip does not.
  With every fleet unchanged, Host and service rows are up to 5 minutes old; the board calls a step fresh for
  10. Waits are still worked out live when the log moved.
- **The quiet-fleet skip is deleted** (`drive::quiet`, `db::quiet`): the gate covers it, and a settled fleet now
  gets its 5-minute pass like any other.
- **`drive.rs` is over its size limit** (2,116 lines, limit 2,000): the gate lives in a new `drive/due.rs`, and the
  lines `drive.rs` gains are paid for by the deleted skip. `pass` (363 lines, limit 150) is not touched: the
  "next tick" calls sit in the functions it calls.
- **One new `[limits]` key**, so `just gen` rewrites `docs/config/limits.md`, `fleet.example.toml` and
  `docs/workflow.md`. `docs/lanes/drive.md` gains the gate's paragraph.

## Slices

One PR, four commits, each green on its own:

1. **Time checks say when they are due.** `clock::reached`, `clock::due`, the collector; the sites of the table
   converted. No behaviour change: nothing collects yet.
2. **The record.** `gh::fingerprint`, `db::changed`, `drive/due.rs` with the types; a finished pass saves its
   record; `pass_idle_secs`.
3. **The gate.** `--due`, `Run`, both schedulers, the skip and its line, `quiet` deleted. The AC's test.
4. **The audit and docs.** `ran` and `idle` on `drive-pass`, `skip-missed`, `docs/lanes/drive.md`, `just gen`.

## Found on the way, not in this issue

- **A kick loop.** Five issues in three fleets are each kicked by every pass, and the kick answers "nothing
  due": 2,285 of the 2,291 such kicks in two hours. Their waiting line names drive with nothing for drive to do.
  The gate ends the repetition (one kick per real pass) but not the cause.
- **Every pass takes the whole board's snapshot, twice** (before its steps and again because its own
  `drive-pass` moved the log): every fleet's waits, Host rows and service rows. It is most of the 7 seconds of a
  pass that finds nothing. Taking it once per tick in the fast step would also end the staleness named above.
- **`fast_secs` is not the pass interval under the service.** Its poll runs the fast step every 15 seconds and
  each run wakes every fleet's loop; `docs/config/limits.md` says 60.

## `.drover/arch.toml` lines

This issue converts no hot file. It adds two bans with slice 1:

```toml
[[ban]]
pattern = "ctx.now >="
paths = [
    "crates/core/src/lanes.rs",
    "crates/core/src/stall.rs",
    "crates/core/src/limit.rs",
    "crates/core/src/pending.rs",
    "crates/core/src/promise.rs",
    "crates/core/src/drive/pickup.rs",
]
reason = "#1942: a time check that decides a pass's step is clock::reached, which records when the pass is due again"

[[ban]]
pattern = "ctx.now <"
paths = [
    "crates/core/src/lanes.rs",
    "crates/core/src/stall.rs",
    "crates/core/src/limit.rs",
    "crates/core/src/pending.rs",
    "crates/core/src/promise.rs",
    "crates/core/src/drive/pickup.rs",
]
reason = "#1942: a time check that decides a pass's step is clock::reached, which records when the pass is due again"
```

## Open questions

1. **Keep the 5-minute pass for unchanged fleets?** It is the safety net for every input the comparison does not
   list, and it matches what the waiting lines promise. It costs each unchanged fleet about 80 passes in six
   hours where it has 1,230 today. Without it a missed input waits for ever. **Recommended: keep it, at 300.**
   Raise it once `skip-missed` has stayed empty for a few weeks.
2. **Board Host rows up to 5 minutes old when every fleet is unchanged: accept?** By the board's own rule a step
   is fresh for 10 minutes, and on a working day some fleet passes most ticks. **Recommended: accept**, and move
   the snapshot to the fast step in its own issue, which also removes two snapshot takes from every pass.
3. **File the kick loop as its own bug?** It is a waiting line that names drive with no step behind it. It needs
   a failing test on one of the five issues first. **Recommended: yes.**

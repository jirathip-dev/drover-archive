# ADR: drive-state — one state model for drive (#2228)

## Summary

Decision: the flow table owns each open issue's one current step. The start scheduler only shares out start slots among the steps that need one, and the live view is the sample both read. A step cannot be built without a deadline and an exit: at the deadline drive retries, hands the issue up (its orchestrator once, then one owner card) or holds it with a named release. What clears by itself (a slot, a host, another issue, a release, CI, a backoff) is a hold and never the issue's own owner card. A failed start is never a card.
Slices: none in this issue, whose PR is this folder. The work lands in the children, in this order: #2219, #2205, #2202 and #2203 as they are; #1962; one new shadow slice (the step's new shape, the holds, the start count, the scheduler fed from steps); then #2085 amended, which closes #2064, #2042 and #2083. #2227 and #2166 keep their specs, a line or two amended. #2129 closes now: it is already fixed.
Open questions: (1) a start that is held gets no alert of its own; the host that holds it gets one card: accept (it changes #2064's last AC line)? (2) file the shadow slice as a new issue that blocks #2085, three days in shadow before the cut-over: accept?

## Status

Proposed (architect lane, 2026-12-03, staging `161f57ac73`). It amends `docs/architecture/flow-table/` (decisions 3
and 4, `Outcome`, `Step`); everything there that this page does not name stays. Read `usage.md` first, then
this, `shapes.md`, `boundaries.md`.

## Question

Drive has three answers to "what happens next for this issue", built apart. Which one owns the answer, what are
the other two, and how is it made impossible for an open issue to have no step, a step with no deadline, or a
deadline with nothing after it?

## Where it stands

- **Three deciders.**
  1. Today's ladder: `waiting::scan` builds a sentence per issue and `drive::pass` matches on its words. It is
     what acts. The live view (#1962) is its read path, not a model of its own.
  2. The start scheduler: `starts` and `queue::ahead` today, `schedule::plan` with #2219. It gathers its own
     candidates from the queue and the fold and has its own reasons to refuse one (`Candidate.held`).
  3. The flow table: `flow::decide`, in shadow. Its start rows say `start`, three tries, a 10-minute clock. It
     knows no slot, no backoff and no quiet hold.
- **The table's hold has no end.** An action that is refused "not yet" returns `Queued` or `Held`: no try, no
  clock, and the step shows no holder. Its `Step` has `deadline: Option` and `act: Option`, and both are empty
  for a start refused `LANE_LIVE`: 100 minutes of nothing in #2205.
- **The table hands starts up; the owner decided it must not.** #1997: a failed start is never a card. In the
  shadow week the table reached a person for `issue/queued/start` 96 times where today's drive, rightly, did not.
- **The table forgets a lane that starts and dies.** Its episode begins again at every `spawn`. Only
  `respawn.rs` counts across spawns.
- **A failed start has four clocks and five lists.** `drive/retry.rs` (backoff), `respawn.rs` (repair and
  hold), `pending.rs` (an extended round's own clock), `stall.rs` (`START_SECS`); `pending::SOFT`,
  `starts::stops`, `starts::ROOM`, `respawn::HOST_WIDE`, `outcomes.toml`. #2042 is two of the lists apart by one code.
- **The bugs are one bug.** #2064: a hold with no retry and no line. #2042: a hold that became a card. #2083: a
  line that is not the step's. #2205: a step with no deadline. #2202 and #2203: a card for what a lane could
  have named as clearing by itself, or as finished.

## Options

| Option | Why not |
|---|---|
| 1. Keep three models; fix each bug where it shows | what was done until now: five lists, and the next gap is found by the owner |
| 2. The scheduler owns "next step"; the table becomes its view | the scheduler knows starts only: reviews to record, merges, prompts, cards and waits on a lane are most of the rows |
| 3. Keep the table and the scheduler apart, tied by a contract test | two lists of who may start stay; the test finds a drift after someone wrote it |
| **4. The table owns the step; the scheduler allocates slots among steps; the view is the sample (chosen)** | |
| 5. Holds as new issue states (`held`, `backing-off`) | a held issue would lose its state and place; every fold reader and the diagram change for a property of one step |

## Decision

1. **One owner.** `flow::decide` returns the step of every open issue, always: it has no "no row" answer.
   `flow::board` runs it for every open issue in one sample and is what drive's pass, `drover waiting`, the
   board, `/api/v1` and `drover next` read.
2. **The scheduler is an allocator, not a model.** Its candidates are the board's steps whose action starts a
   lane and that nothing of their own holds. It ranks them, admits what fits, and gives every other one back
   as a hold that names who has the slot. It finds no candidate by itself and has no refusal reason that is
   not a code file. `schedule::plan`, its rank and its one greedy walk stay as #2219 builds them.
3. **The live view is the sample.** `flow::facts` reads it. It decides nothing. After #1962 the compare path
   is gone and a pass enters the view at its top, as that ADR says.
4. **The invariant, as a type.** A step is what is due now, a deadline and an exit; none is optional
   (`shapes.md`). The exit is one of three: retry, escalate, or hold with a named release. A hold cannot be
   built without its release.
5. **Holds.** "Not yet" is one shape with eight kinds of release, each with one clock: a slot, a host and the
   issues ahead have a step of their own with a deadline; the owner's stop has none; a lane's wait, a time, a
   terminal in the way and a held start carry their own limit. A hold spends no try, is checked every pass,
   and is logged once when it begins or changes, not once a pass.
6. **Starts.** Every action that starts a lane counts its failures per issue and role across rows and spawns,
   by #1997's rules: backoff, at `respawn_max` one repair, then a quiet hold that `start_hold_hours`, an issue
   edit, a new build, the host's return or an owner's or orchestrator's spawn releases. No card. An extended
   round's start is the same step as any round's. Every other action keeps three tries and the ladder.
7. **Where it is enforced.**
   - the type: `Step` and `Hold` have no optional end;
   - the table test, extended: every code is one file that is final or a hold with a release and a limit;
     every release with a holder has that holder's row;
   - the walk test: assuming the worst from every row, an issue reaches an owner card, the owner's own stop or
     a limited hold with a named release; anything else fails the build (`usage.md`);
   - one regression test per bug, through a real drive pass, asserting the row and the hold.

## Escalation: what happens when a deadline passes

Who can end the wait decides it (`boundaries.md` has the chart).

| The wait | Ends by | Limit | Then |
|---|---|---|---|
| no start slot | a slot frees | the slot's: a stale lease is dropped | the action is due again |
| host busy, full, low on memory or disk, offline, signed out, its runtime down | the host | `host_wait_minutes`, on the host | one card for the host (thread first), none per issue |
| a blocker, a serial group, the churn guard, a fleet's lane cap | the named issues land | theirs | a blocker that can no longer land goes up the ladder |
| a failed start | the backoff's time | `respawn_max` in the window | one repair, then the quiet hold |
| a held start (#1997) | an edit, a new build, the host back, a spawn by hand | `start_hold_hours` | one more start; never a card |
| a terminal in the way with no logged lane (#2205) | the sweep adopts or closes it | `start_minutes` | a failed start; still in the way: the ladder |
| a lane's `turn waiting --on` (#2202) | the issue lands, the tag exists, CI gets a runner | `wait_max_hours` | one owner card, once per wait |
| a rate limit | its reset | `stall_minutes` after it | respawn, then the ladder |
| CI not started or running | CI | `ci_start_minutes`, `ci_stuck_minutes` | unstick, a fix round, then the ladder |
| a lane's `turn blocked`; a final refusal; three failed tries of an action that is no start | a person | none | the ladder now: the orchestrator once, then one owner card |
| an open owner card; `parked`; a paused fleet | the owner | none | a reminder for the card; nothing else |
| the issue is already fixed or a duplicate (#2203) | the lane: `done --no-change --dup` | none | closed; no step is left |

So a lane ends a turn with the verb that says which case it is: `turn waiting --on` clears by itself, `turn
blocked` needs a person, `done --no-change --dup` is finished.

## The children

| Issue | Rule it breaks, or its part | Verdict | The amended line |
|---|---|---|---|
| #2085 the flow ladder's cut-over | it is where the model goes live | **amend** | below |
| #2166 the score | orders the candidates | **amend**, one line | item 6 gains: "A candidate is an issue whose flow step needs a start slot (`docs/architecture/drive-state/`). The score takes the `fleet_priority` tier's place in `schedule::rank`; `drover next` prints the plan's first candidate of the fleet. A blocked issue's step is held on its blockers, so it is no candidate and has no score." |
| #2227 host-driven starts | changes who may be admitted | **amend**, two lines | item 1 gains: "Admission counts the issues whose lane fact is running (`flow::facts`), not the states marked `in_flight`." Item 3 gains: "`CHURN_GUARD` is one code file (release: the repo's open PRs from first starts land; limit: theirs) that replaces `IN_FLIGHT_CAP`'s; the scheduler applies it to first starts and item 4's line is the hold's." |
| #2064 a killed rev lane's refused restart is never retried | a hold with no retry and no line | **close with #2085**; its fix is the model; one AC line amended | the last AC line becomes: "A restart held for a slot or a host raises no alert of its own. Its line names the holder and the release, and a host that refuses every start for `host_wait_minutes` gets the one card." |
| #2042 a backing-off start raises a card | a hold handed up as if only a person could end it; two lists | **close with #2085**; no fix of its own | its second AC line becomes: "There is one list, the code files; the extend path reads no list of its own." |
| #2083 an approved issue held on its start shows a wrong line | the line is not the step's | **close with #2085**; no fix of its own | Wanted becomes: "shows its step's line, `start impl · held <CODE>: <detail> · released when <release>`, who = drive; `start impl · due` when nothing holds it." The five AC cases stay, with that text. |
| #2129 drive-stalled names the running step | none of the issue's: it is a pass's step | **close now**: fixed by #2033 for #1860 (`b13c70296d`); its AC are `tick_stuck.rs`'s tests of `in step spawns for 12m` and `no pass running` | none. After cut-over the same text is `pass/due/late`'s card. |

#2085's amended lines, all added to its Wanted and AC:

- "Blocked on the shadow slice. The PR body's shadow report is taken after that slice has run 3 days."
- "`flow::act` returns `Done`, `Held`, `Failed` or `Final`. A hold names its release and limit from
  `crates/core/flow/code/`, which replaced `outcomes.toml` (`docs/architecture/drive-state/shapes.md`)."
- "An action that starts a lane runs only with a slot from `schedule::admit`, whose candidates are the board's
  steps. Its failures follow the start count (backoff, one repair, `start-held`), never the ladder."
- "`drover waiting`, the board and `/api/v1` show each step's deadline, exit and hold. The regression tests of
  #2064, #2042 and #2083 assert the row and the hold."
- In place of "slot holders counted from `in_flight`": "a serial group's holders are counted from `in_flight`;
  start capacity is the scheduler's."

## What the four mid-review PRs keep

They land as they are. At cut-over (#2085):

| PR | Kept | Changes at cut-over |
|---|---|---|
| #2219 the scheduler | `schedule::plan`, `rank`, the one greedy walk, `Decision`, the fix of `queue::flying`, the pass order | the snapshot is built from the board's steps; `starts::snapshot`, which gathers from the queue and the fold, serves `flow = "legacy"` only and goes in slice 6; `Candidate.held` goes; `Wait` and `Held` come back as holds |
| #2205 the orphan terminal | the sweep: adopt if the prompt landed, else close and count a failed start | it is the named release of `LANE_LIVE`, which stops being final; its `waiting.rs` line is the hold's line |
| #2202 `turn waiting --on` | the verb, the three targets, `wait-cleared`, `wait_max_hours`, the one card | the wait is the row `build/waiting-on`; `drive/wait.rs`'s check is the body of `await-target`; the string match in `drive.rs` goes with the old pass |
| #2203 `done --no-change --dup` | all of it | nothing: it ends the issue, so no step is left |

## Consequences

- **Every line has three parts**: what is due and whose move, until when, what then. `no waiting line`,
  `nothing to do (queued)` and a card for a slow start cannot be printed.
- **Behaviour that changes against the flow-table ADR**: a start never climbs the ladder; `LANE_LIVE` is a hold
  with a limit, not final; `Queued` is gone; "three tries everywhere" is everywhere but starts.
- **The log gets quieter.** A start refused the same way every pass (2,475 `IN_FLIGHT_CAP` lines in two hours,
  drive-skip's count) is one `row-held`.
- **Drive-skip's `due` has one source**: the earliest deadline of the fleet's steps.
- **A new refusal code, guard or wait is one file** in `crates/core/flow/code/`. #2227 and #2166 touch no
  shared list.
- **Cost.** `board` runs `decide` for every open issue of every fleet in each pass and each `waiting`: about
  400 pure calls on a sample the pass loads anyway.
- **`src/`**: about +250 (`flow/board.rs`, the step's fields, the code loader) and the start count moved, not
  copied. Slice 6 then also deletes `drive/retry.rs`, the string match that calls `drive/wait.rs` and
  `starts::snapshot`, beside the files the flow-table ADR lists.
- **Risk: the shadow data in hand describes the old shape.** #2085's report at filing has 142 `queued/start`
  action lines and 96 escalations that this model removes by construction. That is why the shadow slice runs
  first: after it, any `issue/queued/start` escalation group left is a finding.

## Order

1. Now: #2219, #2205, #2202, #2203 as they are. #2129 closed with its evidence.
2. #1962, the live view's cut-over, as it is.
3. **The shadow slice (new issue).** `Step` with `now`, `deadline`, `exit`; `Hold` and `Release`; the code
   folder, `outcomes.toml` deleted; the start count in `flow::episode`, called by `respawn::guard` too so
   there is one; `flow::board`, which plans from steps beside today's admission and logs a `flow-disagree`
   where the two differ; `Turn::Waiting`, `build/waiting-on`, `await-target`, `repair`; `row-held` marked
   `shadow`; the walk test; `waiting --flow` prints deadline, exit and hold. No behaviour changes.
4. #2227 and #2166, any time after #2219. Before step 3 they edit `outcomes.toml` and the rank key; after it,
   one code file and the rank key.
5. #2085 amended: the cut-over. Closes #2064, #2042, #2083.
6. Slice 6 of the flow-table ADR, as planned, with those three added to its list.

## Open questions for the owner

1. **No alert per held start.** #2064 asks for one `stall` alert or card when a restart has not started after
   `stall_minutes`. Under the model the issue's line names its holder, and the holder (the host) gets the one
   card after `host_wait_minutes`. That is #1997's rule and `starts-down`'s. Recommend: accept. The
   alternative, an alert per held issue, brings back the cards #2042 reports.
2. **The shadow slice as its own issue.** Recommend: the orchestrator files it on approve, queued after #1962,
   blocking #2085, with three days in shadow before #2085's report is taken. The alternative is to fold it
   into #2085: one larger PR whose shadow report predates the shapes it cuts over to.

## `.drover/arch.toml` lines

The central list this converts is `crates/core/flow/outcomes.toml`: it becomes the folder
`crates/core/flow/code/`, one file per code, and is deleted in the same PR (the shadow slice). The folder is
already collected, so that PR adds no line:

```toml
[[collect]]
dir = "crates/core/flow"
glob = "**/*.toml"
```

#2085 adds two bans beside the flow-table ADR's; slice 6 drops their `except` lines with the files they name:

```toml
[[ban]]
pattern = "startable("
paths = ["crates/core/src/schedule.rs", "crates/core/src/starts.rs", "crates/core/src/flow/**"]
except = ["crates/core/src/flow/shadow.rs"]
reason = "#2228: a start candidate is a flow::Step that needs a slot, never the queue's own list"

[[ban]]
pattern = "schedule::plan("
paths = ["crates/core/src/**"]
except = ["crates/core/src/schedule.rs", "crates/core/src/flow/board.rs", "crates/core/src/starts.rs"]
reason = "#2228: only flow::board and schedule::admit plan the start slots (starts.rs: flow = \"legacy\", until slice 6)"
```

`respawn.rs` and `pending.rs` are frozen by #2085 as the flow-table ADR already says; #2085 adds
`"crates/core/src/drive/retry.rs"` to that `frozen` list.

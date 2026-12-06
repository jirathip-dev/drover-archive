# ADR: drive-state — one state model for drive (#2228)

## Summary

Decision: the flow table owns each open issue's one current step. The start scheduler only shares out start slots among the steps that need one, and the live view is the sample both read. A step cannot be built without a deadline and an exit: at the deadline drive retries, hands the issue up (its orchestrator once, then one owner card) or holds it with a named release. What clears by itself (a slot, a host, another issue, a release, CI, a backoff) is a hold and never the issue's own owner card. A failed start is never a card. New drive behaviour is a flow-table row, a code file or an action's own file, never a line in the drive file. Steps never wait on each other (q5331): starts, reviews and CI reruns are fire-and-forget, read back on a later pass; a merge stays one at a time per repo; a start with no report in 5 minutes is a failed start; per-host admission and a fleet's pass stop running one at a time; a start that can't run never holds back the others (#2440).
Slices: one in this issue, beside this folder: the amendment q4989 (a logged lane whose terminal is gone is a failed start, not `LANE_LIVE`) with its regression test. The amendment q5331 is decided here (decision 9) and lands in #2085 (the fire-and-forget pass, the 5-minute failed start, the merge per repo) and #2227 (parallel admission); #2440 lands as it is. The rest lands in the children, filed as one epic (#2233), in this order: #2219, #2205, #2202 and #2203 as they are; #1962; the shadow slice #2232 (the step's new shape, the holds, the start count, the scheduler fed from steps); then #2085 amended, which closes #2064, #2042 and #2083. #2227 and #2166 keep their specs, a line or two amended. #2129 is closed: it was already fixed. Outside the epic, #2220 (PR adoption), #2158 (the spike) and #2229 (the job role) each gain one line that fits them to the model.
Open questions: none. The owner accepted both on approve (2026-12-03): a held start gets no alert of its own, and the shadow slice is its own issue.

## Status

Approved by the owner on 2026-12-03 (decision q4942, then q4989), amended 2026-12-06 (q5331: steps don't wait on
each other, decision 9), with the amendments folded in here: both open questions
accepted; new drive behaviour goes in as rows and code files, never in `drive.rs`; #2220, #2158 and #2229 fit as
"The rethink's new behaviour" says; the children are one epic. Written against staging `161f57ac73`.

It amends `docs/architecture/flow-table/` (decisions 3 and 4, `Outcome`, `Step`); everything there that this
page does not name stays. Read `usage.md` first, then this, `shapes.md`, `boundaries.md`.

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
- **Steps wait on each other.** Three waits, beside #2440's head-of-line:
  1. A fleet's pass runs its steps one after another: a spawn waits for its prompt to land before the next issue's
     step runs, so one slow start holds every step behind it.
  2. Per-host admission runs one at a time: `admit-<host>.lock` (`drive::admit`) lets one pass admit a spawn on a
     host and refuses every other `SPAWN_PENDING: another pass is admitting a spawn on <host>`.
  3. A start that never reports is found late: the spawn marker goes stale after `spawn_pending_max_secs` (300 s),
     but `drive/retry.rs`'s `stuck_start` counts it as failed only after `stall_minutes` (30).
  A merge is one at a time per fleet (`merge-<fleet>.lock`), which is right, but two fleets on one repo do not share it.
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
8. **New behaviour is a row, a code file or an action's own file, never a line in `drive.rs`.** A new step of
   an issue is a row in `crates/core/flow/`. A new "not yet" is a file in `crates/core/flow/code/`. A new effect
   is an `Action` whose code is a file of its own, called from its arm in `flow::act`. `drive.rs` takes the
   pass and walks the board (`usage.md`) and learns nothing new. Check: its size baseline (2,133 lines, `pass`
   363), which a PR that touches the file must lower; slice 6 puts a cap in the baseline's place (the last
   section).
9. **Steps don't wait on each other** (q5331, 2026-12-06).
   - **Fire-and-forget.** An action that starts something drive does not finish itself (a lane start, a review
     lane's start, a CI rerun) returns `Outcome::Started` as soon as it is launched. Drive moves to the next step;
     the step is `Wait`, with the result read from the log or the PR cache on a later pass (`spawn` confirmed,
     `spawn-error`, a check run with a runner). The launched start runs as its own kick (`kick-<fleet>-<n>.lock`),
     never inside the pass.
   - **A start's deadline is 5 minutes.** A start in flight has the deadline of its spawn marker,
     `spawn_pending_max_secs` (300 s, today's stale marker). No report by then is a failed start, counted at once
     when the marker is swept (`stale-marker`): the start count's backoff, at `respawn_max` the repair, then the
     quiet hold. `stuck_start`'s extra `stall_minutes` wait goes. A CI rerun's deadline is `ci_start_minutes`, its
     exit the row's next action.
   - **One merge at a time per repo.** A merge runs under the repo's lease, `merge-<repo>.lock` (today
     `merge-<fleet>.lock`, so two fleets on one repo share it after the change). A second ready issue of the same
     repo is held `IN_FLIGHT` (release `At`, the lease's end; limit `gate_clock::lease_secs`), naming the issue
     that merges. Other repos' merges and every other step go on.
   - **Admission is parallel.** `admit-<host>.lock` goes. A slot is the lease `spawn-<fleet>-<n>.pending` taken
     with one compare-and-take whose test counts the host's live markers against its room (`db::take`), so two
     passes admit on one host at once up to its room and never past it; a pass that loses the race gets the hold
     `SPAWN_PENDING` naming who has the slots.
   - **A fleet's pass does not run its steps in order.** It walks the board, launches each due action and returns;
     no action waits for another issue's. A merge is the one action that waits for its own result, under its
     repo's lease, and it holds nothing but that lease.
   - **A start that can't run never holds back the others** (#2440). A refused or held start is a hold on its own
     step; the walk goes on to the next step. Nothing in the walk breaks or returns on a hold.
   - Where it is enforced: `Outcome::Started` is the only result of a start action, so `act` has no start to
     wait on; the walk test (`usage.md`) gains the `in flight` node; a regression test through a real drive pass on
     the fake clock: two due starts, the first's spawn never reports, the pass logs both `spawn` events, and at
     300 s the first counts one failed start; #2440's own test for head-of-line stays.

## Escalation: what happens when a deadline passes

Who can end the wait decides it (`boundaries.md` has the chart).

| The wait | Ends by | Limit | Then |
|---|---|---|---|
| no start slot | a slot frees | the slot's: a stale lease is dropped | the action is due again |
| host busy, full, low on memory or disk, offline, signed out, its runtime down | the host | `host_wait_minutes`, on the host | one card for the host (thread first), none per issue |
| a blocker, a serial group, the churn guard, a fleet's lane cap | the named issues land | theirs | a blocker that can no longer land goes up the ladder |
| a failed start | the backoff's time | `respawn_max` in the window | one repair, then the quiet hold |
| a held start (#1997) | an edit, a new build, the host back, a spawn by hand | `start_hold_hours` | one more start; never a card |
| a start in flight: launched, no report yet (q5331) | the lane's `spawn` or `spawn-error` | `spawn_pending_max_secs` (5 min) | a failed start, counted at once: backoff, repair, the quiet hold; never a card |
| a CI rerun in flight (q5331) | a check run gets a runner | `ci_start_minutes` | the row's next action |
| another issue of the repo is merging (q5331) | its merge ends | the merge lease's | the merge is due again; one at a time per repo |
| a terminal in the way with no logged lane (#2205) | the sweep adopts or closes it | `start_minutes` | a failed start; still in the way: the ladder |
| a logged lane whose terminal is gone (#2228, q4989) | the next start | none: it is not a wait | a failed start: the start replaces it and counts it, no card; never `LANE_LIVE` |
| a lane's `turn waiting --on` (#2202) | the issue lands, the tag exists, CI gets a runner | `wait_max_hours` | one owner card, once per wait |
| a rate limit | its reset | `stall_minutes` after it | respawn, then the ladder |
| CI not started or running | CI | `ci_start_minutes`, `ci_stuck_minutes` | unstick, a fix round, then the ladder |
| a lane's `turn blocked`; a final refusal; three failed tries of an action that is no start | a person | none | the ladder now: the orchestrator once, then one owner card |
| an open owner card (#2220's adopt-or-ignore and #2158's promote-or-drop too); `parked`; a paused fleet | the owner | none | a reminder for the card; nothing else |
| a spike's time box (#2158) | the lane ends its turn | the time box | the promote-or-drop ask, once |
| the issue is already fixed or a duplicate (#2203) | the lane: `done --no-change --dup` | none | closed; no step is left |

So a lane ends a turn with the verb that says which case it is: `turn waiting --on` clears by itself, `turn
blocked` needs a person, `done --no-change --dup` is finished.

## The children

| Issue | Rule it breaks, or its part | Verdict | The amended line |
|---|---|---|---|
| #2085 the flow ladder's cut-over | it is where the model goes live | **amend** | below |
| #2166 the score | orders the candidates | **amend**, one line | item 6 gains: "A candidate is an issue whose flow step needs a start slot (`docs/architecture/drive-state/`). The score takes the `fleet_priority` tier's place in `schedule::rank`; `drover next` prints the plan's first candidate of the fleet. A blocked issue's step is held on its blockers, so it is no candidate and has no score." |
| #2227 host-driven starts | changes who may be admitted | **amend**, three lines | item 1 gains: "Admission counts the issues whose lane fact is running (`flow::facts`), not the states marked `in_flight`." Item 1 also gains (q5331): "Admission runs in parallel: `admit-<host>.lock` goes, and a slot is the lease `spawn-<fleet>-<n>.pending` taken by one compare-and-take that counts the host's live markers against its room, so passes admit on one host at once and never past its room." Item 3 gains: "`CHURN_GUARD` is one code file (release: the repo's open PRs from first starts land; limit: theirs) that replaces `IN_FLIGHT_CAP`'s; the scheduler applies it to first starts and item 4's line is the hold's." |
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
- (q5331) "Starts, review starts and CI reruns are fire-and-forget: `flow::act` returns `Started` once the start is
  launched as its own kick, and the pass goes on to the next step. A start with no `spawn` or `spawn-error` within
  `spawn_pending_max_secs` is a failed start, counted when its marker is swept; `stuck_start`'s `stall_minutes`
  wait goes. A regression test: two due starts, the first never reports, both are launched in one pass and the
  first counts one failed start at 300 s."
- (q5331) "A merge is one at a time per repo, under `merge-<repo>.lock`; a second ready issue of the repo is held
  `IN_FLIGHT` naming the merging issue. A fleet's pass waits on no other action."
- "`jobs::run` files, queues and kicks the issue: a job lane's first start is its `queued/start` step's, like
  any other. `crates/core/src/drive.rs` gains no line."

The epic is #2233: #2232, #2085, #2166, #2227, #2064, #2042 and #2083. #2129 is closed.

## The rethink's new behaviour

The owner's amendment: each goes in as rows and code files. None is in the epic; each gains one spec line.

| Issue | Goes in as | Its step, deadline and exit | The line it gains |
|---|---|---|---|
| #2220 PR adoption | the first part of the `start` action on `queued/start`, in a file of its own; one code file, `PR_ADOPT` | Looked up before a slot is asked for, once per issue (`pr-adopted` or `pr-ignored` on the log ends it). One linked PR by the owner or an agent: adopted, and the start goes on, on its branch. Another author's PR, or two matches: a hold on the owner, released by the card's answer ([adopt] [ignore]), with the card's reminder. It takes no slot and spends no start | "Adoption is the first part of the start action (`docs/architecture/drive-state/`), in a file of its own, before a start slot is taken. Another author's PR, or more than one match, is the hold `PR_ADOPT` (one code file; release: the owner's answer): the issue's line names the PR and its author, no slot is held and no start is counted. No line in `drive.rs`." |
| #2158 the spike | rows of its own, in a file under `crates/core/flow/issue/`; its lane's start is a start like any other | While the lane runs: the lane's move, the deadline is the time box, the exit is the action that files the promote-or-drop ask (a lane that ends early makes it due at once). Then the owner's answer is the release; promote and drop are that answer's `apply-decision` | "Its ADR builds on `docs/architecture/drive-state/`: a running spike is a flow-table row whose deadline is the time box and whose exit is the action that files the one promote-or-drop ask. Its lane starts with a slot from `schedule::admit` and the one start count. No timer of its own and no line in `drive.rs`; impl is blocked on #2085, since a row acts only after the cut-over." |
| #2229 the job role | no row: an upkeep issue's `queued/start`, with the role `job` | the start count's key is the issue and the role, so every upkeep issue counts under `job`: backoff, one repair, the quiet hold, never a card | "An upkeep issue's lane starts by its `queued/start` step with the role `job`. Its failed starts are in the one start count per issue and role (`docs/architecture/drive-state/shapes.md`); a job keeps no count, retry or hold of its own." |

What #2158's own ADR still decides: its role, its state's name, its host, the time box's `[limits]` key and what
the lane is told when the box ends. A spike opens no PR, so #2227's churn guard never holds it.

## What the four mid-review PRs keep

They land as they are. At cut-over (#2085):

| PR | Kept | Changes at cut-over |
|---|---|---|
| #2219 the scheduler | `schedule::plan`, `rank`, the one greedy walk, `Decision`, the fix of `queue::flying`, the pass order | the snapshot is built from the board's steps; `starts::snapshot`, which gathers from the queue and the fold, serves `flow = "legacy"` only and goes in slice 6; `Candidate.held` goes; `Wait` and `Held` come back as holds |
| #2205 the orphan terminal | the sweep: adopt if the prompt landed, else close and count a failed start | it is the named release of `LANE_LIVE`, which stops being final; its `waiting.rs` line is the hold's line |
| #2202 `turn waiting --on` | the verb, the three targets, `wait-cleared`, `wait_max_hours`, the one card | the wait is the row `build/waiting-on`; `drive/wait.rs`'s check is the body of `await-target`; the string match in `drive.rs` goes with the old pass |
| #2203 `done --no-change --dup` | all of it | nothing: it ends the issue, so no step is left |
| #2440 head-of-line between starts | all of it: a start that can't run never holds back the others; its test | nothing: decision 9 keeps the rule; at cut-over it is the walk's (a hold is the step's, the walk goes on) |

## Consequences

- **Drive never waits on a start.** A pass is as long as it takes to launch its due actions and run at most one
  merge per repo; a slow host, a slow prompt or a start that never reports costs that issue alone, 5 minutes, then
  one failed start.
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

1. Now: #2219, #2205, #2202, #2203 and #2440 as they are. #2129 is closed with its evidence.
2. #1962, the live view's cut-over, as it is.
3. **The shadow slice, #2232.** `Step` with `now`, `deadline`, `exit`; `Hold` and `Release`; the code
   folder, `outcomes.toml` deleted; the start count in `flow::episode`, called by `respawn::guard` too so
   there is one; `flow::board`, which plans from steps beside today's admission and logs a `flow-disagree`
   where the two differ; `Turn::Waiting`, `build/waiting-on`, `await-target`, `repair`; `row-held` marked
   `shadow`; the walk test; `waiting --flow` prints deadline, exit and hold. No behaviour changes.
4. #2227 and #2166, any time after #2219. Before step 3 they edit `outcomes.toml` and the rank key; after it,
   one code file and the rank key.
5. #2085 amended: the cut-over. Closes #2064, #2042, #2083.
6. Slice 6 of the flow-table ADR, as planned, with those three added to its list.

Beside the epic: #2229 any time. #2220 after #2232, so that its hold is a code file; it needs no cut-over,
because the old start path and the start action call the same adoption file. #2158's architect lane any time;
its impl after #2085.

## Decided by the owner (q4942, q4989, 2026-12-03; q5331, 2026-12-06)

1. **No alert per held start: accepted.** #2064's `stall` alert per restart is dropped. The issue's line names
   its holder, and the holder (the host) gets the one card after `host_wait_minutes`: #1997's rule and
   `starts-down`'s.
2. **The shadow slice is its own issue: accepted.** It is #2232, queued after #1962 and blocking #2085, with
   three days in shadow before #2085's report is taken.
3. **New behaviour never goes in `drive.rs`** (decision 8), and #2220, #2158 and #2229 fit as the table above says.
4. **The children are one epic**, #2233.
5. **A logged lane whose terminal is gone is a failed start, not `LANE_LIVE`** (q4989): the start replaces it
   (a `supersede`) and the start count counts it, with no card. It lands in this PR with its regression test,
   `crates/cli/tests/respawn_loop.rs`'s `a_logged_lane_whose_terminal_is_gone_is_a_failed_start_not_lane_live`
   (the #2228/#2158 stall of 2026-12-03).
6. **Steps don't wait on each other** (q5331, 2026-12-06): decision 9. Starts, review starts and CI reruns are
   fire-and-forget; a merge stays one at a time per repo; a start with no report in 5 minutes is a failed start;
   per-host admission and a fleet's in-order pass stop blocking; #2440's head-of-line rule stays. It lands in
   #2085 and #2227, each with the amended line above.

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

`crates/core/src/drive.rs` stays in `shared`. Until slice 6 its entries in `.drover/arch-baseline.txt`
(`drive.rs 2133`, `drive.rs:pass 363`) are decision 8's check: a PR that touches the file must lower them, so
the file only shrinks. Slice 6 deletes the pass body, which takes the file under the general cap and
its entries out of the baseline, so the same PR adds a cap of the file's own, as `serve/screens/mod.rs` has
(#1911):

```toml
[[size]]
paths = ["crates/core/src/drive.rs"]
max_file_lines = N   # N: the file's line count after slice 6's delete, rounded up to the next 50
```

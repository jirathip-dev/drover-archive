# drive-state: how the callers read (#2228)

Sketches of the code once #2085 has cut over. Names are the ones `shapes.md` defines.

## Drive: a fleet's pass

```rust
let Some(pass) = drive::Pass::take(ctx, r, fleet)? else { return Ok(()) };
let seen  = flow::facts::Seen::load(ctx, cfg)?;                // one sample: the live view, the PR cache, the log
let board = flow::board(flow::table()?, &seen, cfg, ctx.now);  // every open issue of every fleet: decide, then plan
for (issue, step) in flow::order(board.of(fleet)) {
    if let Now::Due(action) = step.now {
        flow::act(&pass, cfg, r, out, (issue, step), action)?;  // Done, Started, a try spent, or a hold logged
    }                                                           // Wait and Held: nothing to run; the step says until when and what then
}                                                               // no arm waits on a start, and none breaks the walk
}
pass.due_at(board.next_deadline(fleet));                        // drive-skip's record: the earliest deadline of the fleet's steps
```

- `board` is pure: the same sample gives the same steps and the same plan. It runs `decide` for every open
  issue, works out the holds that need a second issue (a blocker, a serial group, a paused fleet), then gives
  `schedule::plan` the steps whose action needs a start slot. A step the plan does not admit comes back
  `Held`, naming who has the slot.
- There is no second list of "what wants to start". A candidate is a step; `queue::startable`, the
  `SPAWN_PENDING` lines of an older pass and `waiting`'s sentences are not read for it.
- A pass that acts on nothing still knows when to come back: the earliest deadline of its steps.
- Steps don't wait on each other (q5331). A start, a review start and a CI rerun are launched and `act` returns
  `Started`; the next pass reads the result from the log or the PR cache. A start with no report in
  `spawn_pending_max_secs` (5 min) is one failed start. A merge runs under `merge-<repo>.lock`, so a repo merges
  one at a time and nothing else waits for it. A held or refused start is that step's hold, and the loop goes on
  (#2440).

## The spawn arm of `flow::act`

```rust
a if a.needs_slot() => {
    let slot = match schedule::admit(pass, &seen, issue)? {     // the plan again, on the leases held now: no lock
        Admit::Slot(slot) => slot,                              // the lease `spawn-<fleet>-<n>.pending`, on a host: one compare-and-take, no admit lock
        Admit::Held(hold) => return Ok(Outcome::Held(hold)),
    };
    spawn::kick(pass, slot, step.role)                          // launched as its own kick: Started · Held (the host refused) · Final
}
```

`act` logs `row-held` once when a hold begins or its reason changes, never once a pass. A hold spends no try.
A failed start is counted in the issue's start count, not in the row's tries (`shapes.md`).

## `drover waiting`, the board, `/api/v1`

```rust
let board = flow::board(flow::table()?, &seen, cfg, ctx.now);
for (issue, step) in board.of(fleet) {
    rows.push(step.shown());
}
```

```text
acme #421  review(4)  lane none · pr red              review/start       held · SPAWN_PENDING
           → drive: start rev · no start slot on m1 (6/6), line 2 behind demo #77
             released when a slot frees · the slot's own limit: 5m
acme #14   fix(2)     lane none · turn none           build/round-start  start 2/3
           → drive: start impl · last start failed: prompt never landed
             next try in 24s · after 3: one repair, then a quiet hold
demo #174  queued     ask none                        queued/start       held · CHURN_GUARD
           → drive: start impl · churn guard L=8 (rate 0.6): #160 #161 #163 … open
             released when one of them lands
demo #88   impl       turn waiting                    build/waiting-on   held · WAITING_ON
           → lane: waits on release:acme/tool@1.4 · released when the tag exists
             limit 24h (in 21h), then one owner card
demo #90   fix(1)     lane done · turn blocked        build/lane-blocked with orchestrator t212
           → orchestrator: answers once · in 26m, then one owner card [retry] [park]
```

Every row has three parts: what is due and whose move it is, until when, and what happens then. The third line
is never empty. That is the invariant, printed.

## A child adds a refusal code: one file

#2227's churn guard, whole:

```toml
# crates/core/flow/code/churn-guard.toml
code    = "CHURN_GUARD"
release = "lands"                  # the named open PRs' issues merge or close
limit   = "holder"                 # they have steps of their own
say     = "churn guard L={l} (rate {rate}): {issues} open"
```

A hold that waits on something no other step watches needs its own limit, or the file does not load:

```toml
# crates/core/flow/code/waiting-on.toml (#2202's wait, at cut-over)
code    = "WAITING_ON"
release = "target"
limit   = "wait_max_hours"
then    = "owner"
say     = "waits on {on}"
```

## New behaviour: a row or a file, never `drive.rs`

#2220's PR adoption is the first part of the start action, before a slot is asked for. Its code is one file,
`crates/core/src/flow/act/adopt.rs`:

```rust
Action::Start => {
    let branch = match adopt::linked_pr(pass, &seen, issue)? {   // `pr-adopted` or `pr-ignored` on the log: no lookup
        Adopt::Branch(b) => b,                                   // the owner's or an agent's linked PR, else issue-<n>
        Adopt::Ask(hold) => return Ok(Outcome::Held(hold)),      // another author's, or two matches: PR_ADOPT, the card filed once
    };
    start_with_slot(pass, &seen, (issue, step), branch)          // the spawn arm above
}
```

The pass that finds the PR logs `row-held` once and files the card. From the next sample the issue is on the
owner's row, and a `drover spawn` by hand is refused `PR_ADOPT`:

```text
demo #230  queued     ask open                        queued/ask-open
           → owner: PR #2301 by another author links this issue · [adopt] [ignore]
             released by the answer · a reminder in 30m
```

#2158's spike is rows. The file's name and the state's are its own ADR's; the shape is fixed here:

```toml
[[row]]
id = "running"
when = { lane = ["working"], ask = ["none"] }
do = "wait"
owner = "lane"
timeout = "spike_minutes"          # the time box, from the lane's start
then = ["ask-promote"]             # the exit: one promote-or-drop ask; a lane that ends early makes it due at once
escalate = "owner"
say = "spike running"
```

With the ask open the step is the owner's, released by the answer, as on any `ask-open` row. Neither issue adds
a line to `drive.rs`: the pass above already runs whatever the step says.

## A reported bug becomes a test of the step

```rust
#[test]
fn a_killed_check_with_no_slot_is_held_and_starts_when_one_frees() {   // #2064
    let mut fx = Fx::review("acme", 421).lane_killed("rev").slots_full("m1");
    let step = fx.board().step("acme", 421);
    assert_eq!(step.row, "issue/review/start");
    assert!(matches!(&step.now, Now::Held(h) if h.code == "SPAWN_PENDING" && h.release == Release::Slot));
    fx.free_slot("m1");
    assert_eq!(fx.board().step("acme", 421).now, Now::Due(Action::SpawnCheck));
}
```

## The walk test

```rust
#[test]
fn every_step_ends() {
    for row in flow::table()?.rows() {
        let end = worst_case(row);        // every action fails, no release clears, nobody answers
        assert!(matches!(end, End::OwnerCard | End::OwnerHeld | End::Hold { named: true, limited: true }), "{}", row.id);
    }
}
```

From every row, assuming the worst, an issue reaches in a bounded number of tries an owner card, the owner's own
stop, or a hold with a named release and a limit. A row that loops or stops anywhere else fails the build.

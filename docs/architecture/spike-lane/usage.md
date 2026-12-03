# spike-lane: how it reads (#2158)

The callers first: the owner, the spike lane, drive, the owner's answer, and the lane that builds the real
issue afterwards. Then the acceptance tests.

## The owner starts one

```sh
drover queue herd add 77 --spike          # the default box, [limits] spike_minutes (120)
drover queue herd add 78 --spike 45m      # its own box; a bare number is an issue, so a box carries m or h
drover queue herd set 77 spike off        # still queued: an ordinary issue again
```

- From a thread: the orchestrator runs the same `queue add N --spike`. No new verb.
- From the board: a queued row's marks get a `spike` toggle beside `design`, `verify` and `repro`.
- `--spike` with `--design`, `--architect`, `--verify`, `--repro`, `--perf`, `--refactor`, `--serial` or
  `--epic` is refused `BAD_VALUE`. So is `set N spike on` on an issue that has had a lane.
- Drive starts it in queue order like any queued issue. Nothing else is typed.

```
$ drover status herd
#77  spike          herd-spike-77     1h 12m left
#78  spike-review   -                 findings in: promote or drop? (q5012)
```

## The lane (its brief, `roles/brief-spike.md`)

```
- This is a spike: the deliverable is an answer to the issue's question, never merged code.
- Your box ends at 16:40. At 16:25 you are told to wrap up. At 16:40 drover saves what is in the
  worktree, writes the note from what you left and closes your pane.
- Work on `wip/spike-77-sqlite-wal-for-the-log` only. No PR, no review, no CI. Cut corners in the code.
- Before you end: write `SPIKE.md` at the repo root, commit, push, `drover turn done`.
```

`SPIKE.md`, checked by `turn done` (`NO_FINDINGS` names what is missing):

```md
PROMOTE

## Question
Does WAL mode remove the writer stalls in the event log?

## Answer
Yes. 40 writers: p99 append 310 ms to 9 ms. One reader path needs a checkpoint call.

## Recommendation
Build it behind the existing open call; no schema change.

## Issues
### Event log: open the database in WAL mode
Marks: architect
Spec and AC of the real issue, as the owner would file it.
```

- Line 1 is `PROMOTE` or `DROP`: the lane's recommendation, as `verdict.md` starts with `PASS` or `FAIL`.
- `## Issues` is optional: one `###` per issue that promote files, at most 5. `Marks:` takes `architect`,
  `design`, `repro`, `perf`, `refactor`.
- The hook refuses a push to any other branch and `gh pr create` (`SPIKE_WIP_ONLY`). Every other lane rule
  holds: no main or production, no secrets, no containers, heavy slots, no full gate.
- `drover turn blocked|need-input|working` work as in a build lane. The box keeps running.

## Drive (one call a pass, beside the design hand-offs)

```rust
for s in states.iter().filter(|s| s.state == "spike") {
    match spike::step(ctx, cfg, r, out, &agents, s)? {
        Step::Wait { due } => pass.due_at(due),       // the next wrap or box end wakes a --due tick
        Step::Told | Step::Handed => {}
    }
}
```

```rust
pub fn step(…, s: &IssueState) -> Result<Step> {
    let Some(sp) = Spike::of(&events, &s.fleet, s.issue) else { return Ok(Step::Wait { due: None }) };
    match (sp.phase(now, limits), turn_done(&events, s)) {
        (Phase::Over, _) => close_out(ctx, cfg, r, &sp),          // save, note, ask, close the pane
        (_, true) => hand_off(ctx, cfg, r, &sp, Ended::Lane),     // note, ask
        (Phase::Wrap, false) => wrap(ctx, cfg, r, &sp),           // one prompt, once
        (Phase::Open, false) => Ok(Step::Wait { due: Some(sp.wrap_at(limits)) }),
    }
}
```

The note drover posts on the issue (the lane never comments):

```md
## Spike findings

**Question.** Does WAL mode remove the writer stalls in the event log?
**Answer.** Yes. 40 writers: p99 append 310 ms to 9 ms. One reader path needs a checkpoint call.
**Recommendation: promote.** Build it behind the existing open call; no schema change.
**Prototype.** `wip/spike-77-sqlite-wal-for-the-log` at `3f2622d` (link). Reference only, never merged.

Ended by the lane after 1h 34m of a 2h box.
```

When the box ran out with no valid `SPIKE.md`, the same note says so in place of the three parts: the box,
the last `turn` line if any, and the branch.

## The owner answers

```
herd #77 needs you (q5012): Spike #77: Yes. 40 writers: p99 append 310 ms to 9 ms. …
  The lane recommends promote. Promote files: "Event log: open the database in WAL mode" (architect).
  1 promote   2 drop
```

```sh
drover answer herd q5012 promote     # files the issues, queues them last, closes #77
drover answer herd q5012 drop        # deletes the branch on origin, closes #77
```

```rust
pub fn decide(ctx: &Ctx, cfg: &Config, r: &dyn Runner, ask: &Event, text: &str, by: &str) -> Result<()> {
    match Decision::parse(text) {
        Decision::Promote => promote::file(ctx, cfg, r, &review)?,   // issues, queue, `spike-promoted`, close
        Decision::Drop => drop_branch(ctx, cfg, r, &review)?,        // delete, `spike-dropped`, close
        Decision::Again(note) => again(ctx, (f, n), &note)?,         // open question 1
    }
}
```

`lib::answer_with` calls it for a spike ask, as it calls `design::decide` for a design ask.

## The real issue's lane

The filed issue ends with a block drover writes:

```md
## Background
From spike #77 (findings: <link to the note>). Prototype, reference only:
`wip/spike-77-sqlite-wal-for-the-log` at `3f2622d`. Write the change fresh: a PR that contains the
spike's commits is refused `SPIKE_CODE`.
```

```
$ drover turn done
REFUSED SPIKE_CODE: the PR head contains 3f2622d of wip/spike-77-sqlite-wal-for-the-log (spike #77);
spike code is never merged: rebuild the branch without it
```

## Acceptance tests

Each drives the real binary against the simulated host (`crates/cli/tests/spike.rs`), one test per line.

1. `queue add 77 --spike`, a pass: a `spike` lane on `wip/spike-77-<words>`, state `spike`, no PR looked for,
   no review started after its push, and the fleet's in-flight count unchanged.
2. `--spike 45m`: the spawn records 45; `--spike --design` and a bare `--spike 45` name the usage error.
3. `turn done` with no `SPIKE.md`, a bad first line, a missing part, 6 drafts or an unpushed head:
   `NO_FINDINGS`, nothing logged but `done-refused`.
4. `turn done` with a valid file: one note on the issue with the four parts, one ask with `promote` and
   `drop`, state `spike-review`. A second pass adds nothing.
5. The clock at box minus `spike_wrap_minutes`: one prompt, once. At the box's end with a dirty worktree and
   no `SPIKE.md`: the work is committed and pushed to the spike branch, the note says the box ran out, the
   ask is filed, the pane is closed. A respawn in between does not restart the box.
6. `promote`: each draft is filed with its Background block and queued last with its marks, `#77` is closed
   with their numbers, the branch stays. No draft: one issue, queued `--architect`. Run twice: no second issue.
7. `drop`: the branch is gone on origin, `#77` is closed, the worktree goes with the next `clean`.
8. Every seeded issue merged or closed: the next sweep deletes the kept branch. One still open: it stays.
9. A spike lane's `git push origin HEAD:issue-77` and `gh pr create`: `SPIKE_WIP_ONLY`.
10. A PR whose head has the spike's head as an ancestor: `turn done` and `merge` refuse `SPIKE_CODE`.
11. A second `--spike` issue with `max_spike = 1` and one spike running: `CAP`; it starts when the first ends.
12. The flow table's test still passes: every condition of `spike` and `spike-review` has a row.

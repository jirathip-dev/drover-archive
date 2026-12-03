# spike-lane: how it reads (#2158)

The callers first: the owner, the spike lane, the flow engine, the owner's answer, and the lane that builds
the real issue afterwards. Then the acceptance tests. `Step`, `Now`, `Outcome` and the pass are
drive-state's (`docs/architecture/drive-state/usage.md`).

## The owner starts one

```sh
drover queue herd add 77 --spike          # the box is [limits] spike_minutes (120)
drover queue herd set 77 spike off        # still queued: an ordinary issue again
```

- From a thread: the orchestrator runs the same `queue add N --spike`. No new verb.
- From the board: a queued row's marks get a `spike` toggle beside `design`, `verify` and `repro`.
- `--spike` with `--design`, `--architect`, `--verify`, `--repro`, `--perf`, `--refactor`, `--serial` or
  `--epic` is refused `BAD_VALUE`. So is `set N spike on` on an issue that has had another lane.
- Drive starts it in queue order like any queued issue. Nothing else is typed.

```text
$ drover waiting herd
herd #77  spike         lane running · turn none      spike/exploring
          → lane: explores · the box ends in 1h 12m
            then told to write up; drover closes the spike 15m later
herd #80  spike         lane running · turn none      spike/exploring      held · NO_FINDINGS
          → drive: close the spike · no findings yet: the lane was told to write SPIKE.md
            in 11m drover saves the work and posts the note itself
herd #78  spike-review  ask open                      spike-review/ask-open
          → owner: promote or drop? (q5012) · reminder in 22m
herd #79  queued        ask none                      queued/start         held · SPIKE_CAP
          → drive: start spike · 1 of max_spike 1 running: #77
            released when #77 leaves its box (1h 27m at most)
```

## The lane (its brief, `roles/brief-spike.md`)

```text
- This is a spike: the deliverable is an answer to the issue's question, never merged code.
- Your box ends at 16:40. You are told then, and at 16:55 drover saves what is in the worktree,
  writes the note from what you left and closes your pane.
- Work on `wip/spike-77-sqlite-wal-for-the-log` only. No PR, no review, no CI. Cut corners in the code.
- Before you end: write `SPIKE.md` at the repo root, commit, push, `drover turn done`.
- Stuck? Write what you found and what stopped you in `SPIKE.md`, then `drover turn done`.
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
Epic: Event log on WAL
### Event log: open the database in WAL mode
Marks: architect
Spec and AC of the real issue, as the owner would file it.
### Event log: checkpoint on the reader path
Spec and AC.
```

- Line 1 is `PROMOTE` or `DROP`: the lane's recommendation, as `verdict.md` starts with `PASS` or `FAIL`.
- `## Issues` is optional: one `###` per issue that promote files, at most 5. `Marks:` takes `architect`,
  `design`, `repro`, `perf`, `refactor`. With two or more, `Epic:` names the epic they are filed under.
- The hook refuses a push to any other branch and `gh pr create` (`SPIKE_WIP_ONLY`). Every other lane rule
  holds: no main or production, no secrets, no containers, heavy slots, no full gate.
- `drover turn blocked` ends the spike like `done`, with what is there. `turn working` keeps the box running.

## The engine (no line of it is in drive)

Drive's pass is drive-state's: it runs the due action of each step and knows nothing of a spike.

```rust
for (issue, step) in flow::order(board.of(fleet)) {
    if let Now::Due(action) = step.now {
        flow::act(&pass, cfg, r, out, (issue, step), action)?;
    }
}
```

`flow::act` gains one arm, and one call in each of two arms it has:

```rust
Action::SpikeClose => spike::close(pass, cfg, r, issue, step),
Action::ApplyDecision if spike::is_ask(ask) => spike::decide(pass, cfg, r, ask, text, by),
Action::Clean => clean(pass, cfg, r, issue).and_then(|()| spike::sweep(pass, cfg, r, issue)),
```

`flow::board`, beside its blocker and serial-group holds:

```rust
if step.row == "issue/queued/start" && item.spike {
    if let Some(running) = spike::cap(states, fleet, cfg.fleet(fleet)?.max_spike) {
        step.now = Now::Held(code::hold("SPIKE_CAP", Release::Lands(running)));
    }
}
```

The one action:

```rust
pub fn close(pass: &Pass, cfg: &Config, r: &dyn Runner, s: &IssueState, step: &Step) -> Result<Outcome> {
    let sp = Spike::of(pass.events(), s).context("no spike spawn")?;
    let wrap = cfg.limits.spike_wrap_minutes * 60;
    match (Findings::read(r, &sp.worktree, &pushed(r, &sp)?), sp.told, alive(pass, &sp)) {
        (Ok(f), _, _) => hand_off(pass, cfg, r, &sp, Note::Full(f)),          // note, ask, close the pane
        (Err(_), None, true) => tell(pass, r, &sp, wrap),                     // one prompt; Held NO_FINDINGS
        (Err(_), Some(t), true) if pass.now() < t + wrap => Ok(held(t + wrap)),
        (Err(_), _, _) => {
            save(pass, cfg, r, &sp)?;                                         // stop the lane; the wip save rules
            hand_off(pass, cfg, r, &sp, Note::after_save(r, &sp))             // full if valid now, else the stub
        }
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

When drover closed it with no valid `SPIKE.md`, the same note says so in place of the three parts: how it
ended (the box ran out, the lane went quiet, the lane's `turn blocked` line) and the branch.

## The owner answers

```text
herd #77 needs you (q5012): Spike #77: Yes. 40 writers: p99 append 310 ms to 9 ms. …
  The lane recommends promote. Promote files the epic "Event log on WAL":
  "Event log: open the database in WAL mode" (architect), "Event log: checkpoint on the reader path".
  1 promote   2 drop
```

```sh
drover answer herd q5012 promote                      # files the epic, queues its children last, closes #77
drover answer herd q5012 drop                         # closes #77; its clean-up deletes the branch
drover answer herd q5012 "try it with 200 writers"    # one more box on the same branch, the note in the brief
```

`drover answer` logs the decision; the kick that follows runs `apply-decision`:

```rust
pub fn decide(pass: &Pass, cfg: &Config, r: &dyn Runner, ask: &Event, text: &str, by: &str) -> Result<Outcome> {
    let review = Review::of(pass.events(), ask)?;                 // the `spike-findings` the ask came with
    match Decision::parse(text) {
        Decision::Promote => promote(pass, cfg, r, &review, by),  // `spike-promoted`, the issue closed
        Decision::Drop => drop(pass, cfg, r, &review, by),        // `spike-dropped`, the issue closed
        Decision::Again(note) => again(pass, &review, &note, by), // `spike-again`: queued at its place
    }
}

fn filed(pass: &Pass, cfg: &Config, r: &dyn Runner, review: &Review) -> Result<(Option<u64>, Vec<u64>)> {
    Ok(match review.drafts.as_slice() {
        [] => (None, vec![file(pass, cfg, r, &adr_issue(review))?]),      // from the note, queued --architect
        [one] => (None, vec![file(pass, cfg, r, one)?]),
        many => {
            let e = epic::file(pass.ctx(), cfg, r, &review.fleet, &review.parent(), &children(many))?;
            (Some(e.parent), e.children)
        }
    })
}
```

## The real issue's lane

The filed issue ends with a block drover writes:

```md
## Background
From spike #77 (findings: <link to the note>). Prototype, reference only:
`wip/spike-77-sqlite-wal-for-the-log` at `3f2622d`. Write the change fresh: a PR that contains the
spike's commits is refused `SPIKE_CODE`.
```

```text
$ drover turn done
REFUSED SPIKE_CODE: the PR head contains 3f2622d of wip/spike-77-sqlite-wal-for-the-log (spike #77);
spike code is never merged: rebuild the branch without it
```

## Acceptance tests

Each drives the real binary against the simulated host (`crates/cli/tests/spike.rs`), one test per line.

1. `queue add 77 --spike`, a pass: a `spike` lane on `wip/spike-77-<words>`, state `spike`, step
   `issue/spike/exploring` with its deadline at the start plus `spike_minutes`; no PR looked for, no review
   after its push, the fleet's in-flight count unchanged.
2. `--spike --design` names the usage error; a lane's own `queue add --spike` is refused by the hook.
3. `turn done` with no `SPIKE.md`, a bad first line, a missing part, 6 drafts, two drafts and no `Epic:`, or
   an unpushed head: `NO_FINDINGS`, nothing logged but `done-refused`.
4. `turn done` with a valid file: one note on the issue with the four parts, one ask with `promote` and
   `drop`, state `spike-review`. A second pass adds nothing.
5. The clock at the box's end: one prompt, once; the step is held `NO_FINDINGS` with its release
   `spike_wrap_minutes` later. At that time, with a dirty worktree and no `SPIKE.md`: the work is committed
   and pushed to the spike branch, the note says the box ran out, the ask is filed, the pane is closed. A
   respawn in between does not move the deadline.
6. `turn blocked`, and a lane quiet for `stall_minutes`: the same prompt and the same close; no owner card.
7. `promote` with one draft: it is filed with its Background block and queued last with its marks, `#77` is
   closed with its number, the branch stays. No draft: one issue, queued `--architect`. Three drafts: one
   parent with the `Epic:` title and three children, queued in draft order. Run twice: nothing filed again.
8. `drop`: `#77` is closed; the pass's clean-up deletes the branch on origin and the worktree.
9. A note as the answer: `spike-again`, state `queued` at its place; the next start has a new deadline, the
   same branch, and the note in its brief.
10. Every seeded issue merged or closed: the last one's clean-up deletes the kept branch. One still open: it
    stays. `wip prune` lists no spike branch.
11. A spike lane's `git push origin HEAD:issue-77` and `gh pr create`: `SPIKE_WIP_ONLY`.
12. A PR whose head has the spike's head as an ancestor: `turn done` refuses `SPIKE_CODE`; at `merge` it is
    final and goes up the ladder.
13. A second `--spike` issue with `max_spike = 1` and one spike running: its start step is held `SPIKE_CAP`
    naming `#77`, logged once; it starts when `#77` leaves `spike`.
14. The table test and the walk test pass with the two state files and the three code files, and the arch
    check finds no `spike::` in `drive.rs` or `drive/`.

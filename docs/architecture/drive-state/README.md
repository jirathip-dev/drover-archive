# drive-state: one state model for drive (#2228)

## Summary

Decision: the flow table owns each open issue's one current step. The start scheduler only shares out start slots among the steps that need one, and the live view is the sample both read. A step cannot be built without a deadline and an exit: at the deadline drive retries, hands the issue up (its orchestrator once, then one owner card) or holds it with a named release. What clears by itself (a slot, a host, another issue, a release, CI, a backoff) is a hold and never the issue's own owner card. A failed start is never a card. New drive behaviour is a flow-table row, a code file or an action's own file, never a line in the drive file. Steps never wait on each other (q5331): starts, reviews and CI reruns are fire-and-forget, read back on a later pass; a merge stays one at a time per repo; a start with no report in 5 minutes is a failed start; per-host admission and a fleet's pass stop running one at a time; a start that can't run never holds back the others (#2440).
Slices: one in this issue, beside this folder: the amendment q4989 (a logged lane whose terminal is gone is a failed start, not `LANE_LIVE`) with its regression test. The amendment q5331 is decided here (decision 9) and lands in #2085 (the fire-and-forget pass, the 5-minute failed start, the merge per repo) and #2227 (parallel admission); #2440 lands as it is. The rest lands in the children, filed as one epic (#2233), in this order: #2219, #2205, #2202 and #2203 as they are; #1962; the shadow slice #2232 (the step's new shape, the holds, the start count, the scheduler fed from steps); then #2085 amended, which closes #2064, #2042 and #2083. #2227 and #2166 keep their specs, a line or two amended. #2129 is closed: it was already fixed. Outside the epic, #2220 (PR adoption), #2158 (the spike) and #2229 (the job role) each gain one line that fits them to the model.
Open questions: none. The owner accepted both on approve (2026-12-03): a held start gets no alert of its own, and the shadow slice is its own issue.

## Read in this order

| File | What |
|---|---|
| `usage.md` | how the callers read: drive's pass, the spawn arm, `drover waiting`'s lines, a new code file, new behaviour as a row or a file, a bug as a test, the walk test |
| `adr.md` | the question, where it stands, options, decision, the escalation table, each child's verdict and amended line, how #2220, #2158 and #2229 fit, what the four mid-review PRs keep, the order, what the owner decided, the `.drover/arch.toml` lines |
| `shapes.md` | `Step`, `Hold`, `Release`, the code files, the start count, what the scheduler takes and gives |
| `boundaries.md` | which module may call which; a step's life; what happens at a deadline |

Approved by the owner on 2026-12-03 (decision q4942, then q4989), amended 2026-12-06 (q5331), with the
amendments folded in. It amends
`docs/architecture/flow-table/`. What this folder does not name there stays.

## The design on one screen

```text
 the sample                    one owner of "next"                 an allocator                one place that acts
 ──────────                    ───────────────────                 ────────────                ───────────────────
 the live view  ┐
 the PR cache   ├─▶ facts ─▶ decide ─▶ a step per open issue ─▶ plan: the steps that need ─▶ act ─▶ the log
 the log        ┘            (the flow table's rows)             a start slot, ranked;        (a drive pass)
                                                                 admit, or a hold
                             a step = what is due now
                                    + a deadline
                                    + an exit: retry · hand up · hold with a named release

 `drover waiting`, the board, /api/v1 and `drover next` print the same steps.
```

| Today | After |
|---|---|
| Three answers to "what next": the old ladder (which acts), the scheduler (its own candidates), the flow table (shadow) | one: the step. The scheduler allocates among steps; the live view is where facts are read |
| "Not yet" is a refusal code in five lists; the table's version has no clock and shows no holder | a hold: one file per code, a named release, a limit of its own or its holder's |
| A step can have no deadline and no action (`LANE_LIVE`, 100 minutes of nothing) | it does not build |
| The table hands a failed start to a person after three tries; the old paths back off, repair and hold in four places | one start count per issue and role: backoff, one repair, a quiet hold; never a card |
| A lane that starts and dies restarts the table's count each time | the start count runs across spawns until a push, a turn end or a verdict |
| An extended round's start has its own clock and its own list (`pending.rs`) | it is the same step as any round's start |
| A held issue shows `no waiting line`, an answered ask or `nothing to do (queued)` | every line says what is due, until when, and what then |
| A card per issue for a busy host; a card for a wait that clears by itself | one card per host; a lane's `turn waiting --on` is a hold with a 24 h limit |
| The same refusal logged every pass | logged once, when the hold begins or changes |
| New drive behaviour is more lines in `drive.rs`'s pass | a row, a code file or an action's own file; `drive.rs` may only shrink |
| A pass waits on each start; one admission per host at a time; a start that never reports counts after 30 min | starts, review starts and CI reruns are fire-and-forget; admission is parallel; no report in 5 min is a failed start; one merge at a time per repo |

## The children at a glance

| Issue | Verdict |
|---|---|
| #2219, #2205, #2202, #2203, #2440 | land as they are; `adr.md` names what each keeps |
| #2232 | the shadow slice, filed on approve; blocks #2085 |
| #2085 | amend: eight lines (two for q5331: fire-and-forget starts, the merge per repo); blocked on #2232 |
| #2166 | amend: one line (the score ranks steps; `drover next` reads the plan) |
| #2227 | amend: three lines (counts running lanes from the lane fact; parallel admission; the churn guard is one code file) |
| #2064, #2042, #2083 | no fix of their own: the model removes each; close with #2085, one line of each amended |
| #2129 | closed: fixed by #2033 |

Those but the first row and the last are the epic #2233. Outside it, one line each:

| Issue | How it fits |
|---|---|
| #2220 PR adoption | the first part of the start action, in its own file; another author's PR is a hold on the owner (`PR_ADOPT`), with no slot taken and no start counted |
| #2158 the spike | a row: its deadline is the time box, its exit the promote-or-drop ask; impl after #2085 |
| #2229 the job role | an upkeep issue's start is `queued/start` with the role `job`, in the same start count |

## Decided by the owner (q4942, q4989, 2026-12-03; q5331, 2026-12-06)

1. **No alert per held start: accepted.** The issue's line names its holder; the host that holds it gets the one
   card after `host_wait_minutes`. #2064's last AC line changes.
2. **The shadow slice is its own issue: accepted.** #2232, three days in shadow before #2085's report is taken.
3. **New behaviour is a row, a code file or an action's own file, never a line in `drive.rs`.**
4. **The children are one epic**, #2233.
5. **A logged lane whose terminal is gone is a failed start, not `LANE_LIVE`** (q4989): the start replaces it and
   counts it, no card. It lands in this PR with its regression test (the #2228/#2158 stall).
6. **Steps don't wait on each other** (q5331): starts, review starts and CI reruns are fire-and-forget; a merge
   stays one at a time per repo; no report in 5 minutes is a failed start; per-host admission and a fleet's pass
   stop running one at a time; a start that can't run never holds back the others (#2440). `adr.md` decision 9.

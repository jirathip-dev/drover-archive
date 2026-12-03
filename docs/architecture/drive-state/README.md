# drive-state: one state model for drive (#2228)

## Summary

Decision: the flow table owns each open issue's one current step. The start scheduler only shares out start slots among the steps that need one, and the live view is the sample both read. A step cannot be built without a deadline and an exit: at the deadline drive retries, hands the issue up (its orchestrator once, then one owner card) or holds it with a named release. What clears by itself (a slot, a host, another issue, a release, CI, a backoff) is a hold and never the issue's own owner card. A failed start is never a card.
Slices: none in this issue, whose PR is this folder. The work lands in the children, in this order: #2219, #2205, #2202 and #2203 as they are; #1962; one new shadow slice (the step's new shape, the holds, the start count, the scheduler fed from steps); then #2085 amended, which closes #2064, #2042 and #2083. #2227 and #2166 keep their specs, a line or two amended. #2129 closes now: it is already fixed.
Open questions: (1) a start that is held gets no alert of its own; the host that holds it gets one card: accept (it changes #2064's last AC line)? (2) file the shadow slice as a new issue that blocks #2085, three days in shadow before the cut-over: accept?

## Read in this order

| File | What |
|---|---|
| `usage.md` | how the callers read: drive's pass, the spawn arm, `drover waiting`'s lines, a new code file, a bug as a test, the walk test |
| `adr.md` | the question, where it stands, options, decision, the escalation table, each child's verdict and amended line, what the four mid-review PRs keep, the order, the questions, the `.drover/arch.toml` lines |
| `shapes.md` | `Step`, `Hold`, `Release`, the code files, the start count, what the scheduler takes and gives |
| `boundaries.md` | which module may call which; a step's life; what happens at a deadline |

It amends `docs/architecture/flow-table/`. What this folder does not name there stays.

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

## The children at a glance

| Issue | Verdict |
|---|---|
| #2219, #2205, #2202, #2203 | land as they are; `adr.md` names what each keeps |
| #2085 | amend: five lines; blocked on the new shadow slice |
| #2166 | amend: one line (the score ranks steps; `drover next` reads the plan) |
| #2227 | amend: two lines (counts running lanes from the lane fact; the churn guard is one code file) |
| #2064, #2042, #2083 | no fix of their own: the model removes each; close with #2085, one line of each amended |
| #2129 | close now: fixed by #2033 |

## Open questions

1. **No alert per held start.** #2064 asks for one `stall` alert or card when a restart has not started after
   `stall_minutes`. Under the model the issue's line names its holder, and the holder (the host) gets the one
   card after `host_wait_minutes`. That is #1997's rule and `starts-down`'s. Recommended: accept. The
   alternative, an alert per held issue, brings back the cards #2042 reports.
2. **The shadow slice as its own issue.** Recommended: the orchestrator files it on approve, queued after
   #1962, blocking #2085, with three days in shadow before #2085's report is taken. The alternative is to fold
   it into #2085: one larger PR whose shadow report predates the shapes it cuts over to.

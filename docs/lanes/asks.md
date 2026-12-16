# Asks

#1813: a lane decides every in-scope choice itself (fix rounds, ordering, already-decided specs, test or tooling
choices inside the issue's scope) and lists it in its PR body under `## Decisions`. `drover ask` is for owner topics
only: scope or feature changes, spend, security or secret trade-offs, anything touching main or production, data
deletion, a new dependency. A lane runs `drover ask <fleet> <issue> "<question>" --option … --recommend <n>` and waits
for a `DECISION <id>: <text>` prompt. #2684 / #2701: the ask always reaches a repo desk thread first: the issue's
filing/queuing thread, else the repo's most recent live drover thread, else its repo desk (created if absent or if the
old desk is archived), else the `all` desk when the fleet has no
orchestrator role of its own. The owner gets no card or push while the desk holds it. The orchestrator runs the Owner
Gate (UX, workflow or business rules; spend, security or prod data; an undecided architecture or schema contract; a
round count alone is never a yes, #3045): all no, it answers `drover answer <fleet> <id> <n> --gate "<rationale>"`, logged
`by: orchestrator-<thread> (gate)`, and the rationale lands as one line under the PR body's `## Decisions` (the
issue's when no PR is open); #3258: the lane's line carries it, `DECISION <id>: <text> — because <rationale>` (a
`--basis` answer its quote); any yes, `drover ask <fleet> --escalate <id> --gate-yes <1-3>` makes it the owner's card,
naming that question (`--gate-yes 4` is `BAD_VALUE`; an ask offering retry or one more round is never escalated: the
owner question goes as its own `drover ask <fleet> --thread <id> …`). `--gate` is refused `OWNER_ASK` on spend,
secrets, merge overrides, prod data and main; `drover extend --gate` has no round limit. The owner card is only the
fail-safe when the orchestrator cannot be started. #3045: a routed ask unanswered past `[limits] escalate_minutes`
(30) wakes its desk once more with a reminder (`desk-rewake`), never the owner.

- A lane's ask whose question and options use no owner word (`main`, `production`/`prod`, `secret`, `token`,
  `delete`, `spend`, `cost`, `$`, `dependency`, `scope`, or a plural or inflection such as `secrets`, `deleting`) is
  refused `IN_SCOPE` and nothing is logged: decide it, note it under `## Decisions`, carry on. Asks from outside a
  lane (the owner, an orchestrator) are not checked.
- There is no `--kind` any more: `--kind routine` is an unknown option. A routine ask filed before #1813 and still
  open defaults once as it did: after `[limits] ask_default_minutes` (30) `drover check` takes its recommendation,
  `by: "default"`, and the lane gets `DECISION <id>: <option> (default after 30 min, nobody replied)`.
- #2701 / #2766 / #3045: `STUCK`, `NO_VERDICT`, `LANE_ENDS` and `lane-blocked` cards, and every other card whose
  answer is retry, extend or one more round, go to the repo desk at any round, with no owner card or push. The desk
  inspects the failed gate/log, reruns CI once on infra/flake, retries or extends (`drover extend --gate`/`--basis`,
  no round limit), or escalates a real owner topic (`drover ask <fleet> --escalate #<n> --gate-yes <1-3>`). After
  `[limits] desk_triage_cap` (3) desk extends on one issue, `extend` is refused `ROOT_CAUSE` until the desk files the
  root-cause issue from its thread (`drover issue new`, on the repo that owns the cause) or closes the issue as moot.
  Unanswered past `[limits] escalate_minutes` (30), the desk is woken once more, never the owner. Only an Owner Gate
  escalation or a failed desk start puts it on the owner's card. Park and unpark stay owner-only.

A defaulted decision shows on its issue row as `decided by default: <option>` with **[change]**: answering again (also
`drover answer`) logs a new `decision` and prompts the lane, or the next lane's brief carries it. A decision
someone made is final (`ALREADY_ANSWERED`).

#584: an ask closes on every real ending, and `drover asks --all` says which: `answered` (a tap, `drover answer`,
or `answer <fleet> <id> --typed "<line>"`, which an orchestrator runs with the owner's exact line from the ask's thread,
logged `by: owner (typed)`; any other line is `NOT_TYPED`; #838: `answer <fleet> <id> <choice> --typed "<line>" --note
"<note>"` names the owner's pick, the line is then evidence only, and an approve's note also goes under the issue's
`## Amendments`; a typed answer is an `amend --basis`; #2604: the owner's own `answer <fleet> <id> <choice> --note
"<note>"` needs no `--typed` (logged `by: owner`), `--note` with no choice is `BAD_VALUE`, and a design or architect
ask with no thread of its own (a job's) is posted into the repo's desk thread, so its orchestrator can relay it), `withdrawn → q<new>` (`drover ask withdraw`, by its own
thread's orchestrator), `delivered to t<n>` or `failed` (a handoff card), `expired`, `closed: merged`, `closed: lane
gone`, `closed: superseded` (#3258: a `lane-blocked` card once the lane's `turn done` passes at a pushed head). `drover check` expires an ask open over `[limits] ask_expire_hours` (24) that nobody waits on: a thread ask
with no lane, a handoff card, an ask whose lane is no live agent. A live lane's ask never expires; `ask-waiting`
repeats for it once a day. The first `check` after #584 sweeps the log once (`asks-swept`, with the count).

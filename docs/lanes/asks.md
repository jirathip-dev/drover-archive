# Asks

#1813: a lane decides every in-scope choice itself (fix rounds, ordering, already-decided specs, test or tooling
choices inside the issue's scope) and lists it in its PR body under `## Decisions`. `drover ask` is for owner topics
only: scope or feature changes, spend, security or secret trade-offs, anything touching main or production, data
deletion, a new dependency. A lane runs `drover ask <fleet> <issue> "<question>" --option … --recommend <n>` and waits
for a `DECISION <id>: <text>` prompt. #2684 / #2701: the ask always reaches a repo desk thread first: the issue's
filing/queuing thread, else the repo's most recent live drover thread, else its repo desk (created if absent or if the
old desk is archived; attached cooee chats are never routing targets), else the `all` desk when the fleet has no
orchestrator role of its own. The owner gets no card or push while the desk holds it. The orchestrator runs the Owner
Gate (UX, workflow or business rules; spend, security or prod data; an undecided architecture or schema contract; r3 or
a dead end): all no, it answers `drover answer <fleet> <id> <n> --gate "<rationale>"`, logged
`by: orchestrator-<thread> (gate)`, and the rationale lands as one line under the PR body's `## Decisions` (the
issue's when no PR is open); any yes, `drover ask <fleet> --escalate <id> --gate-yes <1-4>` makes it the owner's card,
naming that question. `--gate` is refused `OWNER_ASK` on spend, secrets, merge overrides, prod data and main, and
`drover extend --gate` past review round 3. The owner card is only the fail-safe when the orchestrator cannot be
started or when a routed ask stays unanswered past `[limits] escalate_minutes` (30), promoted once with `by: timeout`
and one line in the thread.

- A lane's ask whose question and options use no owner word (`main`, `production`/`prod`, `secret`, `token`,
  `delete`, `spend`, `cost`, `$`, `dependency`, `scope`, or a plural or inflection such as `secrets`, `deleting`) is
  refused `IN_SCOPE` and nothing is logged: decide it, note it under `## Decisions`, carry on. Asks from outside a
  lane (the owner, an orchestrator) are not checked.
- There is no `--kind` any more: `--kind routine` is an unknown option. A routine ask filed before #1813 and still
  open defaults once as it did: after `[limits] ask_default_minutes` (30) `drover check` takes its recommendation,
  `by: "default"`, and the lane gets `DECISION <id>: <option> (default after 30 min, nobody replied)`.
- #2701 / #2766: `STUCK` (at r3 or below), `NO_VERDICT`, and `LANE_ENDS` needs-human cards route to the repo desk first
  on the same path, with no owner card or push, up to `[limits] desk_triage_cap` (2) orchestrator extensions per issue.
  The desk inspects the failed gate/log, reruns CI once on infra/flake, extends (`drover extend --gate`/`--basis`), or
  escalates (`drover ask <fleet> --escalate #<n> --gate-yes <1-4>`). `STUCK` at r4+, an Owner Gate escalation, the
  triage cap, a failed desk start, or `[limits] escalate_minutes` (30) unanswered promote it to the owner card once.
  Park stays owner-only: the desk row offers no park and the owner's card keeps `[park]`.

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
gone`. `drover check` expires an ask open over `[limits] ask_expire_hours` (24) that nobody waits on: a thread ask
with no lane, a handoff card, an ask whose lane is no live agent. A live lane's ask never expires; `ask-waiting`
repeats for it once a day. The first `check` after #584 sweeps the log once (`asks-swept`, with the count).

# The flow table drives every fleet (#1649, #2085, #2710)

Each pass decides every open issue from its row in the flow table (`docs/flow.md`). Where today's pass would take
the same step, that code runs it; where they differ, the row's action runs (`flow::act`), in order: records and merges,
then prompts, then the rest, then starts. The pass logs `row-entered`, `row-tried` (a failed try, or the row's deadline
passed), `row-held` and `row-escalated`. After three tries the issue's orchestrator thread gets one ask, then, after
`escalate_minutes`, the owner one card with [retry] and [park]. A card today's paths raise (`needs-human` with no row,
keeping its code and reason) pages nobody when the issue has an orchestrator thread: the `needs-human/no-card` row takes
it to the thread first, then to the owner as one card; with no thread it is the owner's card at once and the row raises
no second. A lane's ask on an issue with a thread goes the same way (thread first, then the owner after
`escalate_minutes`), and never moves the issue to needs-human. `drover waiting` prints the row's line and `drover check`
raises `stall`, `ready-unmerged` and `orphan-issue` only once the row's deadline passed.

`[fleet.<n>] flow`, the choice of drive engine, is retired (#2710): a fleet.toml that still sets it fails to load naming the key.

`crates/core/flow/outcomes.toml` is the one list of refusal codes the drive reads: a start's soft, skipped or
disk-short refusal waits with no card, an owner-only refusal cards at once, and a refusal that repeats by design never
becomes a stuck card.

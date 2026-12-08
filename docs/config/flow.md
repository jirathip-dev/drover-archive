# fleet.toml: which drive acts, the flow table or today's (#1649, #2085)

`[fleet.<n>] flow` picks who decides each open issue's next step: the flow table (`docs/flow.md`) or today's drive.

| Value | What it does |
|---|---|
| `"on"` | each pass decides every open issue from its row. Where today's pass would take the same step, today's code runs it; where they differ, the row's action runs (`flow::act`), in order: records and merges, then prompts, then the rest, then starts. The pass logs `row-entered`, `row-tried` (a failed try, or the row's deadline passed), `row-held` and `row-escalated`. After three tries the issue's orchestrator thread gets one ask, then, after `escalate_minutes`, the owner one card with [retry] and [park]. A card today's paths raise (`needs-human` with no row, keeping its code and reason) pages nobody when the issue has an orchestrator thread: the `needs-human/no-card` row takes it to the thread first, then to the owner as one card; with no thread it is the owner's card at once and the row raises no second. A lane's ask on an issue with a thread goes the same way (thread first, then the owner after `escalate_minutes`), and never moves the issue to needs-human. `drover waiting` prints the row's line and `drover check` raises `stall`, `ready-unmerged` and `orphan-issue` only once the row's deadline passed |
| `"shadow"` (default) | today's drive acts; after each pass the table decides every issue and logs the same events marked `"shadow": true`, and each difference with today's drive as one `flow-disagree`: `action` (owner or action in one pass), `escalation` (one side reached a person and the other did not, or both more than `act_minutes` apart or at another level) or `start` (the board's start plan admits what today's admission does not, or the other way), once per issue, row and episode |
| `"legacy"` | today's drive alone, no table; goes with the old paths at slice 6 |

`crates/core/flow/outcomes.toml` is the one list of refusal codes both drives read: a start's soft, skipped or
disk-short refusal waits with no card, an owner-only refusal cards at once, and a refusal that repeats by design never
becomes a stuck card.

`drover flow report [FLEET] [--days 7]` groups the shadow's disagreements by kind, row and today's step or
`needs-human` code: count, first and last seen, the median lead or lag of the table's escalation, and three example
issues; then, per fleet and day, its respawns: `respawn` events (a lane gone or stalled) and drive's `supersede` of a
live lane.

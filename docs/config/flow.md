# The flow table drives every fleet (#1649, #2085, #2710)

Each pass decides every open issue from its row in the flow table (`docs/flow.md`). Where today's pass would take
the same step, that code runs it; where they differ, the row's action runs (`flow::act`), in order: records and merges,
then prompts, then the rest, then starts. The pass logs `row-entered`, `row-tried` (a failed try, its `why` the failing command's
message; #3323: `TIMEOUT` only when a waiting step, its own wait or its action already run, outlives its row's clock
in a pass with no act for the issue, its `why` that clock and the row's line), `row-held` and `row-escalated`. A due
action past its deadline that nothing attempted is not charged: it stays due. Today's drive runs `hand-off`,
`deliver`, `remind` and `clean` (`flow::act::TODAY`); a failed design hand-off is its act `HANDOFF_FAILED`, held
with its error and escalated only by `handoff-failed` at `escalate_minutes`. A failed try of a row's action is
tried again only after `fast_secs`, doubling to `stall_minutes` (#3059). After three tries the issue's orchestrator
thread gets one ask with [retry] and [park]; #3045: it stays the desk's at any round (unanswered after
`escalate_minutes` the desk is reminded once), and the owner gets the card only when no desk can be reached. Once
[retry] was answered for a row, the same cause (its code) at the same head retries again by itself (`row-retry` by
drive), never a second ask. #3364: an answer to a row's ask on an issue whose lane reported its turn done is typed
into that lane while it is open; with none it is only recorded and starts no lane, and a respawn refused `LANE_LIVE`
or `LANE_PROGRESSING` after such a turn raises no card. A verdict recorded at the head is the row's verdict, never its worktree file read again. A
card today's paths raise (`needs-human` with no row,
keeping its code and reason) pages nobody when the issue has an orchestrator thread: the `needs-human/no-card` row takes
it to the thread; with no thread it is the owner's card at once and the row raises
no second. A lane's ask on an issue with a thread goes the same way (the thread, reminded once after
`escalate_minutes`), and never moves the issue to needs-human. `drover waiting` prints the row's line and `drover check`
raises `stall`, `ready-unmerged` and `orphan-issue` only once the row's deadline passed.

`[fleet.<n>] flow`, the choice of drive engine, is retired (#2710): a fleet.toml that still sets it fails to load naming the key.

`crates/core/flow/outcomes.toml` is the one list of refusal codes the drive reads: a start's soft, skipped or
disk-short refusal waits with no card, an owner-only refusal cards at once, and a refusal that repeats by design never
becomes a stuck card.

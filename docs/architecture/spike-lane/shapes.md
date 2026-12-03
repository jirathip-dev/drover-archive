# spike-lane: the data shapes (#2158)

drover's log rows are JSON and a role and a state are strings. The types below are what `core::spike`
parses them into at its edge. `Step`, `Hold`, `Release`, `Outcome` and the code files are drive-state's
(`docs/architecture/drive-state/shapes.md`); nothing here changes them.

## The mark

```rust
// queue.rs: one more field on Item, folded from the `queue` event's `spike` key
pub struct Item { /* … */ pub spike: bool }
```

`queue` event data: `"spike": true`; `set N spike off` clears it. `queue_change`, the one door the CLI and
the board both use, refuses (`BAD_VALUE`) a spike item with any of `design`, `architect`, `verify`, `repro`,
`playbook`, `serial` or an epic parent, and a spike mark on an issue that has had another lane.

## The role

| | value |
|---|---|
| stage | discover, with `architect` and `design` (#2229) |
| family | `impl`: the build lane's hook rules, `drover turn`, heavy slots |
| configured as | `[fleet.<n>.role.spike]`; unset: impl's agent, model and account |
| agent | `<fleet>-spike-<issue>` |
| branch | `wip/spike-<slug>`, `<slug>` = `<issue>-<the title's first 5 words, kebab-case, at most 40 chars>` |
| base | `origin/<integration>` |
| worktree folder | `spike-<slug>` (no `wip/` level under the worktree root) |
| prompt, brief | `roles/spike.md`, `roles/brief-spike.md` |
| host | the main host |

What reads the stage, and what the family:

| The stage (discover) | The family (`impl`) |
|---|---|
| who may start it: the owner or an orchestrator; a lane's `queue add --spike` or `spawn … spike` is refused | the hook's rule set: edits in its worktree, targeted tests, `deny_commands`, no full gate |
| the main host (`DESIGN_MAIN_ONLY` for any other) | `drover turn` |
| no `IN_FLIGHT_CAP`, churn guard or `SERIAL_BUSY` at its start | heavy slots for its builds |
| one owner ask at its end; no part in `verdict` or `merge` | the agent when its own role is unset |
| the board's stage label | |

## The spike, read from the log

```rust
/// An issue's current stay in `spike`: from its first `spawn` with role `spike` since it last
/// was `queued`. A respawn never restarts it.
pub struct Spike {
    pub fleet: String,
    pub issue: u64,
    pub agent: String,
    pub branch: String,
    pub worktree: String,
    pub started: u64,           // that first spawn's time: the box's clock
    pub told: Option<u64>,      // when `spike-close` told the lane to write up (its `row-held`), in this stay
    pub note: Option<String>,   // the owner's note that sent it back, for the brief
}

impl Spike {
    pub fn of(events: &[Event], s: &IssueState) -> Option<Spike>;
}
```

It has no phase and no deadline of its own: the step has them.

## The findings

```rust
pub struct Findings {
    pub recommend: Recommend,      // line 1
    pub question: String,          // ## Question
    pub answer: String,            // ## Answer
    pub recommendation: String,    // ## Recommendation
    pub epic: Option<String>,      // `Epic: <title>` under ## Issues; required with two or more drafts
    pub drafts: Vec<Draft>,        // ## Issues, 0 to 5
}
pub enum Recommend { Promote, Drop }
pub struct Draft { pub title: String, pub marks: Vec<Mark>, pub body: String }
pub enum Mark { Architect, Design, Repro, Perf, Refactor }

pub enum Problem {                 // `NO_FINDINGS` prints these to the lane
    NoFile,
    Unpushed { head: String },
    FirstLine,
    Missing(&'static str),         // "Question" | "Answer" | "Recommendation"
    Drafts(usize),                 // over 5
    NoEpic,                        // two or more drafts and no `Epic:` line
    DraftMark { title: String, word: String },
    Leak(String),                  // hygiene's pattern name, never the value
}

impl Findings {
    pub fn read(r: &dyn Runner, worktree: &str, head: &str) -> Result<Findings, Vec<Problem>>;
}

pub enum Ended { Lane, Stopped { why: String }, Quiet, Box }
pub enum Note { Full(Findings), Stub { last_turn: Option<String> } }   // what drover posts
pub enum Decision { Promote, Drop, Again(String) }                     // the answer, parsed once
```

## The table's two additions

```rust
// flow/table.rs
names!(Since { Entered = "entered", Heard = "heard", HostHeard = "host-heard", Reset = "reset",
               Started = "started" });        // new
names!(Action { /* … */ SpikeClose = "spike-close" });   // new; `flow::act` has no wildcard arm
```

| | meaning | source |
|---|---|---|
| `since = "started"` | the first `spawn` of the state's role since the issue last was `queued`; a respawn, a row change or a new row episode does not move it | `flow::episode`, as `Episode.started` |
| `do = "spike-close"` | end the spike: the note and the ask, or first the hold `NO_FINDINGS` | `spike::close` |

No fact is added and no fact gains a value. `spike.toml` reads `lane`, `host`, `ask` and `turn`.

What `spike-close` returns:

| The worktree and the lane | Outcome | State after |
|---|---|---|
| `SPIKE.md` valid at the pushed head | `Done`: the note posted, `spike-findings` and the ask logged, the pane closed | `spike-review` |
| not valid, the lane alive, not told in this stay | `Held`: one prompt to the lane; hold `NO_FINDINGS`, `Release::At(now + spike_wrap_minutes)` | `spike` |
| not valid, told, the time not yet reached | `Held`: the same hold, nothing sent | `spike` |
| not valid, and told with the time reached or the lane not alive | `Done`: the lane stopped, the worktree saved to the branch, the note (full if `SPIKE.md` is valid after the save, else the stub), the ask, the pane closed | `spike-review` |
| the save finds a secret | `Final { code: "SECRET_IN_WIP" }`: the ladder | `spike` |
| GitHub or git fails | `Failed`: one try | `spike` |

## The code files

Three files in `crates/core/flow/code/`, in drive-state's format. None is a line in a shared list.

```toml
# no-findings.toml
code    = "NO_FINDINGS"
release = "at"
limit   = "spike_wrap_minutes"
then    = "retry"
say     = "no findings yet: the lane was told to write SPIKE.md"
```

```toml
# spike-cap.toml
code    = "SPIKE_CAP"
release = "lands"                  # the named spikes leave `spike`
limit   = "holder"                 # each has its box as its own deadline
say     = "{n} of max_spike {max} running: {issues}"
```

```toml
# spike-code.toml
code  = "SPIKE_CODE"
final = true
```

| code | Doors | What |
|---|---|---|
| `NO_FINDINGS` | `turn done` in a spike lane (exit 3, each `Problem` named); `spike-close` (the hold) | `SPIKE.md` is missing, unpushed or incomplete |
| `SPIKE_CAP` | `flow::board`, on a `queued/start` step with the spike mark; `drover spawn … spike` by hand | the fleet's issues in state `spike` are at `max_spike` |
| `SPIKE_CODE` | `turn done` of any build lane (exit 3); `merge` (final: the ladder) | the PR head contains a spike's recorded head |
| `SPIKE_WIP_ONLY` | the hook, in a spike lane | a push to any ref but its own spike branch, or `gh pr create`. A hook refusal: `flow::act` never sees it, so it has no code file |

Each has its usage file in `roles/usage/30-refusals/`. `BAD_VALUE` gains the mark combinations.

## Limits and config

| key | default | what |
|---|---|---|
| `[limits] spike_minutes` | 120 | a spike's box: how long its lane may explore before it is told to write up |
| `[limits] spike_wrap_minutes` | 15 | how long after that drover closes the spike with what is there |
| `[fleet.<n>] max_spike` | 1 | the fleet's issues in state `spike` at once (`0`: no cap) |

Both limits get a `LIMIT_DOCS` line; `just gen` rewrites `docs/config/limits.md` and `fleet.example.toml`.

## Events

| kind | data | fold |
|---|---|---|
| `queue` (add, set) | `spike: true` | the item's mark |
| `spawn` | `role: "spike"`, `branch`, `worktree`; a later start's `note` | `queued`, `spike` → `spike` |
| `row-held` (drive-state's, passive) | `row`, `code: "NO_FINDINGS"`, `release`, `limit` | none: the record that the lane was told, and when |
| `spike-findings` | `sha`, `branch`, `agent`, `ended: "lane" \| "stopped" \| "quiet" \| "box"`, `stub`, `recommend`, `epic`, `drafts: [{title, marks}]`, `note` (the comment's URL) | → `spike-review` |
| `needs-decision` | `question`, `options: ["promote", "drop"]`, `recommend`, `kind: "owner"`, `spike: true`, `thread`, `summary`, `link` | the ask, as a design ask's |
| `spike-promoted` | `id`, `by`, `filed: [issue…]`, `parent` (the epic's, with two or more), `branch`, `sha` | → `closed` |
| `spike-dropped` | `id`, `by`, `branch`, `sha` | → `closed` |
| `spike-again` | `id`, `by`, `note` | → `queued`, at its place; the next start opens a new box |
| `spike-swept` (passive) | `branch`, `sha`, `why: "dropped" \| "closed by hand" \| "seeded issues ended"` | none: the branch was deleted |

`spike-findings` and its ask are logged in one `events::ask` call under one action id (`spike-ask` at the
head), as `design-review` and its ask are, so a second `spike-close` logs neither. Each filed issue has its
own action id, and a title that already exists is never filed again (the rule a job's filing follows).

## Filing an epic (shared with #2230)

```rust
// epic.rs
pub struct Parent { pub title: String, pub body: String }
pub struct Child  { pub title: String, pub body: String, pub marks: Vec<String> }

/// Files the parent and each child, adds the children to the epic and queues them last in the order
/// given. Run twice, it files nothing again.
pub fn file(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, parent: &Parent, children: &[Child])
    -> Result<Filed>;
pub struct Filed { pub parent: u64, pub children: Vec<u64> }
```

The parent's title is the lane's `Epic:` line and its body the findings note. What #2230 puts on a parent
(its component) it puts on in `file`, so a spike's epic gets it too. The spike issue is never the parent: it
has had a lane and is closed by the promote (`EPIC_PARENT`).

## State

Two new entries in `events::STATES`:

| state | exits | `in_flight` |
|---|---|---|
| `spike` | `spike-review`; `needs-human` and `parked` by the ladder's owner card, as from any state | no |
| `spike-review` | `closed`, `queued` (a note) | no |

`queued` gains the exit `spike`.

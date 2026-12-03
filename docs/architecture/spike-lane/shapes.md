# spike-lane: the data shapes (#2158)

drover's log rows are JSON and a role and a state are strings. The types below are what `core::spike`
parses them into at its edge; nothing outside the module reads a raw `spike` key but the queue fold.

## The mark

```rust
// queue.rs: one more field on Item, folded from the `queue` event's `spike` key
pub struct Item { /* … */ pub spike: Option<TimeBox> }

pub enum TimeBox {
    Default,          // `--spike`: [limits] spike_minutes at the first start
    Minutes(u32),     // `--spike 45m`, `--spike 4h`
}
```

`queue` event data: `"spike": true` or `"spike": 45`; `set N spike off` clears it. `queue_change`, the one
door the CLI and the board both use, refuses a spike item with any of `design`, `architect`, `verify`,
`repro`, `playbook`, `serial` or an epic parent, and a spike mark on an issue that has had a lane.

## The role

`spike` is a role string of the `impl` family (as `triage`, `lesson`, `deps` and `prune` are): `drover turn`
works, the hook's build-lane rules hold, heavy commands take heavy slots. `Fleet::role_key("spike")` is
`"impl"` when `[fleet.<n>.role.spike]` is unset, so it runs on impl's agent, model and account by default.

| | value |
|---|---|
| agent | `<fleet>-spike-<issue>` |
| branch | `wip/spike-<slug>`, `<slug>` = `<issue>-<the title's first 5 words, kebab-case, at most 40 chars>` |
| base | `origin/<integration>` |
| worktree folder | `spike-<slug>` (no `wip/` level under the worktree root) |
| prompt, brief | `roles/spike.md`, `roles/brief-spike.md` |
| host | placed as any build lane (the main host, #1691); a queue `--needs` still counts |

## The running spike

```rust
/// One spike episode of an issue, read from the log: from its first `spawn` with role `spike`
/// after the last `spike-again` (or the log's start). A respawn never restarts it.
pub struct Spike {
    pub fleet: String,
    pub issue: u64,
    pub agent: String,
    pub branch: String,
    pub worktree: String,
    pub started: u64,       // that first spawn's time
    pub box_minutes: u32,   // resolved at that spawn, kept on it
}

pub enum Phase { Open, Wrap, Over }

impl Spike {
    pub fn of(events: &[Event], fleet: &str, issue: u64) -> Option<Spike>;
    pub fn ends_at(&self) -> u64;                       // started + box
    pub fn wrap_at(&self, l: &Limits) -> u64;           // ends_at - spike_wrap_minutes
    pub fn phase(&self, now: u64, l: &Limits) -> Phase;
}
```

The box is wall-clock time from the first start. A rate limit, a host wait, a `turn blocked` or the lane's
own open ask do not stop it: at `ends_at` drover closes the spike out whatever the lane is doing.

## The findings

```rust
pub struct Findings {
    pub recommend: Recommend,      // line 1
    pub question: String,          // ## Question
    pub answer: String,            // ## Answer
    pub recommendation: String,    // ## Recommendation
    pub drafts: Vec<Draft>,        // ## Issues, 0 to 5
}
pub enum Recommend { Promote, Drop }
pub struct Draft { pub title: String, pub marks: Vec<Mark>, pub body: String }
pub enum Mark { Architect, Design, Repro, Perf, Refactor }

pub enum Problem {                 // `NO_FINDINGS` prints these
    NoFile,
    Unpushed { head: String },
    FirstLine,
    Missing(&'static str),         // "Question" | "Answer" | "Recommendation"
    Drafts(usize),                 // over 5
    DraftMark { title: String, word: String },
    Leak(String),                  // hygiene's pattern name, never the value
}

impl Findings {
    pub fn read(r: &dyn Runner, worktree: &str, head: &str) -> Result<Findings, Vec<Problem>>;
}

pub enum Ended { Lane, TimeBox }
pub enum Note { Full(Findings), Stub { last_turn: Option<String> } }   // what drover posts
```

## Limits and config

| key | default | what |
|---|---|---|
| `[limits] spike_minutes` | 120 | a spike's box when its mark names none |
| `[limits] spike_wrap_minutes` | 15 | how long before the box's end the lane is told to wrap up |
| `[fleet.<n>] max_spike` | 1 | spike lanes of the fleet running at once (`0`: no cap); over it, `CAP` |

Both limits get a `LIMIT_DOCS` line; `just gen` rewrites `docs/config/limits.md` and `fleet.example.toml`.

## Events

| kind | data | fold |
|---|---|---|
| `queue` (add, set) | `spike: true \| <minutes>` | the item's mark |
| `spawn` | `role: "spike"`, `branch`, `worktree`, `box_minutes` | `queued`, `spike` → `spike`; never sets the issue's impl branch |
| `spike-wrap` (passive) | `agent`, `ends` | none: the wrap prompt was sent |
| `spike-findings` | `sha`, `branch`, `agent`, `ended: "lane" \| "timebox"`, `stub`, `recommend`, `drafts: [{title, marks}]`, `note` (the comment's URL) | → `spike-review` |
| `needs-decision` | `question`, `options: ["promote", "drop"]`, `recommend`, `kind: "owner"`, `spike: true`, `thread`, `summary`, `link` | the ask, as a design ask's |
| `spike-promoted` | `id`, `by`, `filed: [issue…]`, `branch`, `sha` | → `closed` |
| `spike-dropped` | `id`, `by`, `branch`, `sha` | → `closed` |
| `spike-again` (open question 1) | `id`, `by`, `note` | → `queued`; the next start opens a new box |
| `spike-swept` (passive) | `branch`, `sha`, `why: "seeded issues ended" \| "closed by hand"` | none: the kept branch was deleted |

`spike-findings` and its ask are logged in one `events::ask` call under one action id (`spike-ask` at the
head), as `design-review` and its ask are, so a second pass logs neither. Each filed issue has its own action
id, and a title that already exists is never filed again (the rule a job's filing follows).

## Refusal codes

One file each in `roles/usage/30-refusals/`. `SPIKE_CODE` joins `final` in `crates/core/flow/outcomes.toml`.

| code | where | what |
|---|---|---|
| `NO_FINDINGS` | `turn done` in a spike lane | `SPIKE.md` is missing, unpushed or incomplete; names each problem |
| `SPIKE_WIP_ONLY` | the hook, a spike lane | a push to any ref but its own spike branch, or `gh pr create` |
| `SPIKE_CODE` | `turn done`, `merge` | the PR head contains a spike's recorded head; at merge a needs-human card, once per head |

`CAP` gains `max_spike`; `BAD_VALUE` gains the mark combinations and a box with no unit.

## State

Two new entries in `events::STATES`:

| state | exits | in flight |
|---|---|---|
| `spike` | `spike-review`, `queued` (lane killed), `needs-human` (the cards any lane can raise), `parked` | no |
| `spike-review` | `closed`, `queued` (open question 1) | no |

`queued` gains the exit `spike`.

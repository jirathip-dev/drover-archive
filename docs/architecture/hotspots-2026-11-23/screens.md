# The screens as one file per area (#1911)

The design of `adr.md`'s decision, drawn over staging `2df5bde8`. A pure move: no screen and no answer changes.

## How the callers read, after

A new screen or action is an arm in its own area's file. A new helper file is a `mod` line in that same file.

```rust
// crates/server/src/serve/screens/queue.rs
mod backlog;
mod card;
mod epics;
mod issue;

pub(super) const AREA: Area = Area { screen, action, owner: &[] };

fn screen(s: &Server, ctx: &Ctx, r: &Req) -> Option<Built> {
    Some(Built::Block(match r.path {
        "/screens/queue" => s.queue_screen(ctx, r.q),
        "/screens/issue" => issue::sheet(s, ctx, r.q)?,
        "/screens/verdict" => issue::verdict(&working(&ctx.state).ok()?, r.q)?,
        "/screens/backlog" => backlog::screen(s, ctx, r.q)?,
        _ => return None,
    }))
}

fn action(s: &Server, c: &Call) -> Option<Result<Answer>> {
    Some(match c.name {
        "filter" if c.screen != "events" => filter(s, c),
        "drive" => s.form_op(c.ctx, "drive", &[("fleet", c.fleet())]).map(Answer::said),
        "limit" => c.issue().and_then(|n| crate::limit::wait(c.ctx, &s.r, (&c.fleet(), n), "owner")).map(Answer::said),
        "queue" => tick(s, c),
        _ => return None,
    })
}
```

An arm says what the router listed by name before: whether its sheet closes, which card it removes.

```rust
// crates/server/src/serve/screens/lanes.rs
"kill" | "clean" if c.s("confirm") != "1" => Ok(Answer::Whole(wire(&s.dry_run(c.ctx, c.name, &c.s("agent"))))),
"kill" | "clean" | "close" => act(s, c).map(Answer::closing),
"stop" => act(s, c).map(Answer::said),

// crates/server/src/serve/screens/cards.rs
"run-card" => run_card(s, c).map(|t| Answer::said(t).gone(format!("run-{}", c.block))),
"later" => s.hide_card(c.ctx, c.who.by(), c.values).map(Answer::Whole),
```

The router names no route and no action. All that is left of the two lists:

```rust
// crates/server/src/serve/screens/mod.rs
let built = AREAS.iter().find_map(|a| (a.screen)(self, ctx, &req))?;
let answer = AREAS.iter().find_map(|a| (a.action)(self, &call)).with_context(|| format!("no handler for `{name}`"))??;
```

## Shapes

```rust
// crates/server/src/serve/screens/area.rs

/// A screen request: its path, its query, and whether a paired device asks.
pub(super) struct Req<'a> {
    pub path: &'a str,
    pub q: &'a Q,
    pub paired: bool,
}

/// What an area built for a path.
pub(super) enum Built {
    /// A typed block: the router adds the snapshot's age to a full screen, then puts it on the wire.
    Block(k::Block),
    /// Already on the wire, sent as built (fleets, notify, cards, hosts, threads).
    Wire(Value),
}

/// Who posted an action. Today's type, moved here from `local.rs`.
pub(in crate::serve) enum Who<'a> {
    Device(&'a str),
    Plugin,
    Local,
}

impl Who<'_> {
    pub fn by(&self) -> &str;                  // the device's label, "cooee" or "owner"
}

/// An action as posted: who asked, its name, the block and the screen it came from, its form values.
pub(super) struct Call<'a> {
    pub ctx: &'a Ctx,
    pub cfg: &'a Config,
    pub who: &'a Who<'a>,
    pub name: &'a str,
    pub block: &'a str,
    pub screen: &'a str,
    pub values: &'a Value,
}

impl Call<'_> {
    pub fn s(&self, key: &str) -> String;      // a value as text; "" when absent
    pub fn fleet(&self) -> String;
    pub fn issue(&self) -> Result<u64>;        // "no issue" when absent
}

/// What an action answers.
pub(super) enum Answer {
    /// A toast line. The router sends today's `Reply`: the removed card as its one op, the toast, `close`.
    Said { toast: String, close: bool, gone: Option<String> },
    /// The whole answer as built: a replaced screen, a dry run's sheet, a hidden card's, a host action's.
    Whole(Value),
}

impl Answer {
    pub fn said(toast: String) -> Answer;      // the sheet stays open, no card goes
    pub fn closing(toast: String) -> Answer;   // the sheet closes
    pub fn gone(self, card: String) -> Answer; // and this card is removed
}

/// One area of the screens: its routes and its actions, in its own file.
pub(super) struct Area {
    /// Its screen at the request's path; `None` when the path is not its own, or the screen has no data.
    pub screen: fn(&Server, &Ctx, &Req) -> Option<Built>,
    /// Its answer to the action; `None` when the name is not its own.
    pub action: fn(&Server, &Call) -> Option<Result<Answer>>,
    /// Its actions the owner may run though the manifest lists none of them (the thread and host actions).
    pub owner: &'static [&'static str],
}

// crates/server/src/serve/screens/mod.rs
const AREAS: &[Area] = &[
    queue::AREA, lanes::AREA, scene::AREA, events::AREA, cards::AREA, fleets::AREA, hosts::AREA, threads::AREA,
];
```

## Where today's items go

All under `crates/server/src/serve/screens/`. A helper may land in another file of its own area when the lane
reads the code; the boundaries below are the rule.

| file | from | routes | actions |
|---|---|---|---|
| `mod.rs` (the router) | `build_screen`'s frame and the age row, `screens`, `plugin`, `perform`'s permission check, `action`'s frame, `Reply`, `form_op`, `paired_screen` | none | none |
| `area.rs` | new: the six types above | | |
| `queue.rs` | `queue_screen`, `on_row`, `stats`, `counts`, `workflow` | queue, queue/done, backlog, hot, issue, verdict, workflow | filter, drive, drive-all, force, pause, top, drop, move, queue, limit, unpark |
| `queue/card.rs` | `fleet_card`, `row`, `moves`, `tree`, `view`, `picked`, `lock_row`, the hot sheet | | |
| `queue/issue.rs` | `issue_sheet`, `check_rows`, `history`, `history_rows`, `rounds`, `verdict_sheet` | | |
| `queue/backlog.rs` | `backlog`, `done_screen`, the filter chips | | |
| `queue/epics.rs` | today's `screens_epics.rs` | | |
| `lanes.rs` | the lane half of `screens_lanes.rs`, `lane_sheet`, `dry_run`, `said` | lanes, lanes/&lt;agent&gt; | stop, kill, clean, close, send |
| `scene.rs` | the scene half of `screens_lanes.rs`; `herd_tests.rs` as its `scene/tests.rs` | scene | none |
| `events.rs` | `events_screen`, `groups`, `when`, `kind_of` | events | filter, from the events screen |
| `cards.rs` | the ask, needs-human, run and health cards, `ask_sheet`, `health_sheet` | cards, ask, drive-health | answer, needs-human, run-card, config-card, later |
| `cards/later.rs` | today's `later.rs` without `gone_ops` | | |
| `fleets.rs` | today's `screens_fleets.rs` | fleets, notify | save-fleets, remove-fleet |
| `hosts.rs` | today's `screens_hosts.rs` without `weather` | hosts | host, reap, orphans (its `owner` list) |
| `threads.rs` | `THREAD_ACTIONS` (its `owner` list) and their arm | threads, threads/&lt;id&gt; (built by `serve/chat.rs`) | the thread actions, thread-signin, secret-card |
| `parts.rs` | what every area uses: `out`, `line`, `Res`, `Q`, `ticking`, `since`, `iso`, `state`, `figure`, `cut`, `section`, `rows_list`, `tile`, `list`, `weather` | | |
| `places.rs` | `places`, `page_places`, `screen_files` | | |
| `local.rs`, `pages.rs` | today's `screens_local.rs` (without `perform` and `Who`), `screens_pages.rs` | | |
| `kit.rs`, beside the folder in `crates/server/src/serve/` | today's `screens_kit.rs`; still serve's `kit`, so no caller changes | | |

- `serve.rs` mounts both with a plain `mod` line: no `#[path]` is left.
- The `filter` action is two arms: the events area's takes a call from the events screen, the queue's any other.
- The secret refusal for the terminal (a secret is entered on a paired device only) is the threads area's
  `secret-card` arm, from `c.who`.
- The permission check reads the manifest's `permitted`, then the areas' `owner` lists where it reads
  `THREAD_ACTIONS` and `HOST_ACTIONS` today.

## Who may call whom

Nothing outside the folder changes its calls: the router re-exports the names `serve.rs`, `serve/hub.rs`,
`serve/chat.rs` and `serve/tails.rs` use today (`line`, `Res`, `ticking`, `iso`, `state`, `said`, `pages`,
`page_places`, `local`).

| module | may call | may not | held by |
|---|---|---|---|
| `serve.rs`, `serve/hub.rs`, `serve/chat.rs`, `serve/tails.rs` | the router's `build_screen`, `screens`, `perform` and re-exports; serve's `kit` | an area's builder | the compiler: an area exports `AREA` and nothing else, but the two below |
| the router (`mod.rs`) | each area through `AREAS`; `kit`; `parts` | name a route; grow a `match` on either list | the `"/screens/` ban; the 300-line rule |
| an area (`queue`, `lanes`, `scene`, `events`, `cards`, `fleets`, `hosts`, `threads`) | `Server`'s methods (`queue_tab`, `lanes_tab`, `op`, `act`, `prompt`, `threads_screen`, …), core, `kit`, `parts`, `pages`, its own submodules, `area`'s types, the router's `Reply` and `paired_screen` | another area's builder or helper | the compiler: builders are private to their file |
| an area's submodule (`queue/issue.rs`, `cards/later.rs`, …) | what its area may | be called from outside its area | the compiler: a private `mod` |
| `local` (the terminal's door) | the router: `perform`, `build_screen`; `places` | an area | the compiler, as above |
| every file of the folder but four | the typed builders of `kit` | a hand-written `json!` | the `json!` ban |

The two exports beyond `AREA`: `lanes::said`, which `serve/tails.rs` uses through the router's re-export, and
`cards::undelivered`, which the lane sheet reads. An area shows another area's screen only through the router
(`paired_screen`). `serve/hub.rs` stays the one caller of `build_screen` on the request path (the
`.build_screen(` ban).

## An action's way through the router

```mermaid
stateDiagram-v2
    [*] --> posted: POST /action, or the terminal's Local
    posted --> refused: not in the manifest, and not an owner's action of some area
    posted --> asked: the router loads the config and builds the Call
    asked --> asked: the next area answers None
    asked --> unknown: no area took it
    asked --> answered: an area returns its Answer
    answered --> [*]: Said becomes the removed card, the toast and close. Whole goes out as built
    refused --> [*]: 403
    unknown --> [*]: 400, no handler
```

The order of `AREAS` decides nothing. No two areas take the same route, and the one action name two areas take
(`filter`) is told apart in both arms by the screen it came from.

# desk: how the callers read (#2349)

Sketches, not code to copy. The names are the ones `shapes.md` and `boundaries.md` use. Where a line needs blocks
work that does not exist yet, it is marked with its blocks issue (`blocks.md`: K1 to K4).

## The layout: one file says what /desk is (slice 6)

`assets/desk/layout.json`, embedded in the binary, checked by `blocks::layout::check` against drover's contract in a
test, and inlined into the shell page. The sidebar is a screen like any other; a node's `id` is its name in the hash.

```jsonc
{ "format": 1,
  "root": { "type": "nav",
    "config": { "home": "needs", "thread": "threads" },
    "slots": {
      "side":   [ { "type": "screen", "source": "drover", "id": "side", "path": "/screens/desk/side",
                    "place": { "wide": "column", "compact": "menu" } } ],
      "main":   [ { "type": "screen", "source": "drover", "id": "needs",    "path": "/screens/cards",         "label": "Needs you", "place": { "wide": "push", "compact": "strip" } },
                  { "type": "screen", "source": "drover", "id": "queue",    "path": "/screens/desk/backlog",  "label": "Backlog",   "place": { "wide": "push", "compact": "strip" } },   // slice 6: /screens/queue
                  { "type": "screen", "source": "drover", "id": "events",   "path": "/screens/desk/activity", "label": "Activity",  "place": { "wide": "push", "compact": "strip" } },   // slice 6: /screens/events
                  { "type": "screen", "source": "drover", "id": "threads",  "path": "/screens/threads",       "label": "Channels",  "place": { "wide": "push", "compact": "strip" } },
                  { "type": "screen", "source": "drover", "id": "issues",   "path": "/screens/desk/issues",   "place": "push" },
                  { "type": "screen", "source": "drover", "id": "projects", "path": "/screens/desk/projects", "place": "push" },
                  { "type": "screen", "source": "drover", "id": "lanes",    "path": "/screens/lanes",         "place": "push" },
                  { "type": "screen", "source": "drover", "id": "gates",    "path": "/screens/gates",         "place": "push" },
                  { "type": "screen", "source": "drover", "id": "scene",    "path": "/screens/scene",         "place": "push" } ],
      "detail": [ { "type": "detail", "place": { "wide": "panel", "compact": "push" } } ],
      "menu":   [ { "type": "screen", "source": "drover", "id": "commands", "path": "/screens/desk/commands", "place": "sheet", "config": { "key": "mod+k" } },
                  { "type": "screen", "source": "drover", "id": "fleets",   "path": "/screens/fleets",  "place": "sheet" },
                  { "type": "screen", "source": "drover", "id": "hosts",    "path": "/screens/hosts",   "place": "sheet" },
                  { "type": "screen", "source": "drover", "id": "notify",   "path": "/screens/notify",  "place": "sheet" },
                  { "type": "device", "id": "device", "label": "This device", "place": "sheet" } ] } } }
```

- Wide: the sidebar is a column, the picked `main` node fills the middle, a row's detail is a panel on the right.
- Compact (390): four tabs (Needs you, Backlog, Activity, Channels), the sidebar a drawer, a detail a full-screen
  push with Back. The design stage may move a tab; that is an edit to this file.
- The `detail` slot, `config.home`, `config.thread` and `config.key` are K1 and K2. Blocks fixes the exact words;
  this is how drover wants to write it. `device` is drover's one component: pairing and "enable alerts".

## The page: three lines, no drawing code (slice 6)

The shell page (`GET /desk`) is built where today's is, in the page shell. Its script is the pinned crate's bundle.

```html
<main></main>
<script type=module>
  import { mount } from "/a/<ver>/blocks.js";          // blocks::web::JS, served as a hashed asset
  import { device } from "/a/<ver>/device.js";         // web/src/device.ts: pair, alerts, the service worker
  mount({ root: document.querySelector("main"), layout: LAYOUT, url: (_, path) => path, schemes: SD.s, components: { device } });
</script>
```

`web/src/device.ts` is the pairing, push and service-worker code moved out of `main.ts`, which imports it back:
/play behaves the same and `main.ts` gets shorter. In a static export the same page passes `sources: { drover:
local({ screen: path => fetch(file(path)).then(r => r.json()), act: () => ({ toast: { title: "demo" } }) }) }`
instead of `url`, so the demo and the verify recipe need no server.

## A view: one file, added to no list (slices 3 to 12)

`crates/server/src/serve/screens/desk/views/activity.rs`. The registry `views.rs` beside the folder is written by
`just gen`; nobody edits it.

```rust
pub(super) struct Activity;

impl Desk for Activity {
    type Data = api::Events;                                   // the `/api/v1` type, old or new
    const PATHS: &[&str] = &["/screens/desk/activity"];        // the screens it answers
    const API: Option<&str> = None;                            // `events` already answers in v1.rs; a new read names itself here
    const ACTIONS: &[&str] = &[];                              // its own actions, a paired device's only

    fn read(s: &Server<'_>, ctx: &Ctx, r: &Req<'_>) -> Option<api::Events> {
        Some(s.feed_page(ctx, &Steps::ALL, r.q))               // the same function `GET /api/v1/events?step=…&before=…` calls
    }

    fn draw(d: &api::Events, r: &Req<'_>) -> k::Block {        // no server, no ctx: only what the read returned
        let rows = d.list.iter().map(|e| {
            titled(format!("act-{}", e.seq), &e.text)
                .figure(state(tone(&e.tone)))
                .value(since(e.ts))
                .tap(opens(e.opens.as_ref()))                  // sheet("/screens/issues/<fleet>/<n>") and the like
        });
        screen("activity", "Activity", vec![chips(&d.steps), grouped_by_day(d.now, rows, d.more.as_deref())])
    }
}

pub(super) const VIEW: View = View::of::<Activity>();
```

A view with a new read (`const API: Option<&str> = Some("issues")`) answers `GET /api/v1/issues` with no line in
`v1.rs`: its one fall-through arm asks the registry.

## A list the owner can drag (slice 8)

```rust
fn draw(d: &api::QueueTab, r: &Req<'_>) -> k::Block {
    let card = fleet_of(d, r.q);
    let rows = card.rows.iter().map(|q| issue_row(q).handle(q.mv).block());       // `mv`: today's "may move" flag
    let mut list = k::List::new(rows.collect::<Vec<_>>()).id("rank");
    list.reorder = Some(k::Gesture { action: "queue-order".into(), name: "order".into(), enabled: None });
    screen("backlog", "Backlog", vec![fleet_chips(d), list.block(), not_queued(card)])
}

fn act(s: &Server<'_>, c: &Call<'_>) -> Option<Result<Answer>> {
    (c.name == "queue-order").then(|| {
        let step = one_move(&queue_now(c)?, &ids(&c.values["order"]))?;           // exactly one row changed place, else STALE
        s.form_op(c.ctx, "mv", &step.fields(&c.fleet())).map(Answer::said)       // the CLI's `queue mv --top | --before N | --after N`
    })
}
```

The row moves on the phone at once; the stream's `move` op confirms it, a refusal puts it back with its line.

## The sidebar: each view brings its own links (slices 3 and 6)

```rust
// views/issues.rs (slice 7): no edit to any sidebar file
fn side(s: &Server<'_>, ctx: &Ctx) -> Vec<Entry> {
    let n = counts(s, ctx);                                            // the counts `GET /api/v1/issues` returns
    vec![
        Entry::view(10, link("In flight", "#issues?view=flight").badge(n.flight)),
        Entry::view(11, link("Queued", "#issues?view=queued")),
        Entry::view(12, link("Done", "#issues?view=done")),
    ]
}

// views/projects.rs (slice 8): a parent that opens to its epics
fn side(s: &Server<'_>, ctx: &Ctx) -> Vec<Entry> {
    let epics = open_epics(s, ctx).map(|e| link(&e.title, format!("#projects/{}/{}", e.fleet, e.parent)));
    vec![Entry::work(20, parent("Projects", "#projects", epics))]
}

// desk/mod.rs (slice 3): the one place the sidebar is built
fn sidebar(s: &Server<'_>, ctx: &Ctx) -> k::Block {
    let mut all: Vec<Entry> = VIEWS.iter().flat_map(|v| (v.side)(s, ctx)).collect();
    all.sort_by_key(|e| (e.group, e.order));
    k::Sidebar::new("drover", groups(&all)).footer(footer(&all)).block()
}
```

`views/classic.rs` (slice 6) brings the entries of today's screens: Needs you with its count, Queue, Events, Lanes,
Channels (each repo, its threads, their unread dots) and the footer. Slices 8 and 9 take its Queue and Events lines
out when Backlog and Activity take over those two ids in the layout.

## A test: one log, both encodings, the real server (every view's slice)

`crates/cli/tests/desk_activity.rs`, with its own line in a new `scripts/test-shards.d/` file.

```rust
#[test]
fn activity_shows_every_lane_step_and_opens_its_subject() {
    let s = Served::with(log().push(12).turn_end(12).gates(12, "success").fix_round(12).verdict(12, "PASS").ask(12).said("t6").merged(12));
    let api = s.get_json("/api/v1/events?step=all&n=50");
    assert_eq!(steps(&api), ["merge", "message", "ask", "verdict", "round", "ci", "turn", "push"]);
    let screen = s.get_json("/screens/desk/activity");
    assert_eq!(row_titles(&screen), texts(&api));                                  // the screen shows the read, nothing else
    assert_eq!(tap(&screen, "act-8"), sheet("/screens/prs/acme/12"));
    golden("desk/activity", &api, &screen);                                        // .json, and .keys in contract/v1 (append-only)
}

#[test]
fn the_old_events_screen_is_unchanged() { /* /screens/events against today's fixture, byte for byte */ }
```

And the routes (slices 1 and 13):

```rust
assert_eq!(s.get("/play").status, 200);                                  // slice 1: today's page, its golden unchanged
assert_eq!(s.get("/").header("location"), Some("/desk"));                // slice 13
assert_eq!(s.get("/?issue=12").header("location"), Some("/desk?issue=12"));
assert_eq!(s.get("/?scene=1").header("location"), Some("/play?scene=1"));
assert_eq!(s.get("/api/v1/lifeboat").status, 200);
```

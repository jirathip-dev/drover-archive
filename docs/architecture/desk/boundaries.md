# desk: who may call whom, and what has state (#2349)

## Modules

```
web/                                              crates/server/src/
  /desk page ── imports ──> blocks.js (the crate's)   serve.rs            the routes: /desk and /play shells, / (redirect), /stream
            └─ imports ──> device.js                 serve/hub.rs        screens built once per change; the device stream reads it
  /play page ── main.ts ──> blocks.ts (drover's)      serve/v1.rs         /api/v1; one arm hands an unknown GET to desk::data
                        └─> device.ts                 serve/screens/
                                                        mod.rs            AREAS, the router: one more entry, desk::AREA
  web/src/device.ts   pair, alerts, service worker      desk/mod.rs       Desk, View, the area's screen/action/data over VIEWS
  web/src/main.ts     today's page (shorter)            desk/views.rs     generated: the `mod` lines and VIEWS
  web/src/blocks.ts   today's renderer, /play only      desk/views/*.rs   one view each: its Data, read, draw, act
                                                      assets/desk/layout.json   what /desk is; checked against CONTRACT
```

| Caller | May call | May not |
|---|---|---|
| the /desk page | `mount` from the crate's bundle, `device` | `web/src/blocks.ts`, `main.ts`, any drawing of its own |
| `web/src/main.ts` (/play) | what it calls today, `device.ts` | the blocks bundle |
| `device.ts` | `/pair/…`, `/push/…`, the service worker | a screen, a block |
| a view's `read` | the server's read functions the `/api/v1` handlers call (`queue_tab`, `lanes_tab`, `feed`, …), core's reads | `git`, a tracker call, a db write (the request-path guard) |
| a view's `draw` | blocks' typed kinds, `kit` and `parts` | the server, `Ctx`, the log, the clock: its signature gives it none |
| a view's `act` | `form_op` (the board's own ops, the CLI verbs' code) | a core write of its own |
| `desk/mod.rs` | `VIEWS`, the hub through today's `build_screen` | a view by name |
| `serve/v1.rs` | `desk::data` for a GET it does not know | a view by name |
| core | nothing in server | |

Two changes outside the folder, each made once: `Area.owner` becomes a function, so the desk area answers for its
views' actions; `pipelines::runs::end` logs `run-done`. The lane-tail reader gains the per-sha PR read (slice 10).

The terminal Board draws the same screens through `serve::Local`. Its places do not change; a desk view shows there
when a tap leads to it (the issue and PR details, the regrouped Lanes).

## The shell's route (blocks' state; K1 and K2)

What the hash holds is all the state there is. `m` is the main screen, `d` the detail.

```mermaid
stateDiagram-v2
    [*] --> List: /desk with no hash (m = home)
    [*] --> List: a hash that names a node (m = that node)
    [*] --> ListDetail: a hash that names a node and a detail
    List --> List: a sidebar link, a tab, Back (m changes)
    List --> ListDetail: a row's sheet tap (d = that screen)
    ListDetail --> ListDetail: another row (d replaced), a tap inside the detail (d pushed)
    ListDetail --> List: Esc, close, Back
    List --> Command: ⌘K
    ListDetail --> Command: ⌘K
    Command --> List: Enter on a view or an issue
    Command --> ListDetail: Enter on an issue while a list is open
    Command --> List: Esc (back to where it was)
```

- Wide: `List` is sidebar and main; `ListDetail` adds the panel.
- Compact: `List` is one of the four tabs, or a screen opened from the drawer; `ListDetail` is the detail alone,
  with Back.
- A resize keeps the hash, so the same two screens show in the other arrangement.
- Each open screen is one key on the device stream; leaving a state closes its key.

## A drag (slice 8)

```mermaid
stateDiagram-v2
    [*] --> Resting
    Resting --> Lifted: grab a row's handle (only a row that may move has one)
    Lifted --> Lifted: move (the list previews the order)
    Lifted --> Resting: Esc or let go where it was
    Lifted --> Sent: drop (queue-order with the new order)
    Sent --> Resting: 200, queue mv is logged and the stream's move op is the truth
    Sent --> Resting: 409 with its code (STALE, not movable), the row goes back and the line shows
```

The server holds no drag state. `queue-order` is safe to send twice: an order equal to the queue now moves nothing.
A second device sees the row move through its own stream.

## `/` over the rollout

```mermaid
stateDiagram-v2
    [*] --> OnePage: today
    OnePage --> TwoNames: slice 1 (/ and /play both serve today's page)
    TwoNames --> Beside: slice 6 (/desk serves the new shell, / is still today's page)
    Beside --> Flipped: slice 13 (/ answers 302 to /desk and push taps name /desk)
    Flipped --> Beside: a revert of slice 13's one commit
```

`Flipped` is one route arm and the push URL. Nothing else depends on it, so it can be undone alone.

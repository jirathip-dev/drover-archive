# desk: the shapes (#2349)

## Routes

| Route | Today | After |
|---|---|---|
| `GET /play` | 404 | today's page: the same shell, script, style, tabs and Scene (slice 1) |
| `GET /desk` | 404 | the new shell page: the layout and the schemes inlined, blocks' bundle as its script (slice 6) |
| `GET /` | today's page | today's page until slice 13, then `302 Location: /desk` with the query kept (`no-store`); a query with `scene` goes to `/play` |
| `GET /a/<ver>/blocks.js`, `blocks.css`, `import.js`, `scan.js` | | `blocks::web`'s four files, immutable like `board.js` (slice 6) |
| `GET /a/<ver>/device.js` | | web/dist/device.js (slice 6) |
| `GET /stream`, `POST /stream/<sid>` | | the device stream, exactly as `screen-hub/shapes.md` has it (slice 2) |
| `GET /screens/<x>`, `GET /screens/<x>/stream`, `POST /action` | as now | as now; /play keeps its per-screen streams |
| `GET /api/v1/…`, `/api/v1/lifeboat`, `/pair/…`, `/push/…`, `/thread/…`, `/shot/…`, `/design/…`, `/themes/…` | as now | as now (#1658 deleted `/live` and the form `POST /`) |
| `/sw.js` | keeps one page, at the scope root | keeps `/play` and `/desk` each under its own path, never `/`; precaches both bundles; a restored fetch URL gets `/desk` after slice 13 |
| `manifest.webmanifest` | Scene shortcut `./?scene=1` | `./play?scene=1` |

Inside today's page three things name `/` and move to `/play` in slice 1: the script's "put me back on the root"
line, the redirect after a form post or a `/lane` navigation, and the service worker's page key.

## The hash on /desk

```
#<node>[/<rest>][?<query>][~<detail>]

<node>    a layout node's id in `main`: needs, queue, events, threads, issues, projects, lanes, gates, scene
<rest>    appended to the node's path:   #threads/t6            -> /screens/threads/t6
                                         #projects/acme/2351    -> /screens/desk/projects/acme/2351
<query>   the screen's query:            #issues?view=flight    -> /screens/desk/issues?view=flight
<detail>  a screen under /screens/:      #issues?view=flight~issues/acme/2349  -> the detail pane shows /screens/issues/acme/2349
```

No hash is `config.home`. A sidebar link is a plain link to such a hash, so Back, Forward, reload and a push tap need
no code of drover's. This is K1's to fix in detail; drover needs the four old ids (`queue`, `events`, `lanes`,
`threads[/<id>]`) to keep meaning what they did.

## A tap, as /desk's screens use it

| Tap | Wide | Compact |
|---|---|---|
| `sheet: "/screens/…"` | the detail pane shows it; the hash gains `~…` | a full-screen push with Back |
| `open: "/screens/…"` | replaces the pane it was tapped in, with Back | the same |
| `thread: "<id>"` | `main` goes to `config.thread`'s node, `#threads/<id>` | the same |
| `action` | `POST /action`, as today | the same |

Every existing screen already uses these four, so it works in /desk as it is.

## The view contract (Rust, slice 3)

```rust
/// One /desk view: the read `/api/v1` serves and the screen drawn from it.
pub(super) trait Desk {
    type Data: serde::Serialize;
    const PATHS: &'static [&'static str];            // screen paths it answers: itself, or as a prefix before `/`
    const API: Option<&'static str>;                 // its `/api/v1` route when the read is new; `None`: v1.rs has it
    const ACTIONS: &'static [&'static str];          // actions only it handles; a paired device's or the terminal's
    fn read(s: &Server<'_>, ctx: &Ctx, r: &Req<'_>) -> Option<Self::Data>;
    fn draw(d: &Self::Data, r: &Req<'_>) -> k::Block;
    fn act(_: &Server<'_>, _: &Call<'_>) -> Option<Result<Answer>> { None }
    fn side(_: &Server<'_>, _: &Ctx) -> Vec<Entry> { vec![] }          // its links in the sidebar
}

/// A sidebar entry a view brings: its group (views, work, channels, footer), its place in it, the link.
pub(super) struct Entry { pub group: Group, pub order: u8, pub item: k::SideItem }

/// A view as the router holds it.
pub(super) struct View {
    pub paths: &'static [&'static str],
    pub api: Option<&'static str>,
    pub actions: &'static [&'static str],
    pub screen: fn(&Server<'_>, &Ctx, &Req<'_>) -> Option<Built>,      // read, then draw
    pub data: fn(&Server<'_>, &Ctx, &Req<'_>) -> Option<Value>,        // read, then serialize
    pub act: fn(&Server<'_>, &Call<'_>) -> Option<Result<Answer>>,
    pub side: fn(&Server<'_>, &Ctx) -> Vec<Entry>,
}

impl View {
    pub const fn of<T: Desk>() -> View { /* the four fns above, made from T */ }
}

/// `screens/desk/mod.rs`: the one Area the router knows; it asks `VIEWS` (generated) in order.
pub(super) const AREA: Area = Area { screen, action, owner: OWNER };
```

`Req` is today's (`path`, `q`, `paired`). A value that needs "now" carries it (`now`, as `QueueTab` does), and an
age is a `since` the client ticks. `Data` may be an existing `/api/v1` type (Backlog's is `QueueTab`); then `API`
is `None` and `v1.rs` answers as today.

The sidebar (`/screens/desk/side`) is the area's own screen: `desk/mod.rs` collects every view's `side` entries,
sorts them by group and place, and builds one `sidebar` block. It shows only names and counts its views' reads
serve. `views/classic.rs` brings the entries of today's screens that have no view of their own.

## `/api/v1`: reads

Today's reads stay as they are and both UIs use them: `state`, `health`, `queue`, `needs`, `lanes`, `shed`, `chat`,
`thread/<t>`, `repo/<fleet>/threads`, `rows`, `events`, `issue/<fleet>/<n>`, `lane/<agent>`, `roles`, `host`,
`lessons`, `job/<id>`. New keys are only added (the v1 contract is append-only).

| Read | New or grown | Slice |
|---|---|---|
| `GET issue/<fleet>/<n>` | grown: the issue itself, beside today's verdicts | 3 |
| `GET pr/<fleet>/<n>` | new | 3; `files` in 10 |
| `GET commit/<fleet>/<sha>` | new (#2742) | 10 |
| `GET lanes` | grown: `groups` | 4 |
| `GET gates`, `GET gates/<fleet>/<run>`, `GET gates/<fleet>/<run>/kept/<step>/<file>` | new | 5 |
| `GET issues?view=&fleet=&q=&after=` | new | 7 |
| `GET events?before=<seq>&n=&step=&fleet=` | grown: paging back, `step`, `opens` | 9 |
| `GET lane/<agent>` | grown: a tool call's `edits` | 11 |

```rust
/// `issue/<fleet>/<n>`: today's keys (`verdicts`, `why`, `pending`), and the issue as drover holds it.
pub struct IssueView {
    // today: fleet, issue, verdicts, why, pending
    pub title: String,
    pub state: String,                 // the flow state, as `status` says it
    pub waiting: String,               // the `drover waiting` line
    pub labels: Vec<String>,
    pub spec: Spec,
    pub comments: Vec<Comment>,
    pub queue: Option<QueuePlace>,     // none: not queued
    pub lane: Option<String>,          // the live lane's agent
    pub pr: Option<PrLine>,            // today's type
    pub asks: Vec<AskLine>,            // open and answered, newest first
    pub epic: Option<u64>,
    pub wave: Option<WaveLink>,        // #2751: beside `epic`, a separate tag
    pub tracker: String,               // `local` or `github`: which link the one helper builds
}
pub struct Spec { pub current: String, pub amendments: Vec<String>, pub earlier: Option<String> }   // markdown; `earlier` stays folded
pub struct Comment { pub by: String, pub ts: u64, pub body: String }
pub struct QueuePlace { pub at: usize, pub of: usize, pub marks: Marks, pub blocked_by: Vec<String>, pub groups: Vec<String> }
pub struct AskLine { pub id: String, pub seq: u64, pub question: String, pub open: bool, pub answered: Option<Answered> }

/// `pr/<fleet>/<n>` (`n` the issue): its PR at the head drover last read.
pub struct Pr {
    pub fleet: String, pub issue: u64, pub pr: u64,
    pub title: String, pub base: String, pub head: String, pub sha: String, pub body: String,
    pub checks: Vec<Check>,            // the `gates` row and its legs
    pub statuses: Vec<Status>,         // drover/review, drover/verify, drover/override
    pub commits: Vec<Commit>,
    pub files: Option<Vec<FileDiff>>,  // none: not read yet for this head (slice 10)
}
pub struct Check { pub name: String, pub state: String, pub secs: Option<u64>, pub run: Option<u64>, pub tail: String }
pub struct Status { pub context: String, pub state: String, pub text: String }                     // `text`: verdict.md
pub struct Commit { pub sha: String, pub subject: String, pub ts: u64 }
pub struct FileDiff {
    pub file: String, pub from: Option<String>, pub status: String, pub adds: u32, pub dels: u32,
    pub trimmed: Option<String>,       // lockfile, generated (`*.snap`, `*.d.ts`), too-big (blocks' cap): no hunks
    pub hunks: Vec<DiffHunk>,
}
pub struct DiffHunk { pub at: String, pub old: Option<u32>, pub new: Option<u32>, pub lines: Vec<String> }

/// `commit/<fleet>/<sha>` (#2742): a commit against its first parent, read once by sha like a PR head's diff.
pub struct CommitView { pub fleet: String, pub sha: String, pub subject: String, pub files: Option<Vec<FileDiff>> }

/// #2751: `Of` a wave (`triage bundle`) and its sources; `In` an issue bundled into `wave`, `open` while the wave is.
pub enum WaveLink { Of { sources: Vec<u64> }, In { wave: u64, open: bool } }   // JSON: {"is": "of"|"in", ...}

/// `lanes`, grown (#2312): the same lanes, grouped by what their issue is doing.
pub struct LaneGroup { pub id: String, pub rows: Vec<FlowRow> }       // working, gates, next, held, owner, stuck, idle
pub struct FlowRow {
    pub fleet: String, pub issue: Option<u64>, pub role: String, pub host: String,
    pub agent: Option<String>,         // none: no live pane (gates, drive next)
    pub line: String,                  // its waiting line, from `promise::Say`
    pub t: u64,                        // since when
}

/// `gates?fleet=`: each fleet's gates and pipelines at its integration head and at each open PR head.
pub struct Gates { pub now: u64, pub rw: bool, pub fleets: Vec<GateFleet> }
pub struct GateFleet { pub fleet: String, pub head: GateHead, pub prs: Vec<GatePr>, pub flaky: Vec<Linked>, pub nightly: Vec<Linked> }
pub struct GateHead { pub sha: String, pub runs: Vec<GateRun> }
pub struct GatePr { pub issue: u64, pub pr: u64, pub sha: String, pub runs: Vec<GateRun> }
pub struct GateRun {
    pub id: u64, pub pipeline: String, pub trigger: String, pub sha: String,
    pub state: String,                 // queued, running, waiting, success, failed
    pub queued: u64, pub started: Option<u64>, pub finished: Option<u64>,
    pub card: Option<String>,          // a waiting `approve` step's run card
}
pub struct Linked { pub name: String, pub issue: Option<u64> }
/// `gates/<fleet>/<run>`: a run's steps.
pub struct GateRunView { pub run: GateRun, pub steps: Vec<GateStep> }
pub struct GateStep { pub name: String, pub state: String, pub exit: Option<i32>, pub secs: Option<u64>, pub tail: String, pub kept: Vec<String> }

/// `issues`: one row per issue of the fleets, as `status` and `waiting` have it.
pub struct Issues {
    pub now: u64,
    pub view: String,                  // flight, queued, done, all
    pub counts: BTreeMap<String, usize>,   // per view, for the sidebar's badges
    pub rows: Vec<IssueRow>,
    pub more: Option<String>,          // the next page's query
}
pub struct IssueRow {
    pub fleet: String, pub issue: u64, pub title: String,
    pub state: String, pub tone: String,
    pub view: String,                  // which saved view holds it
    pub waiting: String,
    pub lane: Option<String>, pub pr: PrLine, pub epic: Option<u64>, pub t: u64,
    pub wave: Option<WaveLink>,        // #2751: beside `epic`, each its own tag and link
    pub sha: Option<String>,           // a merged row's merge commit: its row opens the commit sheet
}

/// `events`, grown: `now`, `more` and `steps` on the answer; on each `Ev`:
pub struct Ev {
    // today's keys, and:
    pub step: Option<String>,          // push, turn, ci, round, verdict, ask, message, merge; none: not a lane step
    pub opens: Option<Opens>,
}
pub struct Opens { pub k: String, pub fleet: String, pub issue: Option<u64>, pub id: Option<String> }   // k: issue, pr, thread, ask, lane, run

/// `lane/<agent>`: a `tool` block of the transcript also carries what an edit changed.
pub struct Edit { pub path: String, pub before: String, pub after: String }
```

Which saved view holds an issue is one function of its flow state, used by `issues`, the sidebar's counts and the
terminal alike:

| View | Holds |
|---|---|
| Needs you | an open ask, a needs-human card, a run, config or secret card: today's cards, unchanged |
| In flight | impl, review(n), fix(n), verify(n), ready, or held with an open PR |
| Queued | queued or blocked, not started; its row says what holds it |
| Done | merged or closed in the last 7 days, newest first |

An issue that needs the owner shows in Needs you and stays in its state's view with the `owner` tone. No unread
state is added: a thread's unread dot is today's `thread-read` event, and Needs you is a count of what is open.

Where each lane step of Activity comes from. The steps hold every kind today's Events screen shows (merges,
verdicts, lane starts, asks), so Activity can stand in for it on /desk:

| Step | Event |
|---|---|
| push | `lane-pushed` |
| turn | `turn-end` |
| ci | `run-done`, new: one passive event when a `check` run or a pipeline run ends (`pipeline`, `run`, `sha`, `state`, the PR's issue) |
| round | `spawn`: a lane's start, so an impl, a review, a fix round, an update round, a verify |
| verdict | `verdict`, `needs-human` |
| ask | `needs-decision`, `decision` |
| message | `thread-msg` |
| merge | `merged`, `epic-landed` |

## `/api/v1`: actions

A screen's action is `POST /action`; the same op is `POST /api/v1/<op>`. Today's stay: `answer`, `extend`, `park`,
`unpark`, `override`, `card`, `config`, `drive`, `pause`, `resume`, `mv`, `set`, `qset`, `host`, `reap`, `act`,
`close`, `chat-about`, the thread ops. New:

| Screen action | Values | Runs | `/api/v1` op | Slice |
|---|---|---|---|---|
| `queue-order` | `fleet`, `order` (the issue numbers as dropped) | one `queue mv`; `STALE` unless exactly one row moved against the queue now | `mv` (today's) | 8 |
| `gate-rerun` | `fleet`, `at` (an issue or a sha) | `drover forge rerun` | `forge-rerun` (new, paired, a job) | 5 |
| `run-rerun` | `fleet`, `run` | `drover pipeline rerun` | `pipeline-rerun` (new, paired, a job) | 5 |
| `filter` (today's) | `view`, `fleet`, `step` | the screen again with that query | none | 7, 9 |

A waiting `approve` step is today's run card. The new actions are each view's `ACTIONS`: a paired device or the
terminal may run them, the manifest's list (the cooee plugin's, which #2234 removes) does not grow.

## What is read off the request path

`serve` never runs `git` or a tracker call on a request. So:

- an issue's spec and comments: the local tracker's rows in `state.db` (a read), a GitHub fleet's cached spec;
- a PR's commits and diff: read once per head sha by the background reader that feeds lane tails today, kept under
  the state folder by sha (a head never changes). Until it is there `files` is none and the screen says so; the
  stream brings it; a single or merge commit's diff (`commit/<fleet>/<sha>`, `/screens/desk/commit/<fleet>/<sha>`)
  is read and kept by sha the same way (#2742);
- a run's log tail and kept files: the files `pipeline show` reads, by path.

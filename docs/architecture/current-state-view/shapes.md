# current-state-view: tables, types and what each view holds (#1940)

Sketches, not final code. Names may change in review; which module owns what may not.

## The tables (schema 5)

`events`, `states` and `asks` keep their shape. `lanes` gains three columns. One table and one index are new,
one index is rebuilt wider.

```sql
-- lanes: a lane's rows are found by its issue or its agent, no longer by json_extract over the whole table
CREATE TABLE lanes (lane TEXT PRIMARY KEY, seq INTEGER NOT NULL, fleet TEXT NOT NULL, issue INTEGER,
    agent TEXT, json TEXT NOT NULL);
CREATE INDEX lanes_issue ON lanes (fleet, issue);
CREATE INDEX lanes_agent ON lanes (agent);

-- pulses: the newest event of each heartbeat key, and every `gone` stamp. A pointer: the event stays in `events`.
CREATE TABLE pulses (key TEXT PRIMARY KEY, seq INTEGER NOT NULL);

-- an issue's events, also by kind: a done issue's kept kinds are a seek, not a walk of its history
DROP INDEX events_issue;
CREATE INDEX events_issue ON events (fleet, issue, type);

-- fleet-level events by kind and fleet: the facts, the queue, a fleet's last pass
CREATE INDEX events_fleetwide ON events (type, fleet, seq) WHERE issue IS NULL;
```

**Upgrade** (`db::upgrade`, `user_version` 4 to 5, one transaction): add the columns and fill them from each
row's JSON, fill `pulses` with one grouped read of the heartbeat kinds, build the indexes. It reads no archive
file and does not refold: about 2 s on today's log, well inside `db_busy_secs`.

## What an append writes

`db::log` already runs in the transaction that inserts the event. It gains one step:

```text
insert the event                               events
project(ev)       the fold                     states      as today
lane(ev)          newest per lane key          lanes       as today, plus fleet, issue, agent
project_ask(ev)   asks and their endings       asks        as today
pulse(ev)         newest per heartbeat key     pulses      new: one INSERT OR REPLACE for a heartbeat kind
```

```rust
/// A heartbeat's key: only the newest event of a key matters once its issue is done. `None`: not a heartbeat.
pub fn pulse_key(e: &Event) -> Option<String> {
    PULSES.contains(&e.kind.as_str())
        .then(|| format!("{} {} {:?} {:?} {:?}", e.kind, e.fleet, e.issue, e.str("agent"), e.str("step")))
}
```

A `lane-state` whose state is `gone` also gets a row of its own (`gone <seq>`), never replaced: today's rule
keeps every one of them.

| Also keeps the tables right | How |
|---|---|
| `drover archive-events --rebuild` | `db::rebuild_in` clears and refills `states`, `lanes`, `asks` as today, and `pulses` from the events still in `events` |
| `drover archive-events` (the daily archive) | in its transaction, after its deletes: `DELETE FROM pulses WHERE seq NOT IN (SELECT seq FROM events)` |
| `drover fleet rename` | as today for `states`, `asks`, `lanes` (now the column too); `pulses` is refilled, its keys carry the fleet |
| the import of old files | ends in `rebuild_in`, as today |

## Types

```rust
// crates/core/src/view.rs (new)

/// Issues, by (fleet, issue).
pub type Keys = std::collections::BTreeSet<(String, u64)>;

/// Which events a `Log` holds.
pub enum Scope {
    /// Today's working set, rule for rule. Every caller not named in adr.md reads it.
    Working,
    /// The live view. `shown`: done issues the caller prints; they are read as lane rows and kept kinds only.
    Live { shown: Keys },
}

/// Until dropped, `events::working` on this thread returns the live view.
#[must_use]
pub struct Live(Scope);

impl Live {
    pub fn enter(state: &Path) -> Live;
    pub fn showing(state: &Path, shown: Keys) -> Live;
}

/// Until dropped, `events::working` on this thread returns the working set again: a pass's doors.
#[must_use]
pub struct Whole(Scope);
pub fn whole() -> Whole;

/// The last events every view holds whatever their kind.
pub const TAIL: u64 = 10_000;
/// The heartbeat kinds: `driven`, `kick`, `drive-pass`, `lane-state`, `conflict-predicted`, `intent`,
/// `push-sent`, `pass-slow` (today's list, moved here from the `WORKING` filter).
pub const PULSES: [&str; 8];
/// The kinds read of a done issue: `needs-decision`, `decision`, `ask-*`, `queue`, `merged`, `closed`,
/// `closed-other`, `why`, `premerge-failed`, `landed`, `revert-opened`, `revert-failed`, `reverted`,
/// `land-fix`, `land-bisect`, `job-filed`, `compacted`, `compact-undone` (today's list, moved here).
pub const KEPT: &[&str];

/// Slice 4 only: `ours` if `live()` gives the same rows, else `ours` and one `view-disagree`. remove-by: see adr.md.
pub fn compare(ctx: &Ctx, fleet: &str, ours: Waits, live: impl FnOnce() -> Result<Waits>) -> Waits;
```

`Log` (`events.rs`) does not change shape. It is cached per database file and scope, and caught up by `seq`
as today: every event appended since the last read joins it. One rule is new: when an event arrives for an
issue the log does not hold yet (an old issue reopened), that issue's history is read with it.

## Which events each view holds

A view is the union of these parts. Each part is found by a key or an index.

| Part | Found by | Working | Live |
|---|---|---|---|
| the tail: the last 10,000 events of any kind | `seq` | yes | yes |
| every event of an issue that is not done | `states.done = 0`, `events_issue` | yes | yes |
| every event but heartbeats of an issue that has an event in the tail | the tail's issues, `events_issue` | yes | yes |
| the newest heartbeat of each key, and every `gone` stamp | `pulses` | yes | yes |
| the open asks | `asks.rank IS NULL` | yes | yes |
| fleet-level events (no issue), heartbeats aside | `events_fleetwide` | **all of them**, but the messages and read marks of archived threads | **the fact kinds only** (below) |
| the kept kinds of a done issue that is not settled | `events_issue` | **every such issue** (about 1,800 today) | **the `shown` issues only** |
| lane rows | `lanes_issue`, `lanes_agent` | **every issue that is not settled** | no issue, the scope lane, issues not done or in the tail, `shown`, and every lane shed lists now |

Never in either: `build-cloned`, `build-reused`, archived rows, and the events of a settled issue outside the
tail.

So the live view is the working set less two things: fleet-level history that is not a fact, and the done
issues nobody asked about. That is the whole difference, and it is what the parity test compares.

On today's log: working set 115,000 events and 31,000 lane rows (59 MB); live view 63,000 events and about
1,000 lane rows (18 MB), before `shown`.

## The fact kinds

A fact is a fleet-level event that stays true until another event changes it. A report (an alert, a message,
a pass, a job run) is something that happened; the live view holds reports only while they are in the tail.

`crates/core/src/view/facts.rs`, one kind a line. First cut, from the readers on the moved paths:

| Kinds | Read by |
|---|---|
| `queue` | `queue::replay`: order, blockers, marks. Every moved caller |
| `blocker-closed` | `queue::released` |
| `epic` | `epic::open`: board and waiting |
| `hot-files` | `queue::hot_files`: the serial groups |
| `integration-checked` | `integration::line`: board and status |
| `pause`, `resume`, `land-paused`, `land-resumed`, `land-green`, `revert-opened`, `reverted`, `revert-failed`, `land-bisect`, `land-rerun` | `land::mark` in the scan, `land::watch` in a pass |
| `runtime-down`, `runtime-up` | `breaker::says` in the scan |
| `root-eject`, `root-gone`, `root-back` | `roots::state` |
| `host-on`, `host-off`, `usage-limit`, `signed-out` | `hosts::login_hold`, from the link's poll |
| `scope-request`, `scope-done`, `scope-started` | `scope::next` in a pass |
| `orchestrator-start`, `orchestrator-attached`, `orchestrator-detached`, `thread-new`, `thread-archive`, `thread-restore`, `thread-facts` | `lanes::join` in every lane listing; thread routing |
| `answer-undelivered`, `answer-delivered`, `answer-delivered-live` | `undelivered` |
| `self-update-paused`, `self-update-resumed`, `auto-update-failed`, `compacted`, `compact-undone` | `update::paused_line`, `drive::catch_up`, `reroot::Shas` |

A kind logged under an older name (`conductor-start`) is listed under both. The list is short on purpose:
8,800 rows today, 5,900 of them `queue`. It grows with what the owner and the orchestrators do, not with
passes. A kind missing from it shows in the parity test or in a `view-disagree`, and is added there.

Root marks that are lane rows (`root-hung`, `root-answers`) and every spawn, close and clean come with the lane
rows, not with this list.

## The loader's statement

One statement per view: a union of keyed reads of `seq`, then the rows. A sketch of the live view's:

```sql
SELECT seq, json FROM events WHERE archived = 0 AND type NOT IN ('build-cloned', 'build-reused') AND seq IN (
          SELECT seq FROM events WHERE seq > :tail
    UNION SELECT e.seq FROM states s JOIN events e ON e.fleet = s.fleet AND e.issue = s.issue WHERE s.done = 0
    UNION SELECT e.seq FROM recent r JOIN events e ON e.fleet = r.fleet AND e.issue = r.issue
                 AND e.type NOT IN (:pulses)
    UNION SELECT seq FROM pulses
    UNION SELECT seq FROM asks WHERE rank IS NULL
    UNION SELECT seq FROM events WHERE issue IS NULL AND type IN (:facts)
    UNION SELECT e.seq FROM shown k JOIN events e ON e.fleet = k.fleet AND e.issue = k.issue AND e.type IN (:kept)
) ORDER BY seq
```

`recent` is the issues of the tail's rows. The working set's statement has the same arms with the two wider
ones. Both are `pub const` beside `db::CLAIM`, so a test can ask SQLite for their plans.

## The one new event and the one new flag

```text
view-disagree   passive   fleet, issue   {"live": "<who · what · next>", "working": "<who · what · next>"}
```

Logged by `view::compare` at most once per issue and pair of lines.

`drover waiting [fleet] --compare` (hidden, like `archive-events`): runs the scan on both views, prints each
issue whose row differs with both rows, exits 1 if any does. It writes nothing. The PR body quotes its run on
the owner's log.

Both are slice 4's and go with the compare at the cut-over.

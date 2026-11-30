# drive-skip: module boundaries and statecharts (#1942)

## Who may call whom

```text
 schedulers: drive::start_pass (the fast job, the tick) · service/loops.rs (the fleet's loop)
        │  drover drive <fleet> --due         one process per fleet, none waited for: as today
        ▼
 cli ──▶ drive::job ──▶ drive::drive(…, Run)
                           │ due::check ── Later ──▶ due::skip ──▶ out, `drive-<fleet>.last`
                           │ Now(run)
                           ▼
                        lease, look, repair, snapshot::take, then with clock::waits() open:
                        one() ── steps ──▶ lanes, stall, waiting, limit, gh, promise, pending, …
                           │                   └─ clock::reached / clock::due      (record into the collector)
                           ▼
                        due::save(run, clock::horizon())
        due  ──▶ db (get, put, last_seq, changed) · gh (snapshot, fingerprint) · clock · config
        clock ──▶ nothing
```

| Module | Owns | May call | Must not |
|---|---|---|---|
| `drive/due.rs` (new) | `Run`, `Inputs`, `Record`, `Why`, `Due`, the gate's order, the skip's line, the idle time | `db`, `gh::snapshot`, `gh::fingerprint`, `clock`, `config` | read the log's events or fold states; write an event; take a lease; know a time check or a refusal code |
| `clock.rs` (grows) | `reached`, `due`, the collector | nothing | know a fleet, a limit or who collects |
| `gh.rs` (grows by one fn) | `fingerprint`, and as today when GitHub is asked | as today | be asked by the gate in any way a pass does not ask |
| `db.rs` | `changed`; loses `quiet` | as today | parse JSON to answer it |
| `drive.rs` | where the gate sits, where the collector opens, the save; `act` records a `held` or `failed` refusal; loses `quiet` | `due`, `clock`, `flow::table::outcomes` (as `drive/pass.rs` does) | compare inputs itself; gate a kick, a typed or a pressed pass |
| `drive/pass.rs` | the rule "a row given to drive on which no step ran is due at the next tick": it already holds the pass's rows and actions side by side | `clock` | |
| time-check sites (`lanes`, `stall`, `limit`, `pending`, `promise`, `drive/pickup`, `flow/shadow`, parts of `waiting`, `gh`, `drive`) | their comparison, now through `clock::reached` | `clock` | know that a gate exists |
| `cli.rs`, `service/loops.rs`, `start_pass` | passing `--due` | | decide a skip themselves: the gate needs the PR read, which must not run in the fast step |
| kicks (`drive/kicks.rs`) | nothing new | | read or write the record |

Core gains no layer edge: `due` is inside `crates/core/src/drive/`, and `clock` was already a leaf every module may
use. The service crate changes one argv.

## A fleet, tick by tick

```text
  [no record]
       │ tick
       ▼
  [pass] ◀────────────── tick, and one of: fleet.toml moved · due reached · a new event · PRs moved ───────┐
       │                                                                                                   │
       │ finished: record saved (inputs as read before the pass; due)                                      │
       ├──────────────────────────────────────────▶ [recorded] ── tick, none of them ──▶ [skipped] ────────┤
       │                                                 ▲                                │   │            │
       │ killed at pass_max_secs · crashed ·             │                                │   └── tick, none of them: stays
       │ lock held by another pass                       └────────────────────────────────┘       (stamps `.last`, silent)
       ▼                                                   first skip: `.last` stamped, one line
  the record it had before, if any: the reason that started the pass still holds at the next tick

  beside any state:  a kick           runs its issue alone, reads and writes no record; what it logs is an event
                     a typed pass,    always passes; finished, it saves a record like any other
                     a press
```

Two properties follow from where the inputs are read:

- **Nothing is lost between a pass and its record.** The record holds the inputs as they were before the pass's
  first read. Whatever lands during the pass is above its seq or outside its fingerprint, so the next gate sees it.
- **A skip changes nothing the next gate reads.** It writes no event, no row and no record; the record that
  allowed it allows the next one, until an input moves or `due` comes.

## Where `due` comes from

```text
  the pass starts collecting (clock::waits)
       │
       ├─ a time check says "not yet"            clock::reached(now, at, "stall")     → at
       ├─ an action is refused held or failed    clock::due(now, "HOST_BUSY")         → now  (the next tick)
       ├─ a drive row got no step · a step       clock::due(now, …)                   → now
       │  failed · a host or GitHub poll is open
       ▼
  due::save:  due = the earliest of them, at most  started + idle_secs(fleet)   (225 to 300 s at the default)
              wait = that one's name, or "idle"
```

`due` can only be too early, never silently too late, for a check that is listed: the same expression that
decides "not yet" records the time. For a check that is not listed, `idle` is the bound and `skip-missed` is
the report.

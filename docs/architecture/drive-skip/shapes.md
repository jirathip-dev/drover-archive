# drive-skip: the record, the fingerprint and the new limit (#1942)

## Types (`crates/core/src/drive/due.rs`, new)

```rust
/// How `drive` was asked for a fleet's pass; replaces its `manual: bool`.
pub enum Run {
    /// A scheduler's (`--due`): the fast job's or the service loop's. The only one the gate may skip.
    IfDue,
    /// A typed `drover drive <fleet>`.
    Now,
    /// The board's press: it waits out a pass that holds the lock.
    Press,
}

/// What a pass reads that can move between two ticks, taken before its first read.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Inputs {
    /// The log's last seq.
    pub seq: u64,
    pub prs: Prs,
    /// fleet.toml's modified time and length.
    pub config: (u64, u64),
}

/// The repo's open PRs as `gh::fingerprint` hashes them. `Unread` (GitHub gave no answer) equals nothing, itself included.
#[derive(Serialize, Deserialize, Clone)]
pub enum Prs {
    Read(String),
    Unread,
}

/// A finished pass's record: the `snapshot` row `pass-<fleet>`.
#[derive(Serialize, Deserialize, Clone)]
pub struct Record {
    pub inputs: Inputs,
    /// The pass's `ctx.now`.
    pub started: u64,
    /// The pass runs again here whatever its inputs: the earliest time it collected, at most `started` + the fleet's idle time.
    pub due: u64,
    /// What `due` waits for: a time check's name (`stall`), a refusal's code (`HOST_BUSY`) or `idle`.
    pub wait: String,
}

/// Why a pass runs.
pub enum Why {
    /// Typed or pressed: not gated.
    Asked,
    /// No record yet.
    First,
    Config,
    /// The record's `due` came; its `wait`.
    Wait(String),
    /// The first new event's seq.
    Event(u64),
    Prs,
}

/// A pass the gate let through: what it saves when it finishes.
pub struct Running {
    pub inputs: Inputs,
    pub why: Why,
    /// Seconds since the last finished pass began.
    pub idle: Option<u64>,
}

pub enum Due {
    Now(Running),
    Later(Record),
}

/// The kinds that only say a pass or a kick ran: never a change.
pub const OWN: [&str; 4] = ["drive-pass", "kick", "kick-in-flight", "skip-missed"];

pub fn check(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, asked: Run) -> Due;
pub fn skip(ctx: &Ctx, out: &mut dyn Write, fleet: &str, rec: &Record) -> Result<()>;
pub fn save(ctx: &Ctx, cfg: &Config, fleet: &str, run: &Running, horizon: Option<(u64, &'static str)>) -> Result<()>;
/// 75% to 100% of `pass_idle_secs`, fixed by the fleet's name.
pub fn idle_secs(cfg: &Config, fleet: &str) -> u64;
```

`check` answers in this order and stops at the first that holds; only the last two read anything but the record:

| # | Test | Answer |
|---|---|---|
| 1 | `asked` is `Now` or `Press`, or `pass_idle_secs` is 0 | `Now(Asked)` |
| 2 | no `pass-<fleet>` row | `Now(First)` |
| 3 | fleet.toml's stamp differs | `Now(Config)` |
| 4 | `ctx.now >= record.due` | `Now(Wait(record.wait))` |
| 5 | the log's last seq is below the record's, or `db::changed` finds an event | `Now(Event(seq))` |
| 6 | `gh::snapshot` fails, or its fingerprint differs | `Now(Prs)` |
| 7 | none | `Later(record)` |

A pass that runs always carries the inputs as read at that moment, whatever let it through; when the gate stopped
early it reads the rest then (the PR read is the one the pass makes a moment later, so GitHub is asked once). The
gate reads PRs under the pass's own `gh::PROBE` and `gh::CATCHUP` settings, so it asks GitHub exactly when a pass
would.

## The clock (`crates/core/src/clock.rs`)

```rust
/// `now >= at`. While a pass collects on this thread, a false answer records `at`: the pass is due again then.
pub fn reached(now: u64, at: u64, why: &'static str) -> bool;
/// The collecting pass is due again at `at` whatever its inputs; `now`: at the next tick.
pub fn due(at: u64, why: &'static str);
/// Until dropped, this thread collects. A kick, a read-only command and the board's snapshot never open one.
pub fn waits() -> Waits;
/// The earliest time collected and its name.
pub fn horizon() -> Option<(u64, &'static str)>;
```

The collector is a thread-local, like the pass's `ACTS` and `KICK`. It is open around the fleet's own steps only:
the board's snapshot, taken just before them, scans every fleet's rows and must not lend this fleet their
deadlines.

## The fingerprint (`crates/core/src/gh.rs`)

```rust
/// One hash over a `snapshot`'s open PRs: what a pass can act on, nothing that moves by itself.
pub fn fingerprint(prs: &Value) -> String;
```

sha256, hex, over the PRs in head-branch order. Of each PR:

| In | Not in |
|---|---|
| `number`, `headRefOid`, `baseRefName`, `isDraft`, `mergeable`, `mergeStateStatus` | `title`, `body` |
| label names, sorted | |
| of each check, by name: its name, `databaseId`, `gh::check_state` (green, pending, failed, missing) | `startedAt`, `completedAt`, `detailsUrl` |

A rerun changes a check's `databaseId`, so it counts. A PR that merges or closes leaves the open set, so it counts.

## The event read (`crates/core/src/db.rs`)

```rust
/// The first event of `fleet` after `seq` whose kind is none of `own`.
pub fn changed(state: &Path, fleet: &str, seq: u64, own: &[&str]) -> Option<u64>;
```

One statement over the primary key's range `seq > ?1`, no index and no JSON: the record is younger than the idle
time whenever this runs (test 4 comes first), so the range is the events of at most 5 minutes, a few hundred
rows. A test reads its plan, as #1940's do.

## Stored

| Where | What | Written |
|---|---|---|
| `state.db`, `snapshot`, key `pass-<fleet>` | the `Record` as JSON, `ts` = `started` | once per finished pass that is no kick, after its `drive-pass` |
| `drive-<fleet>.last` (exists) | the time drive last looked at the fleet | by a pass, its start, as today; by a skip, its own time |
| `drive.log` (exists) | `<fleet>: unchanged since 03:56 · due 04:01 (stall)` | by the first skip after a pass: the one that finds `.last` no later than the record's `started` |

The line's words must not include the phrases `.drover/arch.toml` keeps for `promise::Say`.

## Events

| Kind | Change |
|---|---|
| `drive-pass` | two more fields: `ran` (`asked`, `first`, `config`, `event`, `prs`, `idle` or a wait's name) and `idle` (seconds since the last finished pass began; null on the first) |
| `skip-missed` (new, passive) | on a pass that ran for `idle` and whose actions hold a step that ran (no code, not `pending`): `issue`, `step`, `idle`. One per such step |

A skip logs no event.

## Config and CLI

| | |
|---|---|
| `[limits] pass_idle_secs = 300` | a fleet with nothing changed still gets a full pass after 75% to 100% of this, by its name; `0`: every tick passes; above `slow_secs`: refused |
| `drover drive <FLEET> --due` | pass only if something changed or is due; else one line on the first skip. `--due` needs a fleet |

`pass_idle_secs` joins the first step's keys in `drive::STEPS`, so `drover diagram` shows it.

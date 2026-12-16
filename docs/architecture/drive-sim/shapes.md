# Data shapes (#3014)

## `drover-core`: `crate::sim` (feature `sim`, else stubs)

```rust
pub struct Hooks {
    pub now: Box<dyn Fn() -> u64>,
    pub pid: u32,
    pub point: Box<dyn Fn(&Point) -> Result<(), Injected>>,
    pub sleep: Box<dyn Fn(std::time::Duration)>,
}

pub enum Point<'a> {
    Append(&'a Event),
    Lease(&'a str),
    Walk(&'a std::path::Path),
}

/// A fault the sim injects at a db write: db.rs answers it as SQLite's own error.
pub enum Injected {
    Busy,
    Full,
}
```

`clock.rs` under hooks: `now()` is `(hooks.now)()`. `instant()` is the anchor plus (sim now minus the anchor's
sim now). `sleep(d)` is `(hooks.sleep)(d)`. `nanos()` and `now_ms()` derive from sim now.

## `crates/serve/tests/sim`

```rust
pub enum Script {
    Push { secs: u64, green: bool, ci: Option<u64> },
    Review { secs: u64, pass: bool, proof: bool, heeds: bool },
    Die { secs: u64 },
    Hang,
    Bad { secs: u64, stale: bool },
    /// `turn waiting --on <on>` after `secs`; runs `then` once drive prompts it after the target clears.
    Wait { secs: u64, on: WaitOn, then: Box<Script> },
    /// `turn working` after `secs`, then silent: ignores its continue prompt.
    Working { secs: u64 },
}

pub enum WaitOn {
    Issue(u64),
    Ci,
}

pub enum Fault {
    DiskFull,
    DbBusy,
    ShedDown,
    ShedSlow { secs: u64 },
    GitLock,
    ForgeTimeout,
}

pub enum Ev {
    Timer { args: Vec<String>, every: u64 },
    Run(Vec<String>),
    Lane { pane: String, step: u8 },
    Ci { sha: String, green: bool },
    Load(u64),
    Crash(String),
    Fault { fault: Fault, secs: u64 },
    /// Issue `n` closes: a `WaitOn::Issue(n)` target clears.
    Close(u64),
}

pub struct Window {
    pub fault: Fault,
    pub until: u64,
}

pub enum Reach {
    Stuck,
    RespawnLoop,
    BaseRed,
    StaleHeadRefused,
    HeadMovedAfterPass,
    MergeAfterRetriedVerdict,
    DoneRefusedCard,
}

pub struct Law {
    pub id: &'static str,
    pub says: &'static str,
    pub checks: &'static [&'static str],
}

pub enum SeedState {
    Active,
    Parked,
}

pub struct Saved {
    pub name: String,
    pub plan: Plan,
    pub found: String,
    pub issue: Option<u64>,
    pub state: SeedState,
}
```

`Model` gains `windows: Vec<Window>`. `Model.reached` becomes `BTreeSet<Reach>`. `Outcome.reached` likewise,
plus `flow: BTreeSet<(String, String)>` (the hunt's flow pairs).

## A saved seed: `crates/serve/tests/sim/seeds/<name>.toml`

```toml
plan = "seed=84628020866114 cfg=2,2 steps=3817 | +13 T 300 check | +23 T 60 drive | +956 R queue drover add 106 | +1200 F db-busy 45"
found = "I9 churn: drover-rev-103-r1 spawned 4 times within an hour, nothing new in between"
issue = 1178
state = "active"
```

- `name`: `<seed>` for a bare seed, `<seed>-<8 hex of the plan's sha256>` for a hunt plan, or a hand-written
  name for an owner-named case (`design-wait-3119`, `design-wait-3119-long`, `working-hang`).
- `plan`: `Plan::text`, as today, plus `F <class> <secs>` agenda items, `X <n>` (`Ev::Close`; `C` is taken by `Crash`), and the lane
  scripts `W <secs> <#n|ci> <then>` and `K <secs>`. A bare random seed is `plan = "seed=<n>"`.

The owner-named seeds, as they land:

```toml
# design-wait-3119.toml
plan = "seed=3119 cfg=2,2 steps=4000 | +10 R queue drover add 106 --design | +14400 X 900 | design W 300 #900 P 600 1"
found = "#3119: a design lane's turn waiting was respawned (LANE_ENDS / LANE_LIVE loop)"
issue = 3119
state = "active"

# working-hang.toml
plan = "seed=3120 cfg=2,2 steps=3000 | +10 R queue drover add 106 | impl K 600"
found = "a lane that reported working and then went silent: no card or respawn"
issue = 3014
state = "active"
```
- `found`: the failure line that saved it, or `"fixed seed"` for the 23 random ones moved from `FIXED`.
- `issue`: the fix's issue. Required when `state = "parked"`.
- Unknown keys or a plan that does not parse fail `Plan::saved()` with the file's name: these files are the
  boundary, validated there.

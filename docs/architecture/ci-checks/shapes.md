# ci-checks: data shapes (#2444)

## The result row and its key

```sql
CREATE TABLE check_results (
    fleet    TEXT NOT NULL,
    tree     TEXT NOT NULL,              -- the git tree that was tested
    base     TEXT NOT NULL DEFAULT '',   -- the base's tree, for a part scoped by a diff; '': it ran unscoped
    part     TEXT NOT NULL,              -- sha256 of the part's name and command
    platform TEXT NOT NULL,              -- 'macos' | 'linux'
    run_id   INTEGER NOT NULL,           -- the proof: this run's
    step_idx INTEGER NOT NULL,           --   step, with its log and kept files
    at       INTEGER NOT NULL,
    PRIMARY KEY (fleet, tree, base, part, platform)
);
```

A row exists only for a pass. `results::green(key)` returns the row for the same key, or the row with `base = ''`,
when it is younger than `result_max_age_days`. Nothing updates a row; `forge rerun --all` and the age delete them.

```rust
pub struct Tree(String);                   // built by git::tree_of only
pub struct PartId(String);
pub enum Platform { Macos, Linux }         // a runners tag; the Mini is Macos

pub struct Key<'a> {
    pub fleet: &'a str,
    pub tree: &'a Tree,
    pub base: Option<&'a Tree>,
    pub part: &'a PartId,
    pub platform: Platform,
}
```

## Part, plan, want

```rust
/// One command with a name. A pipeline `Step` gains `tier`, `on`, `budget` and `reuse`, and is this type.
pub struct Part {
    pub name: String,
    pub run: String,
    pub tier: Tier,                        // Fast | Full; #2485: Fast | Pr | Daily, `tiers.md`
    pub on: Option<Platform>,              // None: the Mini
    pub budget: u64,                       // seconds on the run clock; never 0
    pub reuse: bool,
    pub scoped: bool,                      // a gate: drover passes it the base, and the base is in its key
    pub secrets: Vec<String>,
    pub keep: Vec<String>,
    pub approve: bool,
    pub optional: bool,
}

pub enum Order {
    Chain,                                 // a pipeline file: stops at the first red; reused whole or not at all
    Set,                                   // gates, premerge entries: all run, each red reported; reused part by part
}

pub struct Plan { pub name: String, pub order: Order, pub parts: Vec<Part>, pub coalesce: Coalesce }
pub enum Coalesce { Off, Queued, Running }

pub enum Line { Pr(String), Branch(String), Alone }   // Alone: a premerge stack, a `forge run`

pub struct Want<'a> {
    pub fleet: &'a Fleet,
    pub commit: &'a str,                   // what the checkout is made at
    pub tree: Tree,
    pub base: Option<Tree>,
    pub line: Line,
    pub plan: Plan,
    pub trigger: On,                       // head | merge | tag | schedule | card, as today
}

pub enum Wanted {
    Green { reused: usize },               // every part had a row: a run row is written, ended `success` at once
    Joined { run: u64 },                   // a run of this tree and plan is queued or going
    Queued { run: u64, superseded: Vec<u64> },
}
```

`plan.rs` builds every plan. A `Part` cannot be built with `secrets` or `approve` and `reuse = true`, or with
`secrets` and `on = Some(_)`:

| Plan | Parts | Tier | Order |
|---|---|---|---|
| `plan::check`, a gatekeeper repo | one per gate gatekeeper plans at the tree | fast: today's done selection (`gatekeeper::selected`), with `core/arch` in it; else full | Set |
| `plan::check`, any other repo | each `done_checks` entry, then `local_check` | fast, then full | Set |
| `plan::premerge` | each `premerge` entry whose `when` matches the diff | full | Set |
| a pipeline file | each `[[step]]` | full, or `fast = true` | Chain |
| `plan::adhoc` (`forge run`) | the one command | full | Set |

## Outcome and its proof

```rust
pub enum Outcome {
    Green(Ran),
    Red(Ran),
    Infra(Infra),
}

/// The command ran, in a checkout that was the run's tree before it and after it. Only `place::run` builds one.
pub struct Ran {
    code: i32,
    place: Place,
    secs: u64,                             // on the run clock: slot and machine waits left out
    before: Verified,
    after: Verified,
}

pub enum Place { Away { tag: Platform, machine: String }, Mini { why: Option<String> } }   // why: the fallback's reason

pub enum Infra {
    Checkout(String),                      // could not be made, or is not the tree, before or after the command
    NoMachine(String),                     // runners 75; no Mini heavy slot within its wait
    Lost(String),                          // runners 76
    Runners(String),                       // runners 64, 78, 79: its config, or a refused host key
    Unmet(String),                         // runners 69: a need no machine meets; one owner card, never red
    Timeout { secs: u64 },                 // the first time for this part on this tree
    Killed,                                // drover ended it: superseded, or the run's process gone
}
```

| What `place::run` sees | Outcome |
|---|---|
| exit 0, the checkout verified before and after | `Green` |
| any other exit of the command, the checkout verified before and after (an `exit 127` there is the tree's own) | `Red` |
| the checkout not verified, before or after | `Infra::Checkout` |
| the budget passed | `Infra::Timeout` the first time for this part and tree, `Red` with code 124 the second |
| runners' `--status` file says 65: the tree broke its own `needs.toml` | `Red` |
| runners' `--status` file says 75, 76, 64, 78, 79 or 69 | `Infra`, as named above |

## The run and its steps

`pipeline_runs` and `pipeline_steps` stay the tables.

| Table | Column | Change |
|---|---|---|
| `pipeline_runs` | `at_ref` | is the line for every run: a head run sets it to the PR's branch |
| | `base` | new: the base's tree, `''` when unscoped |
| | `infra` | new: the infra tries of this attempt |
| | `state` | new: `superseded`, `held`. Gone: `reused` |
| | `reused_from` | gone: reuse is per step |
| `pipeline_steps` | `part`, `tier` | new |
| | `place` | new: the machine it ran on, or `mini (<why>)` |
| | `reused_from` | new: the run whose row answered it |
| | `state` | new: `reused`. Gone: `error` (a step that hit infra is `queued` again) |

Run states: `queued`, `running`, `waiting-approval`, `held` (all four roll up as pending), and the ends `success`,
`failure`, `superseded`, `cancelled`, `error`. The `gates` rollup entry maps `failure` to a failed check and
nothing else: `error` and `held` are pending with their reason in the line.

## Config

| Where | Key | Default | Meaning |
|---|---|---|---|
| `[fleet.<n>]` | `check_on` | unset | the runners tag its parts run on (`"linux"`, `"macos"`), or a list of them tried in order (`["macos", "linux"]`, #2523); unset: the Mini |
| a pipeline file | `coalesce` | unset | `"queued"` or `"running"` (`adr.md` decision 3) |
| a `[[step]]` | `on` | the fleet's `check_on` | one runners tag, winning over the fleet's list; refused at load beside `secrets` or `approve` |
| | `fast` | `false` | the step is in the fast tier |
| | `reuse` | `true` | `false`: never answered from a row |

`done_checks`, `local_check` and `premerge` keep their meaning and become parts.

## `[limits]`

| Key | Default | Meaning |
|---|---|---|
| `result_max_age_days` | 14 | a result row older than this is not reused and is deleted |
| `check_infra_tries` | 3 | infra tries of one run before it is `held` |
| `runners_wait_minutes` | 5 | how long a part waits for a build machine's slot before the Mini takes it |

Used as they are: `gate_check_minutes` (a part with no budget), `spawn_pending_max_secs`, `host_wait_minutes`,
`start_hold_hours`. Retired with slice 5: `done_slot_wait_minutes`, `done_slot_say_secs`. Slice 7 may add
`check_parts` (parts of one run at once) with its numbers; until then a run's parts go one at a time.

## Events and codes

| Kind | When | Data |
|---|---|---|
| `check-superseded` (passive) | a run was replaced by a newer head of its line | `run`, `by`, `line`, `sha` |
| `checks-down` (pushed, once per place and episode) | a place's runs wait past `host_wait_minutes`, a run is `held`, or runners answered 64, 78 or 79 | `place`, `why`, `runs` |
| `checks-up` (passive) | that place ran a part again | `place` |

A red fast part needs no event of its own: the run ends `failure` and today's `ci-red-fix` follows.

A step's log starts with `# drover check <part> at <sha> on <machine>` and, on the fallback,
`# ran on the Mini: <why>`. A reused step's log is one line naming the run it came from.

Two code files in #2228's `crates/core/flow/code/`, and one value more in its `Release`:

```rust
pub enum Release {
    // … #2228's eight
    Run(u64),                              // the check run ends; the run's stages have the clock (`adr.md` decision 6)
}
```

| Code | Release | Limit | Say |
|---|---|---|---|
| `CHECK_PENDING` | `run` | `holder` | `check {stage} at {sha} {where}` |
| `CHECKS_DOWN` | `host` (the place) | `holder` | `checks down on {place}: {why}` |

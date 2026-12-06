# shared-build-cache: data shapes (#2337)

## A slot on disk

```text
<cache>/<fleet>/                      <cache> is pipelines::cache_root: <state dir>/pipelines/cache
  slot-0/
    co/                               a detached git worktree of the forge's bare repo
    co/target/debug/ …                cargo's profile folders: the only thing a run leaves for the next
    slot.json                         the marker, written when a run lets the slot go
    xcode/  swiftpm/                  a `swift_build` fleet only: DROVER_DERIVED_DATA, DROVER_SWIFT_SCRATCH
  slot-0.lock/pid                     the run that holds it (#2481's lock, kept); a dead pid is no lock
  slot-1/ …                           at most `check_slots` per fleet
```

```rust
/// What a slot last held; `slot.json`. Read to choose a slot, never to decide what is rebuilt.
pub struct Marker {
    pub line: String,        // the PR's branch, or the branch a merge moved: ci-checks' `Line`
    pub tree: String,
    pub sha: String,
    pub run: u64,
    pub born: u64,           // when this slot was made (empty or by clone): the age `pipeline_cache_max_age_days` reads
    pub used: u64,           // when its last run let it go: the least-recently-used order of the trim
}
```

## Taking and letting go

```rust
/// How a run wants its working copy.
pub enum Start {
    Warm,                    // a slot as it is: this line's last, else the most recently used free one, else a new one
    Cold,                    // an empty new slot and no compiler cache: `forge rerun`, the retry after `Infra::Slot`
    Alone,                   // no slot: a new checkout this run makes and removes. A plan with a `secrets` or
                             // `approve` part, with no `heavy` part, or whose parts all run away (`check_on`)
}

pub enum Made {
    Held(Checkout),
    Wait,                    // `check_slots` are all held: the run stays `queued`; never an infra try
}

/// A run's working copy: a held slot moved to its tree, or (Start::Alone) a checkout of its own.
pub struct Checkout {
    pub dir: PathBuf,        // <slot>/co, or the run's own folder
    home: PathBuf,
    tree: String,
    slot: Option<Slot>,
    cold: bool,              // parts run with RUSTC_WRAPPER empty: Start::Cold, and a release (owner, 2026-12-06)
}

pub struct Slot {
    dir: PathBuf,
    first: bool,             // this run made it: its timeouts are infra tries that never count toward "twice"
}

pub enum Used {
    Keep,                    // green or red: cargo's folders stay, the marker is written
    Drop(String),            // suspect: the slot is deleted and `slot-dropped` logged with this reason
}

impl Checkout {
    pub fn make(ctx: &Ctx, r: &dyn Runner, home: &Path, run: &Run, start: Start) -> Result<Made, String>;
    pub fn verify(&self, r: &dyn Runner) -> bool;       // HEAD is the tree; before the command also: no tracked file differs
    pub fn env(&self, cfg: &Config) -> Vec<(String, String)>;   // the host's cache variables, the Swift folders; never a build folder
    pub fn release(self, r: &dyn Runner, used: Used);   // was `remove`
}
```

`make` with a slot, in order. Any step failing deletes the slot and starts again once; failing again is `Err`,
which the loop maps to `Infra::Checkout` as today.

1. take the lock (`cache::take`): this line's last free slot, the most recently used free one, or `slot-<n>` for the
   lowest unused `n` under `check_slots`.
2. a new slot: `git worktree add --detach co <sha>`, then `warm::clone_into` the newest idle slot's `co/target`
   (its lock held for the clone, `co` the sources it bumps); none idle: only the worktree.
3. an old slot: `git checkout --force --detach <sha>`, then `git clean -fdx` with one `-e` for each cargo target
   folder (a `target` beside a `Cargo.toml`), then in each of them remove every entry that is not a profile folder
   (one holding `.cargo-lock`, at depth 1 or 2), `.rustc_info.json` or `CACHEDIR.TAG`.
4. `verify`.

## The one new infra case

```rust
pub enum Infra {
    // … Checkout, NoMachine, Timeout, Unmet, Lost, as landed
    Slot(String),            // a red part whose log has a cache sign: the slot is dropped, the run is queued again `Start::Cold`
}
```

| What the loop sees | Outcome |
|---|---|
| a part red, `Start::Warm`, a cache sign in its log | `Infra::Slot(<the sign's line>)`, `release(Used::Drop)` |
| a part red, `Start::Cold` or `Alone`, with or without a sign | `Red`: the tree's own |
| a part timed out, `slot.first` | `Infra::Timeout`, not counted toward the second |
| `make` returns `Wait` | the run stays `queued` |

The cache signs are one constant in `pipelines/checkout.rs`. The impl lane starts from these and adds only what a
test produces from a damaged folder:

```rust
const CACHE_SIGNS: &[&str] = &[
    "error[E0460]",                // found possibly newer version of crate
    "error[E0461]",                // couldn't find crate with expected target triple
    "error[E0462]",                // found staticlib instead of rlib or dylib
    "error[E0463]",                // can't find crate
    "error[E0464]",                // multiple candidates for dependency
    "error[E0514]",                // found crate compiled by an incompatible version of rustc
    "error[E0786]",                // found invalid metadata files for crate
    "internal compiler error",
    "sccache: error",
];
```

A linker's "truncated" or "malformed" archive line joins the list with the exact text the test sees on this host.
E0463 can be the tree's own fault (an `extern crate` with no dependency): the cold retry is red too, and stands.

## The clone

```rust
/// Clone each folder of `from` into `to` copy-on-write, leaving out names in `skip`, then give every tracked file
/// of `sources` the current time. Err: no clone (another volume, no reflink): never a full copy.
pub fn clone_into(r: &dyn Runner, from: &Path, to: &Path, sources: &Path, skip: &[&str]) -> Result<Cloned, String>;

/// A clone that is older than every source file; only `clone_into` builds one.
pub struct Cloned {
    pub from: PathBuf,
    pub secs: u64,
}
```

`build-cloned` keeps its data (`dirs`, `from`, `secs`, `errors`); `from` is now a slot.

## Config

| Where | Key | Default | Meaning |
|---|---|---|---|
| `[limits]` | `check_slots` | `3` | a fleet's warm working copies on one host; a run beyond them waits in `queued`. `[fleet.<n>] check_slots` overrides it |
| `[limits]` | `pipeline_cache_max_age_days` | `14` | a slot made longer ago than this is deleted when idle |
| `[hosts.<n>]` | `cache_size` | unset | as #1641, and now also for CI parts on that host: `RUSTC_WRAPPER`, `SCCACHE_DIR`, `SCCACHE_CACHE_SIZE`, `npm_config_store_dir` |
| `[fleet.<n>]` | `env`, `shared_cache` | | a `CARGO_TARGET_DIR` in either is refused at load: `a build folder two checkouts share gives one the other's build` |

Used as they are: `pipeline_cache_gb` (20) and `pipeline_cache_idle_days` (7) over slots; `min_free_gb`, which now
also keeps a queued run from starting; `check_infra_tries`; `swift_build`; `clone_build`.

None of `cache_size`, `shared_cache`, `clone_build` and `swift_build` is set in the live config today.

## Events and lines

| Kind | When | Data |
|---|---|---|
| `slot-dropped` (passive) | a slot is deleted for a cache sign, a failed move, its age, or a rerun | `fleet`, `slot`, `run`, `why` |

gatekeeper's records for CI's gates live outside the cache, beside the checks' logs:
`<state dir>/checks/results/<fleet>`, passed as `--results`. The trim never reads that folder.

A step's log gains one line under its first: `# drover slot <n>: warm from <line> at <sha7>`, `new, cloned from
slot <m>`, `new, empty` or `cold (<why>)`. `drover top` and doctor show the slots per fleet with their size, as they
show the cache's total today.

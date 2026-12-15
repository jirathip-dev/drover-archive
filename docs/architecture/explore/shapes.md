# Shapes: the recipe, the config, the records, the events

## verify.md's `## Explore` block (the contract addition)

There is one `## Explore` heading, holding one fenced `toml` block. The rest of verify.md stays prose for the
verify lane. Each command runs with `sh -c` in the scratch clone's root. drover sets `EXPLORE_STATE`,
`EXPLORE_PORT`, `HOME`, `TMPDIR` and `XDG_*_HOME`. `$DROVER_PORT` is set to `$EXPLORE_PORT`, so commands shared with
Launch read the same.

```rust
/// The `## Explore` block of a repo's `.drover/verify.md`, checked at parse.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "lowercase")]
pub enum Recipe {
    Web {
        build: Option<String>,
        seed: String,
        start: String,
        url: String,
        #[serde(default)]
        skip: Vec<String>,
    },
    Swift {
        build: Option<String>,
        seed: Option<String>,
        test: String,
    },
}
```

The fields:

- `start` is long-running: drover owns its process group.
- `url` is a path on `http://127.0.0.1:$EXPLORE_PORT`. It is ready on 200.
- `skip` holds selectors the explorer never taps (e.g. a real "sign out").
- `test` is the blocks monkey, given the `EXPLORE_*` environment.

`seed` is required for web. An app with no state is written `seed = "true"`, as an explicit "nothing to seed".

## Config

```toml
[explore]                     # host-wide, optional; `drover explore install` reads it
bombadil = "<version>"
bombadil_sha256 = "<hex>"
chrome = "<Chrome for Testing version>"
chrome_sha256 = "<hex>"

[limits]                      # all of them are [limits] keys, documented by `just gen`
explore_hours = 24            # between two asks on the host (0: never asks)
explore_minutes = 12          # exploring, after replay
explore_step_minutes = 45     # the whole step: build, seed, replay, explore, shrink
explore_ready_secs = 120      # `url` must answer 200 within this
explore_shrink_replays = 40   # per violation
explore_traces_max = 50       # per fleet
explore_items_max = 3         # new or regression issues per read; the rest wait for the next night
```

`Job` gains `repro: bool`, default false, which `jobs::file` puts on the queue op.

## The violation, as both adapters write it (`violations.jsonl`, `explore/traces/<fp>.json`)

```rust
/// One property broken, with the shrunk actions that break it from a fresh start.
#[derive(Serialize, Deserialize)]
pub struct Violation {
    pub property: String,
    pub route: String,
    pub target: Option<Target>,
    pub actions: Vec<Action>,
    pub seed: u64,
    pub detail: String,
}

#[derive(Serialize, Deserialize)]
pub struct Target {
    pub role: String,
    pub name: String,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "lowercase")]
pub enum Action {
    Tap { target: Target },
    Type { target: Target, text: String },
    Key { key: String },
    Go { route: String },
    Back,
    Wait { ms: u64 },
}
```

The fingerprint `fp` is the sha256 of `property`, the normalised `route` and `target` (role and name), as 16 hex
characters. The fp8 is its first 8. The actions are left out, so another path to the same broken control dedupes to
the same fp.

`route()` (pure, in `fp.rs`, table-tested) normalises before fingerprinting and titling: the query string is dropped,
and in the path and the fragment each segment, or a segment's trailing `-<digits>`, that is all digits, a UUID or 8+
hex characters becomes `:id`. So `/desk/issue/3190#ask-6698` and `/desk/issue/12#ask-7` are both
`/desk/issue/:id#ask-:id`. `Go` actions keep their real routes, so a replay still works.

## The step's result (`explore/result.json`)

```rust
pub struct RunResult {
    pub fleet: String,
    pub sha: String,
    pub kind: Kind,
    pub replayed: Vec<Replayed>,
    pub found: Vec<Violation>,
    pub explored_secs: u64,
    pub actions: u64,
}

pub struct Replayed {
    pub fp: String,
    pub red: bool,
}
```

## The trace store (`<state dir>/explore/<fleet>/<fp>.json`)

```rust
/// A known trace: the violation it reproduces, and when it was last seen red and green.
pub struct TraceRecord {
    pub fp: String,
    pub violation: Violation,
    pub first_run: u64,
    pub first_sha: String,
    pub last_red: Option<(u64, String)>,
    pub green_since: Option<u64>,
    pub filing: Filing,
    pub reopened: bool,
}

/// Where a trace stands against the explore_items_max cap.
pub enum Filing {
    Waiting { regression_of: Option<u64> },
    Filed,
}
```

The issue is not stored: it is the newest `job-filed` on this fleet whose title ends in `(<fp8>)`. One record is
written per file, and a write is a rename, so a read run twice does what running it once did.

## Events

| kind | when | data | alert |
|---|---|---|---|
| `explore-asked` | the check asked for a run | `run`, `sha` | passive |
| `explore-read` | the check read an ended run | `run`, `sha`, `new`, `red`, `green`, `reopened`, `regressed`, `filed`, `waiting` | passive |
| `explore-tool-missing` | a pinned tool absent or wrong sha | `tool`, `want`, `found` | once per version, with the install card |
| `explore-red-closed` | a closed unmerged issue's trace red again, not reopened (reopened once already, or owner-closed) | `issue`, `fp`, `run`, `why` | passive |
| `reopened` (existing) | a closed unmerged issue's trace red again, the first time, not owner-closed | `by: explore`, `fp`, `run` | as today |
| `job-filed` (existing) | each new or regression item | as today | as today |

## Refusals

- `EXPLORE_UNSAFE`: an explore run. The recipe names the live state or config folder, a live serve's port or a
  non-loopback host, or `url` is not a path. Nothing starts, the step exits 2 and `pipeline-failed` names it.

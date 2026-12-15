# Boundaries and statecharts

## Modules

```
crates/core/src/explore/
  mod.rs       check(): the job's check; ask(): the built-in plan through pipelines::want; the CLI verbs
  turn.rs      turn(): whose night it is; pure, over events and the enabled fleets
  read.rs      read(): an ended run → store updates, reopen or log, the capped item lines
  fp.rs        route() and fingerprint(): ids out of routes, then the sha; pure
  run.rs       the step body: recipe → sandbox → build/seed/start → replay → adapter → result.json
  recipe.rs    parse verify.md's `## Explore` block; EXPLORE_UNSAFE
  sandbox.rs   the scratch folders, env and process-group teardown
  store.rs     TraceRecord files under the state dir; retire
  pins.rs      [explore] pins; install command; tool check
  bombadil.rs  web adapter: the only file that knows Bombadil's flags and output
  monkey.rs    Swift adapter: simulator and the blocks monkey's violations.jsonl
assets/explore/pack.ts   the default property pack, embedded
```

| module | may call | never calls |
|---|---|---|
| `jobs.rs` | `explore` only through its check command, as text | any `explore::` item |
| `explore::mod` | `turn`, `read`, `pins`, `recipe` (presence only), `pipelines::want`, `runs::list/get`, `sweep::standing` | `run`, the adapters |
| `explore::read` | `store`, `fp`, `events`, `tracker.reopen`, `gate::issue_state`, `gate::closed_by` | the pipeline, the adapters |
| `explore::run` | `recipe`, `sandbox`, `store` (read), `fp`, `bombadil`, `monkey` | events, trackers, the queue |
| `bombadil`, `monkey` | `runner.rs` only, given the sandbox's env | anything else in core |
| `sandbox` | `runner.rs`, `config.rs` (the live paths it must refuse) | `env::var` (it gets values from config.rs) |
| promote, sweep, merge, spawn, gate | nothing in `explore` | any `explore` event or run |

The step body writes files only. Events, issues and the store's red and green stamps come from `read` in the next
check, on the timer's side, so a run that is killed mid-way leaves no half state.

## The night (per host)

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Waiting: check, not this fleet's turn / sweep busy / explore_hours not passed / head not swept
    Waiting --> Idle
    Idle --> ToolCard: pinned tool missing
    ToolCard --> Idle: owner approves the install card
    Idle --> NoRecipe: no Explore block at head
    NoRecipe --> Idle: a later head has one
    Idle --> Asked: turn() = fleet, all clear (explore-asked)
    Asked --> Running: drive starts the step (heavy slot)
    Running --> Ended: exit 0 (result.json)
    Running --> Infra: exit ≠ 0, timeout, EXPLORE_UNSAFE (pipeline-failed)
    Infra --> Idle: not a read; same fleet keeps the turn
    Ended --> Read: next check (explore-read, once per run)
    Read --> Idle: at most explore_items_max items filed by jobs::run; the rest stay waiting
```

## A trace

```mermaid
stateDiagram-v2
    [*] --> Waiting: found, shrunk, fingerprinted (ids out of the route)
    Waiting --> Filed: within explore_items_max this read, oldest first (job-filed, --repro, queued at end)
    Waiting --> Waiting: past the cap, next night
    Waiting --> Retired: replays green before its turn
    Filed --> Filed: replay red, issue open
    Filed --> GreenOpen: replay green, issue open (green_since)
    GreenOpen --> Filed: red again
    GreenOpen --> Fixed: issue merged or closed
    Filed --> Fixed: issue closed
    Fixed --> Filed: red, closed unmerged, never reopened, not owner-closed → reopen (by: explore)
    Fixed --> Fixed: red, reopened once already or owner-closed → explore-red-closed only
    Fixed --> Waiting: red, issue merged (regression of #N)
    Fixed --> Retired: green 30 days, or past explore_traces_max (oldest green first)
    Retired --> [*]
```

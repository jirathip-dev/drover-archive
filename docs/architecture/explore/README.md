# explore: a nightly UI exploration job across fleets (#3015)

## Summary

Decision: a built-in `explore` job, off by default, explores one fleet's app a night in rotation, after the sweep, from a new `## Explore` block in verify.md on throwaway state, with Bombadil (web) or the blocks monkey (Swift) and drover's property pack.
Each new violation files one `--repro` issue, at most 3 a night (the rest wait), deduplicated on routes with ids taken out; stored traces replay first.
Red again reopens a closed unmerged issue once, never one the owner closed (else only logged); a merged one gets a regression issue.
Slices: S1 recipe and sandbox, S2 web runner and pack, S3 job, rotation and filing, S4 tool pin and install card, S5 drover's own pilot (the owner decides the other pilot repos' verify.md first), S6 Swift runner (once the blocks monkey exists).
Open questions: none.

Read on staging `b762aa53b`. No product code here.

| File | What |
|---|---|
| this page | how the callers read; the night on one screen |
| [adr.md](adr.md) | question, options, decision, consequences, slices, `arch.toml` |
| [shapes.md](shapes.md) | the verify.md block, the config, the violation and trace records, the events |
| [boundaries.md](boundaries.md) | which module calls which; the night's and a trace's statecharts |

## The callers, sketched first

### The owner turns it on for a fleet

```toml
[explore]                                  # host-wide: the pinned tools (S4)
bombadil = "0.4.1"
bombadil_sha256 = "…"
chrome = "131.0.6778.85"                   # chrome-headless-shell, Chrome for Testing
chrome_sha256 = "…"

[fleet.drover.job.explore]
every = "1h"                               # how often the check looks; the night's pace is [limits] explore_hours
```

Turning it on in a fleet with no `ui_paths` is a config load error. A fleet whose verify.md has no `## Explore` block
gets a `drover doctor` row and the check says `no explore recipe`, so nothing runs there.

### The repo: one block in its verify.md, and optionally a property file

````md
## Explore

```toml
kind = "web"
seed = "cp -R demo/. \"$EXPLORE_STATE\""
start = "\"${CARGO_TARGET_DIR:-target}/debug/drover\" serve --demo --port \"$EXPLORE_PORT\""
build = "cargo build -p drover --bin drover"
url = "/desk/"
```
````

```ts
// .drover/explore.ts: optional, the repo's own properties beside drover's pack
export const queueNeverEmptyAfterSeed = always(() => document.querySelectorAll("[data-row]").length > 0);
```

### `tick`: nothing new

The job is an entry in `roles/jobs/explore.toml`, and `jobs::tick` runs its check as it runs every other job's check:

```toml
every = "off"
check = "{drover} explore {fleet} check"
title = "{item}"
role = "impl"
queue = "end"
repro = true
body = """…{report}…"""
```

### The check: one verb, three outcomes

```
$ drover explore drover check
explore run 412 at 1a2b3c4 is running                    # exit 0: still running
$ drover explore drover check
read run 412: 2 replayed (1 still red, #3190 open), 1 new  # exit 1: one JSON item line on stdout per new violation
{"item":"explore: dead-control at /desk/#lanes (9f3e21aa)","report":"…shrunk trace…"}
$ drover explore cooee check
not cooee's turn: drover explored 3 h ago, acme is next   # exit 0
```

### A lane fixing one: replay the trace

```
drover explore drover replay 9f3e21aa      # at the lane's head, in a heavy slot: exit 0 green, 1 still red
drover explore drover show 9f3e21aa        # the shrunk actions, the property, the run and sha it was seen at
```

## The night on one screen

1. **Turn.** Each hour every enabled fleet's check runs. A run is asked for only for the fleet whose last read is
   oldest, only when `explore_hours` have passed since the last ask on the host, only when no sweep run is queued or
   running, and only once that fleet's head is swept (or it has no sweep).
2. **Run.** It is the built-in `explore` pipeline: one heavy step on the main host, in a scratch clone of the
   integration head. `drover explore <fleet> run` builds the app, seeds throwaway state, starts the app in the
   sandbox, replays the fleet's stored traces, then explores for `explore_minutes` and shrinks what it finds. Its
   output is `explore/` (kept files). The step exits 0 whenever it ran: violations are data, not a red step.
3. **Read.** The next check reads the ended run once. It stores new traces and updates known ones. A closed issue
   whose trace is red again is reopened once, if the owner did not close it; else that is only logged. It prints at
   most `explore_items_max` (3) JSON items, oldest waiting first, and the job files each as a `--repro` issue queued
   at the end. The rest wait in the store for the next night.

Exploring never gates promotion, merges or starts: no guard reads `explore` runs or events.

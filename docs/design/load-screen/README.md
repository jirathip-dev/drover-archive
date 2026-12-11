## Summary

Decision: the Hosts screen becomes **Load**: one answer line on top naming the single thing limiting the fleet now, then a row of tiles per host with a 1-hour line under each figure (load, CPU, memory, disk), who holds each heavy slot, who waits in line, which starts are held and why, and CPU by owner; today's host rows, fleet disk and logins stay at the foot. /desk lists it in its sidebar as Load, with a badge.
Screens: (1) slots full, the busy case; (2) the CPU is idle but starts are held at the in-flight cap, with data 3 minutes old; (3) nothing limiting, the empty case.
Revised: the 1-hour lines on each host tile and the *no history* state are added, and the Beacon footer is gone; the rest is as drawn before.
Open questions: none. Calls I made that you can change: the sidebar badge counts slot waiters plus held starts (red when slots are full, amber when only starts are held, none when calm); a holder's own row turns red past its gate's time limit, and the answer line does not change for it.

## What each image shows

## Renders

`2516-load-screen/` on the `design` branch at `78835e15fd48796cb8e71f45c9b374cc4f52308f` (#2178): `git show 78835e15f:2516-load-screen/<file>`, or drover's Designs screen at `/screens/designs/drover/2516?sha=78835e15fd48796cb8e71f45c9b374cc4f52308f&dir=2516-load-screen`. They are the approved revision (q5450).

Each screen is one fixture in `screens/`, drawn by blocks' own renderer at drover's pin (`e823e0b`). `<n>-390.png` and
`<n>-1440.png` come from `blocks check --shot` (the viewport, 390 × 844 and 1440 × 900). `<n>-390-full.png` and
`<n>-1440-full.png` come from the same harness at full height, so every section shows. Fleets, issues and hosts are demo
names (acme-…, main, laptop).

| image | decision it shows |
|---|---|
| `1-slots-full-*.png` | **The answer line is a card in the limit's tone** (red here) with a `limit now` badge and the reading's age: *Heavy slots full: 10 of 10, 10 waiting, oldest 14m*, and one plain line on why. **Tiles per host**, one row each (host, load, CPU idle, memory free, heavy slots, disk free), amber or red at admission's own thresholds. Load, CPU, memory and disk each carry a small line of the last hour (the stat tile's own sparkline), read from shed's `machine.stats` history; drover keeps none. Heavy slots has no line: shed's history has no slot count. **Holding a slot**, oldest first: fleet#issue (or pipeline name), kind as a badge (CI gate, done check, lane build, pipeline step), the gate or command and the host, and how long it has held the slot. acme-web#44 is past its gate's 40m limit, so its badge and line are red. Each row opens its run (Gates, #2309) or its lane. **Waiting for a slot**, in line order with the place number: the done check is first even though it has waited least (#2384), and the rest fold into an *N more in line* row. **Starts held**, grouped by code with a count (IN_FLIGHT_CAP 2, SERIAL_BUSY 1), each held issue indented under its code with its age, opening the issue. These are `drover waiting`'s lines. **CPU by owner** as bars of the busy CPU: CI and pipelines, lanes per fleet, drover itself, other. A process no live lane owns is listed by name (a leftover headless browser, #2308). The sidebar's **Load** item carries a red badge (10). |
| `2-starts-held-*.png` | **"The CPU is idle, so why isn't anything starting?"** The answer line is amber: *Starts held: acme-web at its in-flight cap (8)*, with what the 8 in-flight PRs are waiting on. Slots have room (2 / 8), so holders are few, and *waiting* says *No one is waiting*. Starts held shows IN_FLIGHT_CAP 4 and a RESPAWN_LOOP hold with its failed-start reason. **Stale state:** drive's snapshot is 3 minutes old (over 2), so an amber *Read 3m ago* card sits above the answer. The sidebar badge is amber (4). |
| `3-calm-*.png` | **Nothing limiting:** a plain card, *Nothing is limiting: 3 issues can start*, and when drive starts them. **Empty states:** each section keeps its header and says *No slot is in use* / *No one is waiting* / *No start is held*, so the layout does not jump. An off host (laptop) keeps its tile row, with dashes and *off*, and has no history for the hour, so under its tiles blocks' line chart shows its own empty state, *No history: …*, instead of blank lines. Any host shed has no `machine.stats` for draws the same way. No sidebar badge. |

**Loading** (not drawn): before drive's first snapshot, the answer card reads *Reading the host…* with no tone, and the
sections are hidden. It is the stale card's place with no age yet.

**The answer line's rule**, for impl to test (first match wins): disk under `min_free_gb` → *Disk under N GB free*;
memory or CPU past admission's HOST_BUSY → *Host busy: …*; every heavy slot in use with anyone waiting → *Heavy slots
full: used of max, N waiting, oldest age*; any start held at a cap (IN_FLIGHT_CAP, SERIAL_BUSY, LOGIN_NEEDED,
RESPAWN_LOOP) → *Starts held: the largest group's code and reason*; else *Nothing is limiting: N issues can start*. Red
for disk, host busy and full slots, amber for held starts, plain for nothing.

## Stand-ins

Each is marked `⚠ STAND-IN` in its image:

- **K5, a sidebar labelled on wide**: [blocks#640](drover://blocks/issues/640), already filed for /desk. Every wide
  image draws the icon rail under the mark. The Load item is the ▤ icon with the badge.
- **K6, a stat tile's `bad` tone**: [blocks#685](drover://blocks/issues/685), filed for this design. At the pin only
  `warn` colours a tile (laptop's 3.1 GB memory free is amber), and `bad` draws plain. In `1-slots-full`, main's
  *CPU idle 4%* and *heavy slots 8 / 8* are meant red.

## blocks check

- `check-lint.txt`, `blocks check --all` on the 3 fixtures (what drover's `just guard` runs): **0 findings, 0
  warnings, PASS.**
- `check-render.txt`, `blocks check --all --render` in the pinned harness: **19 findings, all from blocks' own
  drawing at the pin**, with no app CSS involved:
  - 10 `render/contrast`: the warn tone's text at 4.48:1 (amber badges, the stale card, the leftover row).
  - 9 `render/tap-target`: the ⌘K, sidebar and drawer buttons drawn 28 px high.

  These are the same blocks-side findings /desk's design recorded (`docs/design/desk/README.md`), left to blocks.

## How to draw them again

`fixtures.mjs` writes `screens/*.json`. `shoot.sh` draws each one with `blocks check --shot` and at full height, and
writes both check files. `BLOCKS_SHOT` must point at the pinned blocks checkout's web/shot/cli.ts, with playwright
(WebKit), esbuild and react resolvable from it.

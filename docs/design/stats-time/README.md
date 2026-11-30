## Summary

Decision: a Stats sheet, opened from the Queue's More menu, has four headline figures at the top (agent-hours generating yesterday, today so far, the window's average and hours waiting yesterday), then a bar per day with a dashed 7-day average so a change reads as a before/after. Under that come the waits per day in two stacked charts (before a lane starts, by cause; after a push, review and CI), lane time by role (generating, shell, heavy-slot wait), the issue-wait totals with medians, and idle-after-done time on its own. A fleet chip and a 7/14/30-day chip filter all of it. `drover stats time` prints the same numbers.
Screens: Stats for all fleets over 14 days (top, middle and bottom at 390; top and bottom at 1440), and Stats for one fleet over 7 days with a day picked.
Open questions: (1) The waits are summed agent-hours, not wall-clock time, so they can be larger than 24 h a day. Keep that, or show medians in the charts? (2) The headline counts the last full day, and today is shown apart as "today so far". Is that right? (3) Should the Blocks render findings below, which the existing Queue screen also has, be filed in blocks?

## What each image shows

The PNGs are drawn by Blocks' own renderer (the `blocks check --shot` harness at drover's blocks pin) from the fixtures in `screens/`. Nothing is hand-styled. The fixture's story: utility QoS lands on Nov 25 (#2066), and generating rises from about 22 h to about 35 h a day. On Nov 29 the memory-pressure change (#2072) cuts host-busy waits from about 25 h to under 10 h.

| image | decision it shows |
|---|---|
| `stats-all-390.png`, `stats-all-1440.png` | **The headline is a `stat`.** Its tiles are `generating · yesterday` (with a 14-day spark), `today so far`, `avg · 14 days` in h/day, and `waiting · yesterday` in the warn tone (with its own spark). Serve adds its usual `as of` tile. **The trend is a `chart` combo**, one bar per day plus a dashed 7-day average, so a lever's day shows as a step. Under it is the first wait chart. The **fleet chips** (`all` and each repo) and **window chips** (7, 14 or 30 days, default 14) sit at the top. |
| `stats-all-mid-390.png` | **Waits per day are two stacked charts**, because a chart holds at most 5 series (Blocks' lint). *Before a lane starts* splits into host busy, in-flight cap, serial and unattributed. *After a push* splits into push → review start and waiting on CI. **Lane time by role** is a stacked chart per role: generating, shell and heavy-slot wait. Its footer says that heavy-slot wait is only logged from the day this ships; before that, the time counts as shell and is never guessed. |
| `stats-all-below-390.png`, `stats-all-below-1440.png` | **Issue waits as a list** of window totals with a median and a count. The queued → first-start total has an indented row for each cause, named by the refusal the log carries (`HOST_BUSY`, `IN_FLIGHT_CAP`, `SERIAL_BUSY`). A gap with no refusal is **unattributed**. **Idle after done** (a lane left open after its turn) sits in its own section, "apart from agent time", and is not in any total above. |
| `stats-fleet-390.png`, `stats-fleet-1440.png` | **One fleet** (`acme-web`, 7 days) has the same layout, filtered, with the title `Stats · time · acme-web`. **Nov 29 is picked**: the charts' own selection shades that day and the legends read its values. |

## The terminal: `drover stats time [<fleet>] [--days N] [--json]`

It uses the same endpoint and the same order as the screen: the headline per day first, then the breakdown. `--json` prints the endpoint's body unchanged.

```
stats time · all fleets · 14 days (Nov 18 – Dec 1)
day      generating  waits   host-busy  cap   serial  unattr  push→rev  ci
Nov 24       24.3 h  55.6 h     30.6    5.9     2.1     2.2      4.6  10.2
Nov 25       31.7 h  53.9 h     28.9    6.4     1.9     1.9      4.0  10.8
…
Nov 30       38.6 h  32.3 h      8.2    6.9     1.8     1.3      2.9  11.2
Dec 1 *      17.2 h  13.8 h      3.9    2.8     0.6     0.5      1.2   4.8
avg          26.5 h/day                                         * today so far
by role      generating  shell  heavy-slot
impl            212.0 h  48.0 h   3.1 h
rev             118.0 h   7.0 h   0.2 h
…
idle after done (not agent time): 74.0 h
```

## The blocks (for impl)

- **The sheet:** `/screens/stats`, a `sheet` with `cancel: Close`, opened by a `Stats…` entry in the Queue's More menu (next to `Fleets…`). The `fleet` and `days` chips filter through the query, as the Queue's repo chips do.
- **Kinds used:** `chips`, `stat` (tiles with `spark` and `tone`), `chart` (`combo` for the trend, `stacked` for the waits and roles, `selected` for a picked day), `section` and `list`/`row` with `indent`. No new kind, no page code, no cooee change.
- **Units:** the chart format has no hours unit, so the unit goes in each chart's title, and the legend values are whole hours. The list and the tiles show one decimal.

## Stand-ins

None. Every piece is a core Blocks kind.

## `blocks check`

`blocks check --all` on `screens/` (the form `just guard` runs) prints `2 screens checked: 0 new errors, 0 known, 0 ignored, 0 warnings. PASS`.

With `--render` it reports 87 findings. Each one comes from a core kind at this blocks pin, not from this design. drover's existing `queue.demo.json` gives the same classes:

- `render/tap-target`: chip buttons and the sheet's close button are 28 px tall, and each chart column is a 28 px tap strip at 390.
- `render/contrast`: the stat tile labels are 4.48:1 at 13 px.

Nothing is filed yet (open question 3).

## Files

`screens/` holds the fixtures. `.blocks/guard.json` points `blocks check` at them, with `shoot.sh` as its harness (set `BLOCKS_WEB` to a blocks `web/` at drover's pin with its `node_modules`). `plan-below.json` is the harness plan for the scrolled shots. To shoot again from this folder, run `blocks check --shot stats-all --shot stats-fleet` and `sh shoot.sh --plan plan-below.json`.

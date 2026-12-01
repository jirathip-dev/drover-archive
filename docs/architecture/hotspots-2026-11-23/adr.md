# ADR: hotspots week of 2026-11-23: the screens file is split now (#1911)

## Summary

Decision: the screens file is split now, in this issue's PR, into one file per area of the board (queue, lanes, scene, events, cards, fleets, hosts, threads). Each area holds its own screens and its own actions. What stays in the middle only hands a request to the area that takes it. This is the design you approved under #1548, checked against today's file. It changes your order of 2026-11-24 (#1556 after the serve split's S1): the serve split has not started, either order moves this code twice, and the file has 34 lines of room left.
Slices: one PR, a pure move with no change in any screen or answer: the eight areas with their helper files, the small router, and two rules that keep the router from growing back into a list. #1556 then closes as replaced by this issue.
Open questions: (1) Split now (recommended), or keep the 2026-11-24 order? If you keep it, this issue closes with no code and the file stays on the list until S1 and #1556 have both merged.

Status: proposed 2026-12-01 (architect lane). Read on staging `2df5bde8`. Read `README.md` first.

## Question

The report names one file, `crates/server/src/screens.rs`, and not for the first time. Its conversion is designed
(`hotspots-2026-11-21/screens.md`, approved under #1548), filed (#1556) and ordered: on 2026-11-24 you put it
behind the serve split's S1 (#1659), with the new API crate as its target. Nothing in that chain has started. Does
the design still fit the file, and what takes the file off the list: the wait, or this issue's PR?

## Where it stands (staging 2df5bde8)

- The file is 1,966 lines under the 2,000-line cap. `impl Server` holds the two `match` lists: `build_screen` (18
  route arms) and `action` (the handlers of 34 action names; 170 lines, over the 150 cap, held by the baseline).
  Since #1650 a PR that touches `action` must shorten it.
- Four more actions (`later`, and the three host actions) are sent on by `perform` in `screens_local.rs` before
  `action` sees them. A third list of action names, `gone_ops` in `later.rs`, says which card an action removes; a
  fourth, at the end of `action`, says which actions close their sheet.
- Eight sibling files are mounted with `#[path]`: `screens_lanes.rs`, `screens_fleets.rs`, `screens_hosts.rs`,
  `screens_epics.rs` (new since the design), `screens_local.rs`, `screens_pages.rs`, `later.rs`, and
  `herd_tests.rs` as the tests. `screens_kit.rs` is mounted by `serve.rs` as its `kit`.
- New since the design: `crates/server/src/manifest.rs` holds the list of actions a client may post, and
  `cooee-plugin.toml` is generated from it. The proxy-token route is gone.
- Where the PRs land, and how the rate fell after 2026-11-22: `README.md`.
- The serve split: #1658 (S0) is queued at place 51 and has not started. #1659 (S1) is not in the queue. Its ADR
  (`serve-split`, on `issue-1645`) says of this file: "Where #1556 lands first, S1 moves its folder; where S1
  lands first, #1556 splits the file in `drover-api`."
- Open PRs on these files today: #2124 (`screens.rs`), #2121 (`screens_hosts.rs`, `screens_local.rs`), #2120
  (`screens_fleets.rs`).

## Options

1. **Keep the 2026-11-24 order.** Nothing is built now. The file stays on the list, and every week's hotspots issue
   starts an architect lane to give this answer again, until #1658, #1659 and #1556 have all merged. Meanwhile a PR
   with a new screen or action must first shorten `action` and fit in 34 lines.
2. **List the file `shared` until then.** It leaves the list at once and nothing is fixed. A `shared` file is one
   that many PRs edit by nature; this one is edited because it holds two lists.
3. **Split it now, in this issue's PR; S1 moves the folder (chosen).** The serve-split ADR allows both orders. Either
   order moves this code twice: one split, one change of crate. The split is the same work in either crate. S1 then
   moves a folder of small files, where today it would move the one file this report names.
4. **Fold the split into S1's PR.** S1 already moves about 10,700 lines and carves `serve.rs`. It would no longer be
   a move of whole files, and its review could not tell a moved line from a changed one.
5. **A name table per area in place of a `match`** (one line per action: its name and its function). Arms with a
   guard (a lane's path, the dry run of kill and clean, the `thread-` names, the two `filter`s) do not fit a table.

## Decision

- **Now, here.** This issue's PR does the move. #1556 is the same work and closes as replaced by this issue: yours
  or the orchestrator's to close when you approve.
- **The design** is `screens.md` in this folder: eight areas, each with its routes and its actions in its own file,
  behind a router that names neither. It is the approved design with six changes, all found by reading today's file:
  1. An area's helper files are its own private submodules (`queue/issue.rs`, `cards/later.rs`). A new helper file
     adds no line to the router, and the compiler holds "only the queue calls `issue`".
  2. An action's answer names the card it removes. `gone_ops`, the list of action names in `later.rs`, goes, as
     the list of closing names goes in the approved design.
  3. `perform` (may this caller run this action, then run it) moves from `local.rs` into the router. `later` and
     the host actions become arms of the cards and hosts areas, so `perform` has no arm of its own. The call
     carries who asked.
  4. `screens_epics.rs` is the queue's. `manifest.rs` stays where it is, untouched.
  5. The queue area is five files (its screens and actions, the fleet card and its rows, the issue sheet, the
     backlog and done pages, the epics). Its code had 22 of the window's 64 commits, so one file would be next
     week's row.
  6. `weather` (hosts' and the scene's) moves to the shared parts, so the scene no longer calls the hosts area.
- **The place** is the approved one, `crates/server/src/serve/screens/`, with `kit.rs` beside it in
  `crates/server/src/serve/`. S1 moves both into the API crate with the other files of that folder; this PR's
  `arch.toml` lines follow them there, as S1's spec says of every path it moves.
- **A pure move.** Every screen's JSON and every action's reply stay byte for byte, held by the existing tests
  (one corner aside, under Consequences). No test changes beyond a path or a module name. When integration changes a moved file under the PR, the lane takes
  integration's file and repeats the move; it never hand-merges.

## Consequences

- `crates/server/src/screens.rs` no longer exists, so it leaves the list at the next daily store after the merge.
- A new screen or action edits one area's file. A new helper file edits its area's file. A new area, which is
  rare, adds two lines to the router: its `mod` line and its entry in `AREAS`.
- A new action a client may post still adds its name to the list in `manifest.rs` (five PRs since that file was
  made). If that file shows on a report, its list moves into the areas' tables.
- One behaviour differs, on purpose: the router loads the config before it asks the areas, as `action` does today.
  `later` and the three host actions skip that line today. They differ only on a server that never read a valid
  config, where the answer becomes the config's error.
- The baseline loses `screens.rs:action 170`, and no entry is added: an arm longer than a few lines calls a
  function in its area. The gatekeeper baselines' entries that name a moved function follow it to its new path;
  those for `action` and `build_screen` go.
- `src/` net is about +150: the import lines of 21 files and the new types of the areas' table.
- Each of the three open PRs above takes one update round if it is still open at the merge.
- The fleet's `page` serial group lists the old path, which then matches nothing. The new folder is under
  `crates/server/src/serve/**`, which the group lists already.
- Three doc lines name the old path (`docs/terminal.md`, `docs/serve/page.md`, `roles/orchestrator/role.md`); the
  PR points them at the folder.
- #1562 (the split of `serve.rs`) and S0 are not touched: this PR changes `serve.rs` only at its two `#[path]` lines.
- Worth queueing as a refactor (`queue set 1911 playbook refactor`): behaviour kept, tests only moved.

## Open questions for the owner

1. **The order.** On 2026-11-24 you put #1556 behind #1659 and aimed it at the API crate. This ADR builds it now,
   in `crates/server`, and lets S1 move the folder. What is new since your answer: S0 and S1 have not started in a
   week, the shrink rule of #1650 now sits on `action`, and reading the serve-split ADR again shows that neither
   order saves a move. The other way: keep the order. Then this issue closes with no code, #1556 keeps its spec,
   and `screens.md` here replaces the older design as the one #1556 builds in the API crate. To get the file off
   the list sooner on that path, #1658 moves up the queue and #1659 is queued behind it.

## The `.drover/arch.toml` lines

Added. Two rules keep the router from growing back into a list:

```toml
[[size]]
paths = ["crates/server/src/serve/screens/mod.rs"]
max_file_lines = 300

[[ban]]
pattern = '"/screens/'
paths = ["crates/server/src/serve/screens/mod.rs"]
reason = "#1911: a route is matched in its area's file (crates/server/src/serve/screens/<area>.rs), never in the router"
```

Edited in place (each keeps its `reason`). The `json!` ban now covers the whole folder but the four files that
hold one today, so a new area file is under it from its first line:

```toml
[[ban]]
pattern = "json!"
paths = ["crates/server/src/serve/screens/**", "crates/server/src/serve/kit.rs", "crates/server/src/serve/chat.rs"]
except = [
    "crates/server/src/serve/screens/fleets.rs",
    "crates/server/src/serve/screens/hosts.rs",
    "crates/server/src/serve/screens/local.rs",
    "crates/server/src/serve/screens/cards/later.rs",
]

[[ban]]
pattern = ".build_screen("
paths = ["crates/server/src/**"]
except = [
    "crates/server/src/serve/hub.rs",
    "crates/server/src/serve/screens/mod.rs",
    "crates/server/src/serve/screens/places.rs",
    "crates/server/src/serve/screens/local.rs",
]
```

Deleted from `.drover/arch-baseline.txt`: `crates/server/src/screens.rs:action 170`.

No `frozen` line: the old list's path is deleted, and a frozen router could not take a new area's two lines. No
`[[collect]]`: nothing globs the folder; an area is listed in `AREAS`, under the 300-line rule.

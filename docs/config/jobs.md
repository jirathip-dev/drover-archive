# Jobs (#1756)

A scheduled job is one config entry. `drover tick` runs each due job of each fleet that is not paused; `drover job
<fleet>` lists them and `drover job <fleet> <name>` runs one now (orchestrators and the owner).

| Key | What |
|---|---|
| `every` | `"12h"`, `"1d"`, `"7d"`; `0` or `"off"`: only by hand |
| `check` | a command run in a checkout of the integration head: it passes, nothing to do; it fails, the job files and its output is `{report}` |
| `title`, `body` | the issue; `{fleet}`, `{integration}`, `{head}` (the checked head's short sha), `{date}`, `{monday}`, `{month}`, each `vars` name, and `{report}` in the body |
| `role` | the lane that works the issue; a role the fleet does not configure runs on impl's; `design` or `architect` queues the issue with that mark, never a spawn |
| `queue` | `top` (default: its role spawned at once) or `end` (drive starts it in turn) |
| `empty` | set: a lane that ends with nothing pushed closes its issue with this line and its undo list |
| `vars` | a line like `"pinned {old}, latest {new}"`: the first line of the check's output it matches gives each `{name}` to the title and body; a failed check with no such line files nothing and logs `job-failed` with its output's tail. A title placeholder that is neither built in nor a var is a load error |

Three layers, merged key by key: the built-in entry in `roles/jobs/`, then `[job.<name>]`, then
`[fleet.<n>.job.<name>]`. A missing `title`, `body` or `role`, a bad `every` or an unknown key is a load error.

Built in, all on: `lesson` every 7d (files when `drover lesson digest <fleet> --min-fails 2` finds 2 review FAILs in the week), `triage` 1d, `deps` 30d, `hotspots`
1d (files when `drover hotspots` finds a hot file), `advisory`
1d (files when the repo's audit fails). A fleet opts out with one line:

```toml
[fleet.web.job.triage]
every = "off"
```

`prune` (#1566), off by default: a `prune` lane's one PR that removes compat code past its window, what a closed
issue removed, retired keys' branches and items with no caller (`roles/prune.md`). Monthly:

```toml
[fleet.web.job.prune]
every = "30d"
```

`integration` (#1785), off by default: `drover integration <fleet>` runs the fleet's `premerge` gate on the
integration head, once per head. A red head files
`integration: <fleet> red at <sha>` with the failing tail and the PRs merged since the last green head; the next green
head closes it. `drover waiting` and the board show the last check (sha, result, age). Hourly:

```toml
[fleet.web.job.integration]
every = "1h"
```

`rethink` (#2226), daily: `drover rethink <fleet>` counts the fleet's last 14 days of bugs: each issue queued
`--repro` or filed by `drover triage promote` opened in the window (open or closed), and each line added to the
`follow-ups: <fleet>` digest in the window (any category). An item's subsystem comes from the repo paths it names (an
issue's title and body, a digest line's `file:line`): under a crate's `src/` the module (`crates/core/src/drive.rs`
and `crates/core/src/drive/x.rs` are `core::drive`, `crates/core/src/serve/screens/x.rs` is `core::serve`), a crate's
tests their own (`crates/cli/tests/drive.rs` is `cli::tests`), else the first two path segments (`roles/jobs/x.toml`
is `roles/jobs`); an item naming several subsystems counts once in each. A subsystem with 3 or more items is due: one
`rethink: <fleet> <subsystem>` issue each, queued `--architect`, listing every item and asking for the invariant they
all break. An item an open `rethink:` issue lists never counts again. Each listed open issue with no live lane and no
open PR is blocked on it (queued first); one with either is listed and left alone. When its PR merges, each child it
blocked that is still open is closed with a comment linking the PR, each listed digest line is ticked fixed, and each
`#N` under the ADR's `## Not fixed` heading is unblocked instead.

`gatekeeper` (#1890), daily: in a repo with `.gatekeeper/run`, its `pin --outdated` exits 1 with
`pinned <old>, latest <new>` and files `gatekeeper: bump pin to <new>` for an `impl` lane (`pin latest`, then
`check` with the pinned version's skill, fix or baseline new findings, land green). No `.gatekeeper/run` or a current
pin (exit 0) files nothing; a lookup error (exit 2) files nothing and logs `job-failed`.

At most one issue per job is open, and a title that exists is never filed again. A job that fails to file logs
`job-failed`, which alerts. The old `[fleet.<n>]` keys `lessons`, `triage`, `deps` and `hotspots` are still read under the
fleet's own entry, with a doctor warning naming the lines that replace them.

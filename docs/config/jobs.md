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
| `repro` | `true`: each issue it files is queued `--repro` (its PR's first commit is a failing test) |
| `vars` | a line like `"pinned {old}, latest {new}"`: the first line of the check's output it matches gives each `{name}` to the title and body; a failed check with no such line files nothing and logs `job-failed` with its output's tail. A title placeholder that is neither built in nor a var is a load error |

Three layers, merged key by key: the built-in entry in `roles/jobs/`, then `[job.<name>]`, then
`[fleet.<n>.job.<name>]`. A missing `title`, `body` or `role`, a bad `every` or an unknown key is a load error.

Built in, all on: `lesson` every 7d (files when `drover lesson digest <fleet> --min-fails 2` finds 2 review FAILs in the week), `triage` 1d, `deps` 30d, `hotspots`
1d (files when `drover hotspots` finds a hot file no approved hotspots issue still covers), `advisory`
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

`skills` (#2915), every 7d: files `skills: <fleet> week of <date>` when `drover skill due <fleet>` finds work (existing
agent skills failing `drover skill-check` or the integration branch moved in the week, `.agents/instructions.md` missing with no
open proposal, or 2+ review FAILs in the week) and starts a `skills` lane (`roles/skills.md`, on impl's harness unless
`[fleet.<n>.role.skills]` sets one). Its PR only touches existing skills and `.drover/skill-baseline.toml`; new skills
and a missing `.agents/instructions.md` are proposals (`drover skill propose`), filed unqueued for the owner.

`security` (#2164), off by default: files `security scan: <fleet> <date>` and starts a read-only `security` lane
(`roles/security.md`, on impl's harness unless `[fleet.<n>.role.security]` sets one) to deep-scan the integration head
starting from `sensitive_paths` ([sensitive-paths.md](sensitive-paths.md)). The lane files each proven finding with
`drover security file` (queued on top with `--repro`, skipping any class+path whose issue is still open, and refusing
`NO_PROOF` without a run proof). The job is for **private trackers** (or `tracker = "local"`): on a public tracker,
`drover security file` refuses `PUBLIC_FINDING` so it never publishes a working exploit before a fix exists. Weekly:

```toml
[fleet.drover.job.security]
every = "7d"
```

`integration` (#1785), off by default: `drover integration <fleet>` asks for the fleet's `premerge` parts on the
integration head, once per head (#2458): a part that passed on that tree, as a merge's did, is reused, so the head a
merge just made runs nothing. An infrastructure error checks the head again next time. A red head files
`integration: <fleet> red at <sha>` with the failing tail and the PRs merged since the last green head; the next green
head closes it. `drover waiting` and the board show the last check (sha, result, age). A job's check may run as long
as a full premerge gate: `[limits] gate_check_max_minutes` (0: 3 × `gate_check_minutes`); past it the run fails as
`job-failed` naming that key, and files nothing. Hourly:

```toml
[fleet.web.job.integration]
every = "1h"
```

`cleanup` (#2647), hourly: the daily sweep of `.drover/tiers.toml`'s `daily` gates on the integration head; a red
sweep files `cleanup: <fleet> <date>` on top of the queue, a clean one closes it ([tiers.md](tiers.md)).

`gatekeeper` (#1890), daily: in a repo with `.gatekeeper/run`, its `pin --outdated` exits 1 with
`pinned <old>, latest <new>` and files `gatekeeper: bump pin to <new>` for an `impl` lane (`pin latest`, then
`check` with the pinned version's skill, fix or baseline new findings, land green). No `.gatekeeper/run` or a current
pin (exit 0) files nothing; a lookup error (exit 2) files nothing and logs `job-failed`.

At most one issue per job is open, and a title that exists is never filed again. A job that fails to file logs
`job-failed`, which alerts. The old `[fleet.<n>]` keys `lessons`, `triage`, `deps` and `hotspots` are still read under the
fleet's own entry, with a doctor warning naming the lines that replace them.

`explore` (#3015), off by default: a nightly UI exploration of one fleet's app in rotation, after the sweep, from the
`## Explore` block of its `.drover/verify.md`. Each new violation files `explore: <property> at <route> (<fp8>)`,
queued `--repro` at the end, at most `[limits] explore_items_max` a night (`docs/explore.md`). `every` is how often
its check looks; the night's pace is `[limits] explore_hours`:

```toml
[fleet.web.job.explore]
every = "1h"
```

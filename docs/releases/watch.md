## The release watch on a mirror's CI (#2850)

A mirror on `gitlab.com`, `dev.azure.com` (or `ssh.dev.azure.com`, `*.visualstudio.com`) or `github.com` is watched
with no other config: every `[limits] mirror_ci_poll_secs` (300; `0` off) `tick` starts `drover mirror watch <fleet>`
under `mirror-ci-<fleet>.lock`, never in a drive pass. It reads each mirror's newest ended pushed run on `staging` and
`main` with the host's own CLI (`glab api`, `az rest`, `gh api`), signed in with the mirror's https `key` when set, else
the host CLI's own login.

- A red job is rerun once. Green on the rerun is a flake (`watch-flake`): nothing is filed.
- An infrastructure red (runner lost, agent gone, a job timed out before a step ran, a registry or network error
  before any build error) is rerun up to `check_infra_tries` (3), then one `watch-down` alert; it is never filed.
- A code red on the rerun files `release: <fleet> <job> red at <sha7>` on top of the queue (impl spawned) with the
  step, the first error, the log tail, the run link and the PRs since that job's last green run; its AC asks for a
  cheap PR-time check, or the fix PR's `## Prevention` says why none is cheap. One line goes to the repo's desk thread.
- A later red of that job (any run, `staging` or `main`) adds a line under the issue's `## Later failures` (the
  last ten); never a second issue.
- `drover merge` writes its evidence comment but leaves a watch's issue open; the issue closes when the job is green
  on every branch it was red on. A red at a sha holding the merged fix sends the issue back to a fix round
  (`watch-refix`); a second one is `STUCK`. A red past `base_red_hours` is one `watch-red-long` alert.
- A watch's view of a job only moves forward (#3042): it never acts on a run older than, or the same run and attempt
  as, the newest one it handled; closing the issue by hand ends the episode but keeps that mark. A job red with an
  open issue under the other watch on the same mirror adds to that issue, never files a second.

`drover mirror ci <fleet> [--json]` lists each watched job's state from the log, with no CI call; a green job shows
the last green run seen on each branch.

### The nightly watch (#2785)

A fleet with `local_nightly = false` runs its heavy nightly gates on a mirror's CI. The same step reads that mirror's
newest ended scheduled run on the integration branch. On Azure a pipeline with any scheduled build is the nightly
watch's alone, whoever queued the build (#3042); the release watch skips it:

- A first red night (a code red) is one line in the repo's desk thread with the run link, the red job and the PRs
  since the last green night; nothing is filed or rerun, and no start is held. An infrastructure red is rerun as above.
- A second red night in a row files `nightly: <fleet> red at <sha7>` on top of the queue: one issue per fleet and
  mirror, every red job of later nights added to it under `## Later failures`.
- A green night closes it. Once the fleet has seen one green night, an issue open through `sweep_red_max` (3) red
  nights holds every other queued issue's first start (`sweep-red`), as a cleanup issue does.
- `drover integration <fleet> nightly` prints each mirror's last scheduled run, green or red, with its link and the
  open issue; it exits 0, so the `nightly` job files nothing for such a fleet.

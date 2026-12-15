## Local releases (`release = "local"`)

After cutover drover builds, signs and serves its own releases from our hosts; no GitHub is involved.

### The pipeline

The repo's `.drover/pipelines/release.toml` (herdsman's is in this repo) is a Pipelines file like any other (read from
the integration head, steps on our hosts, `drover pipeline show` for a run's logs). It runs `on = ["merge"]`,
`branch = ["main"]` (owner, 2026-12-06: staging builds stop): each merge into main queues one run at the new head.

`coalesce = "running"`: a newer head of the same branch supersedes the older runs of that line, the queued ones and
the running one (its process group ended, its checkout removed). Any pipeline file may set `coalesce`: `"queued"`
supersedes only the queued runs, `"running"` the running one too; unset, every head runs (a pipeline that deploys or
writes a note per merge must not skip one). A head run's line is its PR's branch, so the built-in `check`
(`"running"`) drops the check of a PR's old head on a new push. A superseded run ends `superseded` and logs
`check-superseded` with the run that replaced it; its steps not yet done are `skipped`, each log saying
`superseded`. It is no failure: no `pipeline-failed`, no `release-failed`.
herdsman's steps:

| step | host | what |
|---|---|---|
| `build-macos` | tagged `mac`, heavy slot, `timeout = "90m"` | `cargo build --release --locked -p drover -p drover-serve` in a detached worktree of the bare repo; the binaries go to dist/drover-aarch64-apple-darwin and dist/drover-serve-aarch64-apple-darwin (#1755). It keeps nothing: an unsigned binary is never published. |
| `sign-macos` | tagged `mac` | `scripts/release-sign.sh` on each file (sign, notarize, verify, as in the workflow above), with the five secrets below; keeps both only when every check passed. |
| `build-linux` | tagged `linux` | `optional = true`. No host has that tag today, so the step is skipped and the release goes out macOS-only (`release-partial`, the #1288 rule reversed). No cross toolchain is added. |

The two macOS steps share the run's checkout, so they run on the main host (a Mac). `needs` picks the main host
only when its tags fit (no step runs on another drover host).

When the run ends green, drover publishes every file a step kept under `dist/`:

- the folder `<forge_path's parent>/releases/<fleet>/<tag>/` (for herdsman `~/forge/releases/herdsman/<tag>/`): the
  binaries (mode 755) and their `SHA256SUMS`, put in place by one rename, so a host never reads half a release;
- the git tag in the bare repo, at the run's sha; the mirror push that follows (step 6) carries it.

Tags are the same names as GitHub's: `build-<sha7>` for main (kept for good) and `build-staging-<sha7>` for staging
(a pipeline whose `branch` names staging). Each staging publish removes staging releases published more than 14 days
ago, folder and tag (`release-pruned`).
A step marked `optional` that was skipped or failed is a `release-partial` note naming it; the rest still ships.

A failed build or signing step never turns staging red: nothing is published, no tag is made, and drover logs
`release-failed` (pushed) with the step and its log's tail (secrets masked). `self-update-waiting` names that step
and its error, as it names the workflow's failed job today. `drover pipeline rerun <fleet> <id>` tries again.

### Secrets

The sign step gets them as step secrets; the owner enters each with `drover secret request` (a masked card). They
reach the step through a 0600 file read and removed as its shell starts, never argv; they are masked in its log and
its `release-failed` tail; a kept file holding one is dropped (the step errors, nothing is published). A step with
secrets runs only on a merge run at a sha on the integration branch, staging or main, never on a `head` run.

| Name | What |
|---|---|
| `MACOS_CERT_P12` | the Developer ID Application certificate and key, a base64 `.p12` |
| `MACOS_CERT_PASSWORD` | that file's password |
| `ASC_API_KEY_P8` | the App Store Connect API key, a base64 `.p8` |
| `ASC_API_KEY_ID` | its key id |
| `ASC_API_ISSUER_ID` | its issuer id |

No registry token is ever a drover secret: public packages publish from their mirror's own CI (trusted publishing),
see the mirror mode below.

### How hosts read it

`self-update` asks the fleet's forge for the release (`SHA256SUMS`) and for each asset's source. On the main host
(its bare repo is there) it reads the folder and copies the file.
The checksum and `--version` checks are the same as for a GitHub release.

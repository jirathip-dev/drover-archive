# Releases and updates (#1275)

drover installs only signed release builds, on every host, through one path. Nothing builds drover from source on
a host outside a release run. The design is in [architecture/self-update-prebuilt](architecture/self-update-prebuilt/README.md).

## Release mode

Each fleet says who builds and serves its releases with `release` in its `[fleet.<name>]` table:

| `release` | who builds | where hosts read it | default for |
|---|---|---|---|
| `github` | the GitHub release workflow (below) | GitHub releases | `forge = "github"` |
| `local` | the repo's `release` pipeline on our hosts | the local forge's releases folder | `forge = "local"` |
| `mirror` | the mirror's own pipeline (drover only tags main) | nowhere: `self-update` never reads it | |
| `mirror:<name>` | the workflow drover dispatches on mirror `<name>` | that mirror's GitHub releases (a GitHub mirror), else nowhere | |

`release = "github"` with `forge = "local"` is refused at config load (GitHub's workflow never sees that forge's
merges), as are `local` and `mirror` on a GitHub forge and `mirror` without a `[[fleet.<n>.mirror]]`.

## The release workflow (`release = "github"`)

For fleets still on `release = "github"`, the repo's GitHub release workflow runs after its `ci` workflow ends green on
a push to main or staging (`workflow_run`). (Herdsman itself uses `release = "local"` via `.drover/pipelines/release.toml`.)
It builds `aarch64-apple-darwin` (macOS runner) and `x86_64-unknown-linux-gnu` (the oldest hosted Ubuntu, for a low
glibc floor), then publishes one GitHub release:

| | main | staging |
|---|---|---|
| tag | `build-<sha7>` | `build-staging-<sha7>` |
| kind | release, kept for good | prerelease; the staging run deletes those over 14 days old, tag included |
| assets | `drover-aarch64-apple-darwin`, `drover-x86_64-unknown-linux-gnu`, their `drover-serve-*` twins (#1755), `SHA256SUMS` | the same |

The macOS binary is signed with the owner's Developer ID Application certificate (hardened runtime, secure timestamp,
identifier `drover`) and notarized with an App Store Connect API key by `scripts/release-sign.sh`, which then checks
it with `codesign -dv`, `codesign -v -R=notarized --check-notarization` and `spctl -a -vv -t install`. A bare binary
cannot carry a stapled ticket, so the notarization is recorded with Apple and checked online. Only the signed binary
is published.

#2366: the script brings its own intermediate: it imports Apple's Developer ID Certification Authority (G2), vendored
as `scripts/certs/DeveloperIDG2CA.cer`, into its temporary keychain after checking the file's sha256 against the one it
pins (a mismatch exits non-zero before `codesign`). Signing needs nothing from the host's login or System keychains
and fetches nothing from the network.

A failed build, signing or publish step ends its job green with an error annotation, so the workflow never turns
staging red. #1288: a failed macOS build or signing publishes the Linux build alone (its `SHA256SUMS` lists only it), so
the Linux hosts still update; a failed Linux build publishes nothing. No release shows up as `self-update-waiting`,
which names the release run's failed job and its first error annotation. Re-run the workflow run; the next pass
installs.

#2459: `drover pipeline stats <fleet> [--days N]` (default 7) gives, per pipeline, its runs to a verdict, the time from
the push (the run queued) to its verdict (median and p90) and the wait before it started; per part, slowest first,
its runs, the share reused from a result row, the median and p90 on the run clock, how long after the push it started
and where it ran (the main host's name, or `runners <tag>`). A `turn done` that queues the head's check no longer
waits for the next full drive pass to start it: the kick its turn end sends starts the fleet's queued runs.

### Secrets

Set by the owner in the repo's `release` environment (branches main and staging); only the macOS job reads them:

| Name | What |
|---|---|
| `MACOS_CERT_P12` | the Developer ID Application certificate and key, a base64 `.p12` |
| `MACOS_CERT_PASSWORD` | that file's password |
| `ASC_API_KEY_P8` | the App Store Connect API key, a base64 `.p8` |
| `ASC_API_KEY_ID` | its key id |
| `ASC_API_ISSUER_ID` | its issuer id |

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

#2453: a step is red only with proof it ran in its run's own checkout: `pipelines::checkout` makes, verifies (`HEAD`'s
tree is the run's tree) and removes it, and `pipelines::place` checks it before the command and after any result. A
checkout that cannot be made (a stale lock first gets a fresh folder), one gone or changed under a step, no heavy
slot, or a step's first timeout on its tree is an infra try: the run is queued again, with no failed step, no red
check and no fix round. A second timeout of that step is red, `timed out twice`. After `[limits] check_infra_tries`
(3) the run is `held` and `checks-down` is pushed once per fleet, place and episode (`checks-up` ends it); a held run is
queued again on a new drover build, a rerun (`drover forge rerun`), after `start_hold_hours`, or, held on a gate
killed at its load-scaled budget, after `ci_start_minutes`; `drover waiting` names the hold. A local check's
`held` and `error` roll up as pending with their reason (`drover pr` names it), never as a failed check; `error`
goes to the fleet's orchestrator once, then one pushed owner card (`check-error`).

#2456: a check or pipeline run is parts, and a part that passed on a tree is a result row (`check_results`: fleet,
tree, the merge base's tree for a gate, the part's sha256 of name and command, platform). The next ask at that tree
reuses it: the step is `reused`, its log one line naming the run that passed it, and a run whose parts all have a row
ends `success` as it is queued, with nothing started. Only a pass is a row: a red part, an infra try, a step with
`secrets` or `approve`, a step with `reuse = false` and a gate gatekeeper lists as `cache = false` never are. The
built-in check is a set (each `done_checks` entry, fast, then `local_check` or one part per gatekeeper gate; a red part
ends its tier, the others in it still run); a pipeline file's steps are a chain, reused whole or not at all, so a
release (its sign step holds secrets) builds again at a tree it built. A step may say `fast = true` (the fast tier)
or `reuse = false`. A row older than `[limits] result_max_age_days` (14) is not reused and is deleted. A schedule's or
a run card's run reuses nothing. `drover pr` and `drover pipeline show` print the tiers (`fast 4/4 · full 11/19 (3
reused)`) and each part that is not green; #2457: the rollup marks each fast part `"tier": "fast"`, and a PR's
review starts once those are green while the full tier still runs; `drover forge rerun` runs the parts with no row, `--all` forgets the tree's
rows first. A part sent through runners is a row for its tag's platform; one the main host ran in its stead never is.

#2685: a pipeline file and each of its steps may say `paths = ["glob", …]` and `paths_ignore = ["glob", …]` (`**`
any path, `*` anything but `/`, `?` one char; relative to the repo's root). A file concerns them when a `paths` glob
matches it (no `paths`: any file) and no `paths_ignore` glob does. The changed files are counted from a head's merge
base with the integration branch, or from the pipeline's last run that ran on a merge's or tag's line (else the
branch's head before the merge). A head, merge or tag none of whose changed files concerns the pipeline records a run
`skipped (paths)` (`pipeline runs`, `pipeline ls`): no step runs and no alert fires. A step none of whose changed files
concerns it is `skipped (paths)`, its log says so, and the run's state comes from its other steps. A step with a
filter is a result row keyed by its inputs (the sha256 of the files it concerns at the run's sha, with its command),
not the whole tree: a green row for the same inputs reuses it even inside a chain, and `pipeline stats` counts it as
reused. A `schedule` or `card` run ignores every filter and runs in full. A bad glob is `pipeline-invalid`, and the
`check` file takes `paths` only on its steps (it is a PR's CI). For example, Rust and web legs that skip each other's
merges:

```toml
on = ["merge"]
paths = ["crates/**", "web/**", "Cargo.*"]
paths_ignore = ["**/*.md"]

[[step]]
name = "clippy"
run = "cargo clippy --workspace"
paths = ["crates/**", "Cargo.*"]

[[step]]
name = "web"
run = "pnpm -C web test"
paths = ["web/**"]
```

#2507: a gate part the main host runs passes gatekeeper `--results <state dir>/checks/results/<fleet>`, so CI keeps
its own gate records and never takes the answers a lane's `check --gate` left in the host's; a lane's line names no
folder, and a part sent through runners keeps that machine's default.

#2460: a reviewer reads the head's parts in `drover pr` and never reruns them. A command it must run itself (a
`Repro: run` or `Perf:` block's) goes through `drover forge run <fleet> <sha> -- <cmd>`: one part, `plan::adhoc`, run
by Pipelines in its own checkout of `sha` through `pipelines::place`, never in the reviewer's worktree. It prints the
exit code and the log's path, and exits with that code (`75` when it did not run to an end: an infra try, a hold, or
another process running it). Its pass is a result row, so the same command at the same tree is answered from it; a
red run is never kept and the next ask runs it again. The verdict quotes those logs.

#2454: with `[fleet.<n>] check_on` (or a step's `on`) a part runs through `runners run --tag <on>` on a build
machine, and the main host runs it only when runners sends it back (`docs/config/check-on.md`): `75` at once, `64`,
`78` and `79` with `checks-down` for the tag. Its log names the machine (`# ran on air`), or why the main host ran it
(`# ran on the Mini: <why>`); its exit code, log and kept files land where a main-host run's do. A `65` (the tree's
own `.runners/needs.toml` refused) is red; a `69` (a need no machine meets) is one `checks-down` card and an infra
try; a `76` (lost) is an infra try. Away, a part holds no heavy slot of the main host; there it runs `runners run
--local` in one. The ssh path to another drover host is gone: a step's `needs` pick the main host or wait (or skip,
`optional`).

#2504: a run that builds on the main host (a `heavy` part not sent away) holds one slot from its first part to its
last: `<cache>/<fleet>/slot-<n>/co`, a working copy of the forge with its build folder inside (`co/target`), no
variable naming a build folder. It takes the free slot its line (the PR's branch) used last, else the one used most
recently, else a new one while the fleet has fewer than `check_slots` (3); with none free, or under `min_free_gb`, the
run stays `queued`, never an infra try. Git moves the slot to the run's tree (`checkout --force --detach`), then
everything the last run left goes but cargo's profile folders. A new slot is cloned copy-on-write from the newest
idle one, its sources then made newer than the clone. A step's log says it under its first line: `# drover slot <n>:
warm from <line> at <sha>`, `new, cloned from slot <m>`, `new, empty` or `cold (<why>)`. A red part on a warm slot
whose log has a cache sign (rustc's "can't find crate" family, an internal compiler error, an sccache error) is no
red: the slot is deleted (`slot-dropped`) and the run queued again cold, an empty new slot with `RUSTC_WRAPPER` empty;
red there is the tree's own. A timeout in a slot's first run never counts toward "timed out twice". `forge rerun` and
`pipeline rerun` start cold. A run with a `secrets` or `approve` part (a release), with no `heavy` part, or whose parts
all run away takes no slot: a checkout of its own, made and removed by the run; a release's builds with
`RUSTC_WRAPPER` empty, from its sources alone. Housekeeping deletes an idle slot made over
`pipeline_cache_max_age_days` (14) ago, and the old per-pipeline keys and build-folder slots (no `co/`).

#2713: drover trusts its own checkouts for mise. Every part the main host runs (a check's, a pipeline step's, a
`forge run`'s) gets `MISE_TRUSTED_CONFIG_PATHS` set to its checkout's parent (the slot folder, or the state root a
checkout of its own sits in), ahead of any value the env already had; the user's mise config is never changed. A red
part whose log carries mise's refusal (`... is not trusted`) is an infra try, never red and never a fix round.

#2725: a red part whose log says the disk is full (`No space left on device`, `os error 28`), or that ends while `/`
has under `min_free_gb` free, is an infra try too; the run is queued again and waits for disk before it starts, and
that wait shows in `drover pr` and `drover waiting`. No infra part leaves a result row, so `forge rerun` runs it again.

#3008: a red part whose log shows its build killed by a signal (`Terminated: 15`, `signal: 15`, `Killed: 9`) is an
infra try as well, retried under `check_infra_tries`; and `drover check`'s serve cleanup counts only a process whose
program is `drover-serve` or `drover serve`, never a `cargo build -p drover-serve` that only names it.

#2738: the refs a step's checkout has. A slot (or a run's own checkout) is a worktree of the forge's bare repo: its
`refs/heads/<b>` are the forge's own, and before each run drover writes `refs/remotes/origin/<b>` for every branch the
forge has (removing those of deleted branches), so `origin/<b>` and `<b>` name the same commit. A merge's `premerge`
runs in its stack's worktree of the fleet clone: before its parts run, `<integration>` and `origin/<integration>`
point at the exact integration sha the merge commit is built on, a warm worktree from an older run included (the
clone's own `<integration>` branch only moves forward, so a commit of yours on it is never dropped). Every part gets
`DROVER_BASE_SHA` (that sha for a premerge, the merge base a gatekeeper check split on, else empty: a plain push run
has none) and `DROVER_HEAD_SHA` (the PR head; with no PR, the sha the run checks out). A premerge run records its base:
`drover pipeline show` prints it as `base <sha>`.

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

## Mirror mode (`release = "mirror"` and `release = "mirror:<name>"`)

Nothing is built on our hosts and nothing is downloaded. When main moves in the bare repo (and no tag already points at
its head), drover tags its head `build-<sha7>` there (once, `release-tagged`) and the mirror push carries the tag and
the code to every mirror. A `release.toml` is not run on such a fleet. `self-update` never reads a `release = "mirror"`
fleet; on `release = "mirror:<name>"` with a GitHub mirror it reads main's `build-<sha7>` release there (`SHA256SUMS`,
then each asset's download URL) with the same checksum and `--version` checks as a local release, and flipping
`release` back to `"local"` reads the local forge again. Production approvals stay in the mirror's own system.

- **`release = "mirror"`:** every mirror's own tag-push pipeline builds, tests and deploys (for example Azure Pipelines
  or a GitLab `.gitlab-ci.yml` release job with trusted publishing).
- **`release = "mirror:<name>"`:** requires `forge = "local"` and a configured `[[fleet.<fleet>.mirror]]` named `<name>`
  on a supported CI host. Standby mirrors still receive git pushes, while drover dispatches the release workflow on
  `<name>` only whenever a release tag (`v*` or `build-<sha7>`) is pushed:
  - **GitHub:** `POST repos/{repo}/actions/workflows/{release_workflow}/dispatches` (default `release_workflow =
    "release.yml"`) with `{"ref": "<tag>", "inputs": {"tag": "<tag>", "runner": "<release_runner>"}}` (omitting `runner`
    when `[fleet.<fleet>] release_runner` is unset).
  - **GitLab:** `POST projects/{id}/pipeline` with `ref = "<tag>"` and variables `RELEASE_TAG=<tag>` (plus
    `RELEASE_RUNNER` when `release_runner` is set).
  - drover's own `.github/workflows/release.yml` is that workflow: dispatch-only, it builds `drover` and `drover-serve`
    for `aarch64-apple-darwin`, signs and notarizes them with the `release` environment's five secrets, and publishes
    them with `SHA256SUMS` to the tag's GitHub release, the same names the local release uses. A release cut's
    `--dry-run` names the workflow it would dispatch.
  - Records a passive `release-dispatched` event on success (preventing duplicate dispatches for the same tag) or
    `release-dispatch-failed` on error (retried on the next mirror step or `drover mirror push`).
  - `drover mirror watch <fleet>` watches push runs and the latest dispatched release tag on `<name>`, respecting each
    mirror's `watch` filter.

## Public release asset mirroring (`publish_releases = true`)

By default, a mirror carries git refs only (`publish_releases = false`). A `v*` tag reaches it like any other ref
(fast-forward only, the leak check first). A public mirror gets no other tag (`build-*` markers stay home) unless it
is a release: the fleet's `release = "mirror"` tag, or a tag with a local release to publish here (#3051); and a mirror's own CI can build its own release page without drover calling
the mirror's release API.

For `release = "local"` fleets that build and Developer ID sign binaries locally on the main host, set
`publish_releases = true` on a GitHub `[[fleet.<fleet>.mirror]]` so public users get GitHub Releases with the signed
assets while signing certificates never leave the main host:

1. `release` / `release-tag` builds, signs, and writes `dist/*` and `SHA256SUMS` to
   `<forge_path's parent>/releases/<fleet>/<tag>/`, creates the git tag, and starts a mirror step.
2. After `mirror step` / `drover mirror push` pushes the tag to a GitHub mirror with `publish_releases = true`:
   - When `public = true`, drover runs the `PUBLIC_LEAK` hygiene check on the tag name, tag/release notes, and asset
     names first; any hit refuses publishing and logs a passive `release-mirror-failed` event (`code = "PUBLIC_LEAK"`).
   - Otherwise drover publishes idempotently using `gh release create <tag> <files...> --repo <owner/repo> --title <tag>
     --notes <notes>` (passing `--prerelease` for `build-staging-*` tags). If the GitHub Release already exists, it
     uploads any missing assets with `gh release upload ... --clobber` or skips when all assets are already present.
   - Uses the mirror's `key = "secret:<NAME>"` via `GH_TOKEN` when set on an HTTPS mirror, else the host's `gh` login.
   - Logs a passive `release-mirrored` event (`mirror`, `tag`, `assets`, `url`) on success, or `release-mirror-failed` on
     failure without blocking or rolling back the local release (retried idempotently on the next mirror step or
     `drover mirror push`).

`drover mirror status <fleet>` and `drover release <fleet> status` show each fleet's configured `release` target (and
`release_runner` when set) and which mirrors have `publish_releases = true`.


## Self-update

`dev.drover.update` runs `drover self-update` every 5 minutes (`drover setup` or `timer install` writes it). It
fetches `[self_update] branch` (default `main`) of the drover fleet and reads that head's release (`SHA256SUMS`: one
`gh release download` on `release = "github"`, the releases folder on `release = "local"`).

1. **No release yet:** nothing changes and nothing is built. The pass prints that it waits, and logs
   `self-update-waiting` once per head when the release is still missing `[limits] self_update_wait_minutes` (45)
   after the head was first seen (`self-update-seen`).
2. **Stage:** when the main host is not on the head (#1296: or, on macOS, its binary is not Developer ID signed,
   as `drover doctor`'s signature row shows), it downloads its asset to `drover.new` beside its live binary,
   checks it against `SHA256SUMS`, checks that `drover.new --version` names the head's sha and, where a fleet.toml is,
   runs `drover.new doctor --config-only`. Any failure removes `drover.new`, keeps the live binary and alerts
   `self-update-failed` once per head; a release with no asset for it (a Linux-only release) is such a failure. #1755: it
   stages `drover-serve.new` beside it from the `drover-serve-*` asset the same way, and a build counts as live only
   when both binaries report it; the swap renames both. The
   host needs `curl` and `sha256sum` or `shasum`.
3. **Swap:** once staged, the same pass swaps the binary (`self-updated`), runs `profiles sync` and hands serve
   over: the running serve starts the new binary on its listening sockets, drains and execs it in place. A serve that does not answer on `<state dir>/serve-<port>.sock`
   is restarted instead. A restarted serve must run with a pid and answer on its port; else it is bootstrapped
   again once, and a serve still down alerts `serve-down` with the launchctl error. `drover check` bootstraps an
   installed serve job that is not loaded (`serve-revived`).

`drover self-update --dry-run` prints the build and what the pass would do; `--pause` / `--resume` toggle it
(logged). #1031: the doctor gate also says `hello` to the local `shed serve`; a server on another shed protocol fails
it, so the old drover stays and the alert goes out once per mismatch.

`[self_update] staging_serve = true` (off by default) installs the staging head's `build-staging-<sha7>` the same way
into `<state dir>/update-staging/bin/drover` and runs it as `dev.drover.serve-staging`: `serve --read-only` on
`staging_addr` (default `127.0.0.1:7787`).

## A manual install

Get the asset for the machine from the release of the sha you want, check it, and put it in place. From GitHub
(`release = "github"`):

```sh
t=build-<sha7>; a=drover-aarch64-apple-darwin   # or drover-x86_64-unknown-linux-gnu
gh release download "$t" -R <owner>/<repo> -p "$a" -p SHA256SUMS
grep " $a\$" SHA256SUMS | shasum -a 256 -c -
b=~/.local/share/drover/bin; mkdir -p "$b"; chmod 755 "$a" && mv "$a" "$b/drover.new" && mv "$b/drover.new" "$b/drover"
```

From a local release (`release = "local"`), the release folder `<forge_path's parent>/releases/<fleet>/<tag>/`
(herdsman: `~/forge/releases/herdsman/<tag>/`). On the main host, copy from it:

```sh
t=build-<sha7>; a=drover-aarch64-apple-darwin; d=~/forge/releases/<fleet>/$t
cp "$d/$a" "$d/SHA256SUMS" .
```

On another host, read it over ssh from the main host (the double quotes keep `~` for the main host's shell):

```sh
t=build-<sha7>; a=drover-aarch64-apple-darwin   # or drover-x86_64-unknown-linux-gnu
d="~/forge/releases/<fleet>/$t"
ssh <main-host> "cat $d/$a" > "$a" && ssh <main-host> "cat $d/SHA256SUMS" > SHA256SUMS
```

Then check it and put it in place, as above (the `grep … | shasum -a 256 -c -` and `b=…` lines).

Switching the main host from a locally signed build to the Developer ID build asks once per Keychain item to allow
the new signature.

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

## Cutting a release (`drover release`, #2897)

`drover release <fleet> patch|minor|major [--dry-run] [--wait] [--timeout <secs>]` computes the next SemVer version from
the highest `vX.Y.Z` tag (a `vX.Y` tag counts as `X.Y.0`; ignoring `build-*` and pre-release tags; `0.0.0` when
untagged). Manifests already at exactly that version are released as they are; a version below the Cargo or
package.json manifests', or Cargo and package.json disagreeing, refuses `VERSION_CONFLICT` (#3004). It writes a single bump commit on
`release/vX.Y.Z`, opens a bump PR against the fleet's integration branch (`staging`), runs it through the normal CI and
review gates (no `impl` lane is ever spawned), promotes `staging` -> `main` through the guarded promotion path
(`drover promote`'s checks, `pre-receive` hook, and `promoted` event), creates and pushes annotated tag `vX.Y.Z` on
`main`, triggers release pipelines, and pushes mirrors once `main` and the tag are both in place.

Subcommands:

- `drover release <fleet> patch|minor|major [--dry-run] [--wait] [--timeout <secs>]` — start a release cut (or preview
  version, targets, changelog, and lockfiles with `--dry-run`).
- `drover release <fleet> status [--json]` — inspect the active release's phase, bump PR, merge sha, or failure step.
- `drover release <fleet> resume [--force --reason "<why>"] [--wait] [--timeout <secs>]` — continue a halted release from
  its failing step: re-triggers gates after a red check/verdict or manual fix, auto-merges `staging` on pure bump-only
  conflicts (refusing `MANUAL_CONFLICT` if manual commits were pushed), or retries guarded promotion and tagging.
- `drover release <fleet> abort [--reason "<why>"]` — close the bump PR and delete `release/vX.Y.Z` before merge
  (refused `ALREADY_MERGED` once merged).

Permissions (`[fleet.<name>] release_by`):

- `release_by = "owner"` (default): only the owner may run `patch|minor|major|resume|abort`.
- `release_by = "orchestrator"`: an orchestrator may run `patch`, `minor`, `resume` (without `--force`), and `abort`
  when the fleet is not paused or held. `major` and `resume --force --reason` remain owner-only, and worker lanes are
  always refused (`OWNER_ONLY`). `status` and `--dry-run` are read-only.

### `.drover/release.toml`

Optional per-repo manifest on the integration branch. Unknown fields (including inside `[[target]]` and `[changelog]`)
and paths outside the repo root are refused (`SPEC_INVALID`).

```toml
tag_prefix = "v"      # default "v"
lockfile = "auto"     # "auto" | "cargo" | "npm" | "pnpm" | "yarn" | "none"

[[target]]
kind = "cargo"        # "cargo" | "package-json" | "plist" | "xcconfig" | "pattern"
path = "Cargo.toml"   # default "Cargo.toml"; bumps workspace/package + internal dependency versions

[[target]]
kind = "package-json"
path = "web/package.json" # default "package.json"; bumps workspace packages and internal deps (skips workspace:*)

[[target]]
kind = "plist"
path = "App/Info.plist"
key = "CFBundleShortVersionString" # default "CFBundleShortVersionString"

[[target]]
kind = "xcconfig"
path = "Config/Version.xcconfig"
key = "MARKETING_VERSION" # default "MARKETING_VERSION"

[[target]]
kind = "pattern"
path = "src/version.txt"
match = "VERSION = {version}" # literal template; matches exact count
count = 1             # default 1

[changelog]           # optional
path = "CHANGELOG.md" # default "CHANGELOG.md"
unreleased = "## [Unreleased]" # default "## [Unreleased]"
section = "## [{version}] - {date}" # default "## [{version}] - {date}"
require_notes = false # when false and Unreleased is empty, synthesizes bullets from git commits
```

#3087: a top-level `generate = "scripts/changelog.py --release {version}"` (optional, above the first `[[target]]`)
is a shell command run at the repo root after the versions, changelog and lockfiles are written, `{version}` filled
in; its output goes in the bump commit, and a failure halts the cut (`GENERATE_FAILED`). Then, with or without
`generate`, each file `.drover/arch.toml` lists as `generated` must match what its `generate` command writes at the
bump commit: any that do not are named and the cut halts before the branch is pushed or the PR opened
(`GENERATED_STALE`). `--dry-run` prints the command it would run as ``generate `<command>` ``.

Defaults when `.drover/release.toml` is absent:

- Root `Cargo.toml` -> `kind = "cargo"`, `path = "Cargo.toml"`, `lockfile = "auto"` (refreshes `Cargo.lock` via
  `cargo update --workspace --offline` when present).
- Root `package.json` -> `kind = "package-json"`, `path = "package.json"`, `lockfile = "auto"` (refreshes
  `pnpm-lock.yaml` / `package-lock.json` / `yarn.lock` next to bumped targets when present).
- Both present -> both targets in order; root `CHANGELOG.md` is added automatically only when it contains a
  `## [Unreleased]` or `## Unreleased` heading.
- Neither present -> refused `NO_RELEASE_CONFIG`.



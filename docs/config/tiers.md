# Gate tiers and the daily sweep (#2647, #2648, #2649)

`.drover/tiers.toml` in a repo gives its gates a tier (ADR: the tiers page of #2485, over `docs/architecture/ci-checks/adr.md`).
A PR check reads `.drover/tiers.toml` at the merge base (#2649): gates under `daily` (and `local/coverage`) drop out of
the PR check and run in the daily sweep; `fast` names the fast tier (when unset, gatekeeper's done selection picks it).
A cleanup issue's PR keeps the daily gates so it proves the sweep's findings are gone.

```toml
daily = ["rust/complexity", "rust/dead-code"]   # the gates the daily sweep runs
fast  = ["core/arch", "rust/fmt"]                # the PR check's fast tier; a gate is never both

[run]                                            # a repo's own daily commands, by name (no gatekeeper needed)
knip = "pnpm knip"
```

The file does not load when `daily` names a hard rule: `core/arch`, `core/hygiene`, `core/rules`, `core/ratchet`,
`core/pr-body`, or any gate `.drover/rules.md` names after `enforced by`. The error names the gate, and `drover turn done`
refuses a PR head whose `.drover/tiers.toml` does not load (`DONE_CHECK`).

The built-in `cleanup` job ([jobs.md](jobs.md)) runs `drover integration <fleet> sweep` hourly on a local fleet:

- With no file at the integration head, it does nothing.
- The promotion guard asks a sweep only when the head has a daily part (#3037): a fleet with `when = "nightly"`
  gates but no daily part (no file) is guarded by the integration head's check instead, and a refusal names it.
  A check at a branch head with no PR skips the gates that read a PR body and diffs from `main` when `main` is
  an ancestor of the head, else from the last `v*` tag (#3179), so it checks what a promotion carries.
- When the head moved since the last sweep and `[limits] sweep_hours` (24) passed since the last one was asked, it
  asks for one run of the pipeline `daily` at the head: each daily gate on the whole tree (in a repo with
  `.gatekeeper/run`), then each `[run]` command. Every part runs: a red one does not stop the others.
- The promotion guard never waits on `sweep_hours` (#3086): a `drover promote` or release cut refused
  `PROMOTE_BLOCKED` with no sweep read at the head asks for that sweep itself and names its run, and
  `drover integration <fleet> sweep` asks it at once while a nightly fell back at the head or a release is halted
  `PROMOTE_BLOCKED`. `drover release <fleet> resume` continues once it is green.
- A release cut whose guard reads the integration head's check (nightly gates, no daily part) waits for it
  instead of halting (#3319): after the bump PR merges it queues the check at the merge commit on a local
  forge, `drover release <fleet> status` shows `waits on: check at <sha>`, and drive promotes and tags once it
  is green; only a red check halts `PROMOTE_BLOCKED`. A promote push that finds `main` already at the target
  counts as done; `main` moved elsewhere mid-push halts `MAIN_MOVED`, never `PROMOTE_GUARD` (#3320).
  On a `nightly = "mirror:<name>"` fleet (#3187) a refusal on a nightly run that is not at the integration head
  says how many commits behind it is and dispatches the nightly at the head at once, once per head; a red run at
  the head itself dispatches nothing.
- In a repo with `.gatekeeper/run` the sweep also runs gatekeeper's nightly gates in CI mode (one part, `nightly`:
  `--nightly --ci`) and, when the tree has `.gatekeeper/gates/coverage.toml`, `local/coverage` in CI mode (#2650).
  A coverage drop is a cleanup finding like any daily gate's. The nightly part never is: on a local fleet the
  `nightly` job's check (`drover integration <fleet> nightly`) reads the last ended sweep's nightly part and files
  `soak: <gate>` per red gate, as it does from gatekeeper's scheduled run on a GitHub fleet.
- Once that run ends it is read once and logged `sweep-checked`. Clean: the open cleanup issue closes. Red: one
  `cleanup: <fleet> <date>` issue goes on top of the queue for an `impl` lane, listing each finding line by gate and
  the PRs merged since the last clean sweep. Each red gate also names its full log, kept under
  `pipelines/<fleet>/<run>/` once the checkout is gone, with its finding count when the log states one (#3047).
  A red sweep while that issue is open files nothing.
- A run that is held, cancelled or ends in error (an infrastructure fault) is never read: it files nothing, logs no
  `sweep-checked`, and the next sweep is asked once `sweep_hours` passed.

## The ratchet (#2648)

- Each red `sweep-checked` names the open cleanup issue and counts `sweeps`: the red sweeps that issue has stayed
  open through (the sweep that filed it is not one).
- When that count reaches `[limits] sweep_red_max` (3), one `sweep-red` alert goes out and the fleet holds new work:
  every other queued issue's first start is refused `SWEEP_RED`, `drover next` skips it and `drover waiting` says
  `waits for the cleanup to land: #N open through 3 red sweeps (<gates>)`. The cleanup issue itself still starts,
  PRs in flight still merge, and the owner's or an orchestrator's `spawn --force` starts one (logged `override`).
- The hold ends when the cleanup issue merges or closes. Its merge asks for a sweep of the new head at once, not
  after `sweep_hours`.
- `sweep_red_max = 0` never holds.

`drover status` and the board show the last sweep: `sweep <sha> clean|red: <gates> <age> ago · cleanup #N`.

## Nightly target, runner selection, and per-mirror `watch` filter (#2968)

Each fleet chooses where its nightly runs and which mirrors `drover mirror watch` polls from `fleet.toml`, without repo PRs:

```toml
[fleet.web]
nightly = "mirror:github"       # "local" | "runners:<tag>" | "mirror:<name>" | "off"
nightly_runner = "ubuntu-latest" # passed as dispatch input `runner` (GitHub) or variable `NIGHTLY_RUNNER` (GitLab)
# local_nightly = false          # legacy fallback when `nightly` is omitted (`true` -> "local", `false` -> off-host mirror watch)

[[fleet.web.mirror]]
name = "github"
url = "https://github.com/owner/web"
watch = ["push", "nightly"]     # subset of ["push", "nightly"]; [] disables CI watching; omitted keeps host defaults
nightly_workflow = "nightly.yml" # GitHub workflow file to dispatch (default: "nightly.yml")
nightly_blocking = ["nightly-coverage", "nightly-browser"] # nightly jobs that gate promote (default: every job)

[[fleet.web.mirror]]
name = "gitlab"
url = "git@gitlab.com:group/web.git"
watch = []                      # push-only standby mirror: pushed on merge, ignored by `drover mirror watch`

[limits]
sweep_hours = 0       # disable daily sweeps and cloud nightly dispatches globally

[fleet.web.job.cleanup]
every = "off"         # no sweep for this fleet
```

- **`nightly` targets:**
  - `"local"` runs the daily sweep on the main host (existing behavior).
  - `"runners:<tag>"` (`macos` or `linux`) runs the daily sweep through `runners` with `check_on` overridden to `[<tag>]` for that sweep run.
  - `"mirror:<name>"` skips the local daily sweep; on the daily sweep schedule (when the integration head moved since the last dispatch and `sweep_hours` elapsed), `drover integration <fleet> sweep` dispatches nightly on that single mirror — GitHub `POST repos/{repo}/actions/workflows/{nightly_workflow}/dispatches` (`{"ref": "<integration>", "inputs": {"runner": "<nightly_runner>"}}`, omitting `inputs` when `nightly_runner` is unset) or GitLab `POST projects/{id}/pipeline` (`ref` + `variables` `NIGHTLY=1` and optional `NIGHTLY_RUNNER`) — and records a passive `nightly-dispatched` event `(fleet, mirror, sha, runner)` to prevent duplicate dispatches for the same head. A dispatch that never started a run (GitHub's 404 while the workflow file is not on the mirror's default branch `main` yet, an auth or network error) is never a red sweep: that head's sweep runs locally with its nightly part, a passive `nightly-fallback` `(fleet, mirror, sha, cause)` is logged once per head, and the promotion guard reads that local sweep at the head. `drover doctor` warns when a `mirror:` nightly or release names a workflow file missing from that mirror's default branch.
  - `"off"` disables both local daily sweeps and cloud nightly watches; `drover promote` does not block on nightly.
  - When `nightly` is omitted, `local_nightly` keeps backward compatibility (`true` -> `"local"`, `false` -> legacy off-host watch on every supported CI mirror). When `nightly` is set, it takes precedence over `local_nightly`.
- **Per-mirror `nightly_blocking` (#3191):** the nightly jobs that gate `drover promote`, matched against the job name (or its part after ` / `). Unset, every job gates, as before. A red job not listed never blocks promote (`PROMOTE_BLOCKED` names only red listed jobs), `drover mirror ci` marks it `report-only`, and it files its issue on its first red night (no strike, no rerun); a green night of it closes the issue. Listed jobs keep the strike, then file.
- **Per-mirror `watch`:** `watch` accepts `"push"` (release/push watch) and `"nightly"` (nightly watch), or `[]` to disable CI watching on a standby mirror. When `watch` is omitted on a supported CI host (GitHub, GitLab, Azure), `"push"` is active and `"nightly"` is active on the selected `nightly = "mirror:<name>"` mirror (or all supported CI mirrors under legacy `local_nightly = false`). `drover mirror ci <fleet>` and `drover mirror status <fleet>` show both each mirror's active `watch` roles and the fleet's active `nightly` target.

## Release target and public release asset mirroring (#2969)

Release host selection and public GitHub Release asset publishing are configured in `fleet.toml` without repo PRs:

```toml
[fleet.web]
release = "mirror:github"        # "local" | "mirror" | "mirror:<name>" | "github"
release_runner = "macos-14"      # optional dispatch input `runner` (GitHub) or variable `RELEASE_RUNNER` (GitLab)

[[fleet.web.mirror]]
name = "github"
url = "https://github.com/owner/web"
release_workflow = "release.yml" # GitHub workflow file dispatched for `release = "mirror:<name>"` (default: "release.yml")
publish_releases = false         # set true on a GitHub mirror of a `release = "local"` fleet to mirror local release assets
```

- **`release` targets:** `"github"` (default on `forge = "github"`), `"local"` (default on `forge = "local"`), `"mirror"` (legacy tag-push on all mirrors), or `"mirror:<name>"` (requires `forge = "local"` and a configured mirror `<name>` on a supported CI host; dispatches only `<name>` via GitHub `workflow_dispatch` using `release_workflow` — independent of `nightly_workflow` — or GitLab pipeline API when a release tag is pushed, and polls dispatched tag runs in `drover mirror watch` when `"push"` watch is active on `<name>`).
- **`publish_releases`:** `bool` (default `false`) on `[[fleet.<n>.mirror]]`; validated at config load to allow GitHub mirrors only. On `release = "local"` fleets, after `mirror step` / `drover mirror push` pushes a release tag whose local folder `<forge_path's parent>/releases/<fleet>/<tag>/` has `SHA256SUMS`, drover runs `PUBLIC_LEAK` checks when `public = true` and idempotently creates or updates the GitHub Release with all kept assets (`--prerelease` for `build-staging-*`). See [releases.md](../releases.md) for event details.

## Three-tier CI split (PR, cloud nightly, promotion)

Heavy fleets split verification and delivery into three tiers so the main host stays fast for PR checks and agent lanes:

1. **PR checks (main host, minutes).** `.gatekeeper/gates/` PR gates stay within `core/pr-speed` budgets: formatting, lint, types, architecture/law proofs, diff-scoped unit tests (`[select]` / `[scope]`), and at most one smoke browser test.
2. **Cloud nightly (GitHub Actions / GitLab SaaS / Azure DevOps, off-hours).** Heavy gates marked `when = "nightly"` (full test matrices, `llvm-cov` coverage, soak/sim, perf benchmarks, multi-browser UI audits) run on cloud runners against the integration branch (`staging`) with `nightly = "mirror:<name>"` (or legacy `local_nightly = false`) on `[fleet.<n>]`. Drover dispatches nightly on `mirror:github` (`workflow_dispatch`) and `mirror:gitlab` (`api`) and watches both scheduled and dispatched runs. Failures feed back via one deduplicated standing issue per fleet (with suspect PRs since the last green nightly, auto-closed on green), Desk triage on first red / infra flake, and the `sweep_red_max` ratchet only once a green baseline exists.
3. **Promotion and release (`.drover/pipelines/`).** Packaging, signing, publishing, and deploy pipelines live strictly in `.drover/pipelines/`, never inside code-verification gates. Production promotions (`staging` -> `main`) should gate on the latest cloud nightly being green (for example a `promotion.toml` `nightly-green` step or a `pre-receive` promotion guard with an audited force-override option) rather than fast-forwarding a red `staging` branch blindly.

### End-to-end issue flow (`design` -> `impl` -> `gates` / `rev` -> `staging` -> nightly -> `main`)

See also the auto-generated state diagram in [workflow.md](../workflow.md) and exact row rules in [flow.md](../flow.md).

```text
queued
  ├─(if design needed)─▶ design ──▶ design-review (owner approves) ──▶ queued
  │
  ▼
impl (codes, opens/updates PR, calls `drover turn done`)
  │
  ▼
PR gates (`./.gatekeeper/run check` on main host — PR tier only, path-scoped)
  ├─ fast tier green (while full PR gates still pending) ──┐
  ├─ all PR gates green ───────────────────────────────────┤
  │                                                        ▼
  ├─ PR gates red ──▶ fix (skips rev, gets log tail)    review (`rev` lane)
  │                    ▲                                  ├─ FAIL ──▶ fix ──▶ PR gates ──▶ review
  │                    │                                  └─ PASS ──▶ ready
  │                    │                                                │
  │                    └────────(if full PR gates went red/conflict)────┤
  │                                                                     ▼
  │                                                        (PASS + full PR gates green)
  │                                                                merge ──▶ staging
  │
  ═(decoupled from per-issue loop)═══════════════════════════════════════════════════════════
                                                                        │
                                                           Cloud Nightly on staging
                                                           (`local_nightly = false`)
                                                           GitLab / Azure / GitHub CI
                                                           (`--ci --nightly` heavy gates)
                                                                        │
                                                           Promote staging ──▶ main
                                                           (guarded on green nightly;
                                                            audited owner force override)
```

Key properties of this shape:

- **Fast PR loop:** PR gates run only `when = "pr"` checks (formatting, lint, types, fast unit/property tests, path-scoped Kani `[law]` proofs). Heavy coverage, soak, perf, and full browser matrices never block a PR.
- **Overlapped `gates` and `rev`:** Once the fast tier passes (`fast-green`), `rev` starts immediately in parallel while remaining PR gates finish (after a CI-only `FAIL`, review waits for full PR CI). `ready` merges only when both `rev = PASS` and full PR gates are green.
- **No wasted review turns on red CI:** Every fast-tier gate finishes before failing a check run; if any fast gate is red, remaining PR-tier gates are skipped and the lane loops directly to `fix` with every failed fast gate's log tail. Once the fast tier is green, the first red PR-tier gate skips remaining PR-tier gates and loops directly to `fix` with its log tail.
- **Guarded production promotion:** `staging` absorbs fast merges all day, cloud nightly verifies the full heavy suite overnight, and `staging` -> `main` blocks unless nightly is green (with an audited owner override for emergencies).


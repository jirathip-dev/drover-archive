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
- When the head moved since the last sweep and `[limits] sweep_hours` (24) passed since the last one was asked, it
  asks for one run of the pipeline `daily` at the head: each daily gate on the whole tree (in a repo with
  `.gatekeeper/run`), then each `[run]` command. Every part runs: a red one does not stop the others.
- In a repo with `.gatekeeper/run` the sweep also runs gatekeeper's nightly gates in CI mode (one part, `nightly`:
  `--nightly --ci`) and, when the tree has `.gatekeeper/gates/coverage.toml`, `local/coverage` in CI mode (#2650).
  A coverage drop is a cleanup finding like any daily gate's. The nightly part never is: on a local fleet the
  `nightly` job's check (`drover integration <fleet> nightly`) reads the last ended sweep's nightly part and files
  `soak: <gate>` per red gate, as it does from gatekeeper's scheduled run on a GitHub fleet.
- Once that run ends it is read once and logged `sweep-checked`. Clean: the open cleanup issue closes. Red: one
  `cleanup: <fleet> <date>` issue goes on top of the queue for an `impl` lane, listing each finding line by gate and
  the PRs merged since the last clean sweep. A red sweep while that issue is open files nothing.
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

```toml
[fleet.web]
local_nightly = false # external CI (GitLab SaaS / Azure DevOps) runs nightly & coverage

[limits]
sweep_hours = 0       # disable local daily sweeps globally

[fleet.web.job.cleanup]
every = "off"         # no sweep for this fleet
```

## Three-tier CI split (PR, cloud nightly, promotion)

Heavy fleets split verification and delivery into three tiers so the main host stays fast for PR checks and agent lanes:

1. **PR checks (main host, minutes).** `.gatekeeper/gates/` PR gates stay within `core/pr-speed` budgets: formatting, lint, types, architecture/law proofs, diff-scoped unit tests (`[select]` / `[scope]`), and at most one smoke browser test.
2. **Cloud nightly (GitLab SaaS / Azure DevOps, off-hours).** Heavy gates marked `when = "nightly"` (full test matrices, `llvm-cov` coverage, soak/sim, perf benchmarks, multi-browser UI audits) run on scheduled cloud runners against the integration branch (`staging`) with `local_nightly = false` on `[fleet.<n>]`. Failures feed back via one deduplicated standing issue per fleet (with suspect PRs since the last green nightly, auto-closed on green), Desk triage on first red / infra flake, and the `sweep_red_max` ratchet only once a green baseline exists.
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


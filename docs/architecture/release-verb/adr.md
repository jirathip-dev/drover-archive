# ADR: `drover release <fleet> patch|minor|major` (#2897)

## Summary

Decision: one new core module, cut, implements the release verb with its own non-colliding cut lifecycle events. It reads a per-repo release config (or detects Cargo and npm defaults), writes a deterministic version-bump and lockfile commit onto a release branch, opens a bump PR tracked in a dedicated bump issue state driven by a collected flow table (so neither start nor resume ever enters an implementation or fix state or spawns an implementation lane), and returns immediately; once that PR merges into the integration branch, drover delegates main promotion to the shared guarded promote path from #2787 (non-force git push through the pre-receive guard and nightly or promotion checks, never raw update-ref), creates the version tag, and triggers the existing release pipeline and mirror push while keeping #2787's routine promote nudge intact. Permissions live in fleet config (owner by default, orchestrator allowed for patch and minor on internal tooling, major and force-promote overrides always owner-only).
Slices: 1 config schema, Cargo and npm bumpers, lockfile and changelog updaters, and pure version math; 2 fleet permissions, cut state machine, dedicated bump state and flow table, release start and status, dry-run, and red-bump halt; 3 shared guarded promote seam with #2787, automatic promote, tag, mirror trigger, resume and abort, and promote-nudge counter reset; 4 Swift plist, xcconfig, and pattern targets plus end-to-end test fixture and docs.
Open questions: 1. Allow orchestrators to run patch and minor releases on internal-tooling fleets via a fleet config key, while keeping major releases, force-promote overrides, and all product-repo releases owner-only via run cards? (My default: yes.) 2. Fast-forward main via non-force git push after the bump PR merges on GitHub-hosted fleets too, rather than opening a second promote PR, failing cleanly if branch protection rejects it? (My default: yes.)

## What this revision changed (after `aabefc1` revise)

1. **Renamed all release-verb events to `cut-*`** (`cut-started`, `cut-resumed`, `cut-promoted`, `cut-tagged`, `cut-done`, `cut-failed`, `cut-aborted`), eliminating collisions with existing `release-failed` (`pipelines/release.rs`) and `release-tagged` (`forge/mirror.rs`).
2. **Replaced raw `git update-ref` with `#2787`'s shared guarded `promote::to_main`**, which enforces nightly / `promotion.toml` gates and always advances `refs/heads/main` via non-force `git push` so bare-repo `pre-receive` (`forge-promote-guard`) executes and owner `--force --reason` passes `-o force-promote=<reason>`.
3. **Preserved `#2787`'s `chore::promote` nudge command** (`drover promote <fleet>`), only resetting the `"promote"` counter on the shared `promoted` event.
4. **Replaced `impl`/`fix(n)` states on bump issues with a dedicated `"bump"` issue state + `crates/core/flow/issue/bump.toml`** and hard `spawn`/`extend` guards, so neither `start` nor `resume` can ever fall into frozen `waiting.rs` or `build.toml` paths that spawn an `impl` lane.

## The question

The owner decided that version bumping lives in drover as `drover release <fleet> patch|minor|major` plus an optional per-repo `.drover/release.toml`. Five architecture questions were left open:

1. Permissions: who may run `drover release`, and where that rule lives.
2. How the verb drives the bump PR and waits for merge before promoting.
3. The `.drover/release.toml` schema, ecosystem defaults, internal dependency discovery, lockfiles, and changelog.
4. Fit with `#2363` (release channels), `#2787` (guarded `drover promote`), and the existing `build-<sha7>` tags.
5. Failure and resume when the bump PR goes red, promotion is refused, a tag exists, or a process crashes mid-step.

## Where it stands

- `crates/core/src/release.rs` is already taken by `self-update` (finding and staging published `build-<sha7>` binaries) and holds a `.drover/arch.toml` ban exception.
- `crates/core/src/pipelines/release.rs` owns `release` (`build-<sha7>` on `main` merge) and `release-tag` (`vX.Y.Z` on version tag push), and already emits `release-published`, `release-partial`, `release-failed` (queried by `pipelines::release::failure`), and `release-pruned`. `crates/core/src/forge/mirror.rs` already emits `release-tagged` for `build-<sha7>` mirror tags and pushes `main`, version tags, and `build-<sha7>` through leak checks.
- Local bare forge repos (`~/forge/*.git`) install a `pre-receive` hook (`forge-promote-guard`) enforcing green nightly / `promotion.toml` runs on pushes to `refs/heads/main` (with `-o force-promote=<reason>` for owner overrides). `#2787` adds `drover promote <fleet> [--force --reason <text>]`, emits `promoted`, and updates `chore::promote` to suggest `drover promote <fleet>` on local-forge fleets.
- `crates/core/src/policy.rs` enforces `#2572`: no enforcing module reads `policy.md` or `.drover/orchestrator.md`. Hard permissions live in typed config (`fleet.toml`) and are enforced by both `hook.rs` and the CLI verb (`owner_gate` / `DROVER_LANE`).
- `drover card run` executes approved owner run cards with a 600s default command timeout. `drover release` is not in `CARD_FORBIDDEN`.
- `crates/core/src/waiting.rs` and `crates/core/src/events/passive.rs` are frozen in `.drover/arch.toml`. `crates/core/flow/` is a collected directory (`[[collect]]`) evaluated by `drive::pass::table` whenever `waiting.rs` takes no action.
- `Cargo.lock` already includes `toml = 1.2.1` (`toml::Spanned` for exact byte-span edits) and `serde_json`.

## Options

### Driving the bump PR without spawning an `impl` lane

**A. Spawn an `impl` lane to edit manifests and open a PR.** Rejected: costs tokens and minutes for a deterministic edit, can miss internal workspace dependencies or reformat manifests, and mixes AI edits with release state on failure.

**B. Reuse `s.state = "impl"` / `"fix(n)"` with no live lane.** Rejected: frozen `waiting.rs` spawns `impl --supersede` from `"fix"` on `verdict`/`lost` and from `"impl"` when a PR head refresh lags (`idle without pushing` + `gone`), and `crates/core/flow/issue/build.toml` (`round-start`) spawns `impl` whenever `lane == none` and `turn == none` (since `waiting::turn` requires a prior build `spawn`).

**C. Dedicated `"bump"` issue state + `crates/core/flow/issue/bump.toml`, non-blocking start (optional `--wait`), and automatic post-merge advance.** `cut-started` and `cut-resumed` move the tracking issue to `"bump"` (never `"queued"`, `"impl"`, or `"fix(n)"`). Frozen `waiting.rs` hits its catch-all `"nothing to do (bump)"` arm while refreshing the PR cache, and `bump.toml` drives CI → `rev` → `drover merge` with zero `spawn-build` or `update` rows.

### Promoting `staging → main`

**A. Fast-forward `main` in the bare repo with `git update-ref refs/heads/main`.** Rejected: bypasses `pre-receive` (`forge-promote-guard`) and duplicates/bypasses `#2787`'s nightly and `promotion.toml` checks.

**B. Delegate `staging → main` to a single shared guarded `promote::to_main` seam (`#2787`) that always uses non-force `git push`.** One promotion path across `drover promote` and `drover release`, full nightly/`promotion.toml` and `pre-receive` enforcement, one `promoted` event, and explicit owner-only `--force --reason` override.

### Permissions

**A. Put `release_by` in `.drover/release.toml`.** Rejected: repo-controlled files must not grant themselves permission to promote a product repo to `main`.

**B. Hard-code owner-only for every fleet.** Rejected: blocks orchestrators from routine non-breaking releases of internal tooling.

**C. `[fleet.<name>] release_by = "owner" | "orchestrator"` in `fleet.toml` (default `"owner"`), with `major` and `--force` always owner-only.** Owner-controlled via config cards, zero reading of `policy.md`, product repos stay run-card gated by default.

## Decision: C + B + C

1. **Dedicated module `cut` with `cut-*` events.** The release-cutting engine lives in `crates/core/src/cut.rs` and `crates/core/src/cut/`. `crates/core/src/release.rs` stays untouched for `self-update`. All lifecycle events use the non-colliding `cut-*` prefix (`cut-started`, `cut-resumed`, `cut-promoted`, `cut-tagged`, `cut-done`, `cut-failed`, `cut-aborted`), leaving `pipelines/release.rs` (`release-failed`, `release-published`, `release-partial`, `release-pruned`) and `forge/mirror.rs` (`release-tagged`) untouched. The CLI verb is `drover release <fleet> <patch|minor|major|status|resume|abort>`.

2. **Permissions in `fleet.toml`, enforced twice.** `[fleet.<name>] release_by` defaults to `owner`. Both `hook::check` and `cut::guard` enforce:
   - Worker lanes (`impl`, `rev`, `architect`, `design`, etc.) are always refused `OWNER_ONLY`.
   - Orchestrators (`DROVER_LANE` with role `orchestrator`, not `callers::asked`) may run `patch`, `minor`, `resume` (without `--force`), and `abort` only when `release_by = "orchestrator"`. They may always run read-only `status` and `--dry-run`.
   - `major` and `resume --force --reason <text>` are always `OWNER_ONLY`, even when `release_by = "orchestrator"`.
   - Refusal messages give the exact `drover card post … --cmd "drover release <fleet> <kind>"` command to ask the owner.

3. **Deterministic bump PR tracked in dedicated `"bump"` state (no `impl` lane).** `drover release <fleet> <bump>` acquires `release-<fleet>.lock`, runs preflight (`OWNER_ONLY`, `RELEASE_IN_PROGRESS`, `TAG_EXISTS`, `MAIN_DIVERGED`, `STAGING_RED`, `NIGHTLY_RED` for fleet-level nightly checks, spec validation), checks out `origin/<integration>` in a scratch worktree, applies all targets + changelog + lockfile update, commits `chore(release): vX.Y.Z`, pushes `release/vX.Y.Z`, files tracking issue `#N` (not added to the `queued` list), opens PR `release/vX.Y.Z → <integration>` with a compliant body (`Closes #N`, `## For humans`, tested head sha), emits non-passive `cut-started` (setting `s.state = "bump"`, `s.branch = Some(branch)`, `s.pr = Some(pr)`, `s.lane = None`) and passive `turn-end { state: "done", sha }`, calls `pipelines::trigger::done`, and kicks `drive`.
   - `drive::blocked::laneless` returns `true` for `s.state == "bump"` so frozen `waiting::scan_where` keeps refreshing `gh::pr` while `waiting::waiting_on` hits its catch-all `"nothing to do (bump)"` arm (`who: "none"`, `next_cmd: None`).
   - Collected flow file `crates/core/flow/issue/bump.toml` (`states = ["bump"]`, `reads = ["pr", "verdict", "fast"]`, `in_flight = true`, 12 disjoint & exhaustive rows) drives `"bump"` via `drive::pass::table`: waits while CI runs, spawns `rev` (`spawn-check` when `verdict = none`, `respawn-check` when `verdict = FAIL` on a same-head resume) once CI or fast-tier is green, and runs `ci-fail` when CI is red.
   - Once `rev` spawns, the issue moves through normal `review(n)` → `ready` → `drover merge`.

4. **Non-blocking by default, `--wait` for scripts and tests.** Start returns once the PR is open so `drover card run` finishes in seconds. `--wait [--timeout N]` (default `[limits] release_wait_secs = 1800`) polls the folded `cut::state` until `Done`, `Failed`, or `Aborted`.

5. **Guarded, idempotent promote and tag via `#2787`'s `promote::to_main`.** `gate::merged` calls `cut::advance` right after the bump PR merges; `drive::pass` calls `cut::advance` on every pass for fleets with an active release so crashes self-heal and closed/conflicting bump PRs fail cleanly:
   - **Promote:** delegate to shared `promote::to_main(ctx, cfg, r, out, fleet, PromoteOpts { sha: merge_sha, force_reason })` (owned by `#2787`; created by whichever of `#2787` or `#2897` lands first). It checks fast-forward (`MAIN_DIVERGED`), checks `.drover/pipelines/promotion.toml` green run at `merge_sha` (`PROMOTION_REQUIRED`), else `local_nightly = false` cloud nightly (`NIGHTLY_RED`), else `when = "nightly"` `sweep-checked` (`NIGHTLY_RED`), else latest `check` not red (`STAGING_RED`); then advances `refs/heads/main` strictly via **non-force `git push`** from a worktree/clone (pushing to the bare repo path on local forge so `pre-receive` / `forge-promote-guard` always runs, or to `origin` on GitHub forge, refusing `PROMOTE_GUARD` or `MAIN_PROTECTED` on rejection — **never `git update-ref`**). Emits `override` (if forced) + `#2787`'s `promoted` event; `cut::promote` then emits passive `cut-promoted`.
   - **Tag:** create annotated tag `vX.Y.Z` at `merge_sha` (`Release vX.Y.Z`) and push without `--force` (on local forge via `git push <bare_path> refs/tags/vX.Y.Z`, on GitHub via `git push origin refs/tags/vX.Y.Z`). If `vX.Y.Z` already points to `merge_sha`, treat as already done; if it points elsewhere, refuse `TAG_EXISTS`. Emit passive `cut-tagged`.
   - **Publish hooks:** invoke `pipelines::trigger::after_merge` (queues `release.toml` on `main` and `release-tag.toml` on `vX.Y.Z`) and `forge::mirror::start` once (pushes `main`, `vX.Y.Z`, and `build-<sha7>` together through leak checks). Emit passive `cut-done` and post one desk line.

6. **Declarative `.drover/release.toml` with zero shell execution and zero new Cargo deps.**
   - Target kinds: `cargo`, `package-json`, `plist`, `xcconfig`, `pattern`.
   - **Cargo internal dependency discovery:** parse root `Cargo.toml` with `toml::Spanned` (already in `Cargo.lock`) to collect `[workspace] members` (applying `exclude` and directory globs) and each member's `[package].name` and path. Update `[workspace.package].version`, root `[package].version` (when literal), `[workspace.dependencies.<dep>]` for any workspace member whose entry already carries a `version` field (preserving `^`/`=`/`~` prefix; never inventing `version` on a pure `path` dep), and each member's `[package].version` (when not `version.workspace = true`) plus direct internal entries in `[dependencies]`, `[dev-dependencies]`, `[build-dependencies]`, and `[target.*.dependencies]` that already carry `version`.
   - **`package-json`:** surgical value-span replacement of `"version"` (preserving formatting and indentation) in root and any `"workspaces"` members, plus internal semver dep ranges (skipping `workspace:*`, `file:`, `link:`).
   - **`plist` / `xcconfig` / `pattern`:** targeted text replacements; `pattern` uses a literal `{version}` template with an exact match-count guard (`count = 1` default) so no `regex` crate is added.
   - **Changelog:** optional `[changelog]` moves entries under `## [Unreleased]` (or `## Unreleased`) into `## [X.Y.Z] - YYYY-MM-DD`, keeps an empty Unreleased heading, updates Keep-a-Changelog compare links when present, and falls back to commit subjects since `v<prev>` if Unreleased is empty (unless `require_notes = true`).
   - **Lockfile:** closed enum `auto | cargo | npm | pnpm | yarn | none`. `auto` updates lockfiles adjacent to bumped targets (`cargo update --workspace --offline`; `npm install --package-lock-only --ignore-scripts`; `pnpm install --lockfile-only --ignore-scripts`; `yarn install --mode=update-lockfile`). Runs through `core::runner` inside the scratch worktree.
   - **Defaults when `.drover/release.toml` is absent:** detects root `Cargo.toml` and/or root `package.json`, auto-enables `[changelog]` if root `CHANGELOG.md` has an Unreleased heading, and uses `lockfile = "auto"`. Refuses `NO_RELEASE_CONFIG` if neither manifest exists.

7. **Hard no-`impl` guarantees on red bump PR, conflict, or accidental `extend`.**
   - When `gate::verdict` records `FAIL` (from confirmed-red CI after `gh::final_red` flake retries, `rev` FAIL, or `premerge-failed`) on an active bump issue, `cut::on_bump_fail` immediately emits `cut-failed { step: "bump-pr", code, reason }` and `needs-human` on `#N` inside the same call, before any drive pass sees `"fix(n)"`.
   - When `drive` (`drive.rs` or `drive/table.rs`) encounters a `CONFLICTING`/`BEHIND` bump PR in `"ready"` (or `cut::advance` sees `CONFLICTING`/`CLOSED` in `"bump"`), it calls `cut::on_bump_fail(..., "CONFLICT" | "PR_CLOSED", ...)` instead of spawning `impl --update`.
   - Defense-in-depth: `spawn::spawn` refuses `RELEASE_NO_IMPL` for any non-check role on an active bump issue (`cut::state::is_bump_issue`), and `gate::extend` refuses `RELEASE_USE_RESUME` so `[one more round]` cannot move a bump issue into `impl`/`fix(n)`.

8. **Explicit failure, non-`impl` resume, and abort.** No tag exists after any failure in `BumpPr` or `Promote`. `drover release <fleet> resume [--force --reason <text>]` inspects the folded `Failed { step }` state:
   - `BumpPr`: refuses `PR_CLOSED` if closed; jumps to `Promote` via `cut::advance` if already merged. If `CONFLICTING` and `release/vX.Y.Z` has only drover's bump commit(s), builds a clean non-force merge commit (`git commit-tree` with parents `[old_bump, new_staging]` and tree = fresh bump over `new_staging`) and pushes (if manual commits exist on the branch, refuses `MANUAL_CONFLICT` so manual fixes are never overwritten). Validates manifest versions at head match `vNext`. Emits non-passive `cut-resumed { step: "bump-pr", sha, by }` (added to `events::went_on` so the open `needs-human` card closes, and folded in `events::fold` straight to `s.state = "bump"` with `s.lane = None`, `s.check = None` — **never `"impl"` or `"fix(n)"`**) + passive `turn-end { state: "done", sha }`, calls `pipelines::trigger::done`, and kicks `drive`. `bump.toml` then waits for CI and runs `spawn-check` (new head) or `respawn-check` (same head) to invoke `rev`.
   - `Promote` / `Tag`: skips the already-merged bump PR and runs `cut::advance` from the failed step (passing owner-only `force_reason` to `promote::to_main` if `--force --reason` was supplied).
   - `abort`: allowed only before the bump PR merges; closes the PR and tracking issue, deletes `release/vX.Y.Z`, emits passive `cut-aborted`.

9. **Coexistence with `build-<sha7>` and `#2363` (release channels).** Version discovery matches strict `^<prefix>(\d+)\.(\d+)\.(\d+)$` only, ignoring `build-<sha7>` and prerelease tags. `build-<sha7>` and `vX.Y.Z` sit on the exact same `merge_sha` on `main`, so `self-update` and mirror CI are untouched. `Version` includes `pre: Option<String>` and `cut-started` carries `channel: "stable"` so `#2363` can add prerelease/staging channels without breaking events or `.drover/release.toml`.

10. **Preserve `#2787`'s `chore::promote` nudge.** `chore::promote` keeps `#2787`'s `drover promote <fleet>` nudge command (routine promotion without a version bump stays distinct from cutting a semver release). `chore::since` additionally resets the `"promote"` merge counter on `e.kind == "promoted"`, so both `drover promote` and `drover release` reset the counter automatically.

## Consequences

- **One way to cut a release, one way to promote `main`.** Version bump, lockfile, changelog, review, guarded promote, tag, and mirror push share `#2787`'s promotion engine and `forge-promote-guard` without duplicating checks or bypassing `pre-receive`.
- **Zero frozen files edited.** `waiting.rs`, `events/passive.rs`, `promise.rs`, and `docs/config.md` stay untouched; `crates/core/flow/issue/bump.toml` uses the existing collected flow-table mechanism (`just gen` updates `docs/flow.md`).
- **Structural impossibility of `impl` spawns on bump PRs.** Enforced at three layers: `events::fold` (`"bump"` state), `bump.toml` (no build/update rows), and `spawn::spawn` (`RELEASE_NO_IMPL`).
- **Per-fleet serial releases.** One active release per fleet at a time; a second `drover release` while one is in flight is refused until the first finishes or aborts.
- **Per-SHA `promotion.toml` pause.** Fleets with `.drover/pipelines/promotion.toml` require a green `promotion` run at the exact `merge_sha`, so after the bump PR merges, `Promote` pauses cleanly (`PROMOTION_REQUIRED`, zero tag) until that run passes and `resume` runs (or owner overrides with `resume --force --reason`).
- **Offline lockfile assumption.** `cargo update --workspace --offline` succeeds whenever only workspace member versions change; external crate updates are out of scope for a release bump.

## Slices

| Slice | Scope | Independently testable? |
|---|---|---|
| 1 | `cut::version`, `cut::spec`, `cut::bump` (`cargo`, `package-json`), `cut::changelog`, `cut::lock` | Yes: pure unit tests on temp Cargo workspaces, npm workspaces, changelogs, and `Cargo.lock` |
| 2 | `fleet.toml` `release_by`, `hook` + `cut::guard`, `cut::state`, `events.rs` `"bump"` state + `cut-started`/`cut-resumed` fold + `went_on`, `crates/core/flow/issue/bump.toml` (+ `just gen`), `drive::blocked::laneless`, `spawn` `RELEASE_NO_IMPL` + `gate::extend` `RELEASE_USE_RESUME`, `drover release <fleet> patch\|minor\|major\|status [--dry-run]`, bump PR creation, red-bump halt (`cut::on_bump_fail`) | Yes: local-forge test verifying permissions, dry-run, PR creation, `"bump"` → `rev` without `impl`, red-bump halt + `resume` without `impl`, and zero tag on failure |
| 3 | Shared `promote::to_main` seam (or wiring to `#2787` if already landed), `cut::promote`, `cut::advance` wired into `gate::merged` and `drive::pass`, `--wait`, `resume [--force --reason]`, `abort`, `chore::since` reset on `promoted` | Yes: local-forge tests with real `pre-receive` guard hook verifying non-force `git push` promote, `PROMOTE_GUARD` / `PROMOTION_REQUIRED` / `NIGHTLY_RED` / `MAIN_DIVERGED` / `TAG_EXISTS` recovery, owner `--force --reason`, conflict-merge `resume`, `abort`, and `chore::promote` counter reset |
| 4 | `plist`, `xcconfig`, `pattern` targets, end-to-end test fixture (`v0.2.4` → `v0.2.5` across all targets + lockfile + guarded promote + tag on `main`), docs (`docs/releases.md`, `docs/config/fleet.md`) | Yes: full acceptance-criteria fixture + `just gen` / `arch-check` |

## Not decided here

- Pre-release / nightly channels (`--channel`, `vX.Y.Z-rc.N`): `#2363`, which extends `Version.pre` and `channel` added here.
- Auto-starting a `.drover/pipelines/promotion.toml` run automatically on bump-PR merge: `promotion.toml` keeps its own trigger / owner card semantics from `#2787`.
- GitHub-forge promote PR fallback when `main` rejects direct fast-forward pushes: follow-up only if a fleet enables PR-only protection on `main`.
- Auto-generating GitHub Releases notes body from the changelog section: mirror CI / `release-tag.toml` already owns publishing from the tag.

## `.drover/arch.toml`

No hot file is converted and no frozen file is touched (`crates/core/flow/issue/bump.toml` lands inside the existing `[[collect]]` folder `crates/core/flow`, and `just gen` regenerates `docs/flow.md`). Slice 1 adds the purity/event bans and Slice 3 adds the `update-ref` ban:

```toml
[[ban]]
pattern = "Runner"
paths = ["crates/core/src/cut/version.rs", "crates/core/src/cut/spec.rs", "crates/core/src/cut/bump.rs", "crates/core/src/cut/changelog.rs", "crates/core/src/cut/state.rs"]
reason = "#2897: version math, release spec, file bumpers, changelog and release state fold are pure"

[[ban]]
pattern = "crate::events"
paths = ["crates/core/src/cut/version.rs", "crates/core/src/cut/spec.rs", "crates/core/src/cut/bump.rs", "crates/core/src/cut/changelog.rs", "crates/core/src/cut/lock.rs"]
reason = "#2897: only cut.rs and cut::promote emit cut lifecycle events"

[[ban]]
pattern = "cut-started"
paths = ["crates/*/src/**"]
except = ["crates/core/src/cut.rs", "crates/core/src/cut/state.rs", "crates/core/src/events.rs"]
reason = "#2897: only cut emits or folds cut lifecycle events; callers ask cut::state"

[[ban]]
pattern = "policy::"
paths = ["crates/core/src/cut.rs", "crates/core/src/cut/**"]
reason = "#2572, #2897: release permissions come from fleet.toml release_by, never policy text"

[[ban]]
pattern = "update-ref"
paths = ["crates/core/src/cut.rs", "crates/core/src/cut/**", "crates/core/src/promote.rs"]
reason = "#2787, #2897: main promotion and version tags always go through git push so pre-receive guards run"
```

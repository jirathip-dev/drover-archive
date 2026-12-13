# Usage: how callers, repos, and tests use `drover release`

## CLI

```sh
# Preview next version and files that would change (read-only; no branch, PR, or tag)
drover release drover patch --dry-run

# Start a release (returns once the bump PR is open)
drover release drover patch
drover release drover minor
drover release drover major

# Start and wait until promoted + tagged (or failed)
drover release drover patch --wait --timeout 1800

# Inspect the active or last release for a fleet
drover release drover status
drover release drover status --json

# Resume a failed release from its failed step (bump-pr | promote | tag)
drover release drover resume
drover release drover resume --wait

# Owner-only override when promote is blocked by nightly/promotion guard (passes -o force-promote)
drover release drover resume --force --reason "urgent security patch, nightly flake tracked in #999"

# Cancel a release before its bump PR merges (closes PR + issue, deletes release/vX.Y.Z)
drover release drover abort
```

### Dry-run output

```text
release drover: v0.2.4 -> v0.2.5 (patch, dry-run)
config: .drover/release.toml (lockfile: cargo)
files:
  Cargo.toml               0.2.4 -> 0.2.5 (workspace.package + 3 internal deps)
  web/package.json         0.2.4 -> 0.2.5
  CHANGELOG.md             [Unreleased] -> [0.2.5] - 2026-12-13 (4 entries)
  Cargo.lock               cargo update --workspace --offline
next: branch release/v0.2.5 -> staging, then guarded promote to main and tag v0.2.5
```

### Start output (non-blocking default)

```text
release drover: v0.2.4 -> v0.2.5 (patch)
  branch: release/v0.2.5 (a1b2c3d)
  issue:  #412 (state: bump)
  pr:     #413 (release/v0.2.5 -> staging)
waiting for CI, review, and merge; guarded promote and tag v0.2.5 run automatically on merge.
check: drover release drover status
```

### Refusal & failure output

Permission refused when an orchestrator tries a product-repo release, a `major` release, or `--force`:

```text
OWNER_ONLY: drover release app patch requires owner approval (fleet app has release_by = "owner")
ask the owner with a run card:
  drover card post app "Cut v0.2.5 release" --cmd "drover release app patch"
```

Red bump PR (desk line and `status`):

```text
release drover v0.2.5 failed at step bump-pr (CI_RED): cargo-test failed at a1b2c3d
  no tag created
  fix branch release/v0.2.5 (PR #413), then run: drover release drover resume
  or cancel with: drover release drover abort
```

Promotion blocked by `#2787` / `forge-promote-guard` after bump PR merged:

```text
release app v0.2.5 failed at step promote (PROMOTION_REQUIRED): no green promotion pipeline at 4c5d6e7
  no tag created; bump PR #413 is already merged on staging
  run the promotion pipeline at 4c5d6e7, then rerun: drover release app resume
  (owner override: drover release app resume --force --reason "<why>")
```

Tag collision:

```text
TAG_EXISTS: tag v0.2.5 already exists at 1122334
  no branch, PR, or tag was created
```

## `.drover/release.toml`

### Default behavior when `.drover/release.toml` is absent

- Root `Cargo.toml` present → `{ kind = "cargo", path = "Cargo.toml" }`
- Root `package.json` present → `{ kind = "package-json", path = "package.json" }`
- Root `CHANGELOG.md` containing `## [Unreleased]` or `## Unreleased` → default `[changelog]`
- `lockfile = "auto"` (refreshes lockfiles next to bumped targets offline / with `--ignore-scripts`)
- If neither `Cargo.toml` nor `package.json` exists at root → refuses with `NO_RELEASE_CONFIG`.

### Explicit `.drover/release.toml` (polyglot repo example)

```toml
tag_prefix = "v"
lockfile = "auto"

[[target]]
kind = "cargo"
path = "Cargo.toml"

[[target]]
kind = "package-json"
path = "web/package.json"

[[target]]
kind = "plist"
path = "ios/App/Info.plist"
key = "CFBundleShortVersionString"

[[target]]
kind = "xcconfig"
path = "ios/Config/Release.xcconfig"
key = "MARKETING_VERSION"

[[target]]
kind = "pattern"
path = "python/pkg/__init__.py"
match = "__version__ = \"{version}\""
count = 1

[changelog]
path = "CHANGELOG.md"
unreleased = "## [Unreleased]"
section = "## [{version}] - {date}"
require_notes = false
```

### `fleet.toml` permission key

```toml
[fleet.drover]
repo = "org/drover"
integration = "staging"
release_by = "orchestrator" # patch & minor allowed for orchestrator; major & --force stay owner-only

[fleet.app]
repo = "org/app"
integration = "staging"
# release_by defaults to "owner" (run card required for patch, minor, and major)
```

## Collected flow table (`crates/core/flow/issue/bump.toml`)

Exhaustive across all 144 `(pr, verdict, fast)` tuples with zero `spawn-build` or `update` rows:

```toml
flow = "issue"
states = ["bump"]
reads = ["pr", "verdict", "fast"]
ignores = ["lane", "host", "ask", "turn"]
in_flight = true

[[row]]
id = "merged-outside"
when = { pr = ["merged"], verdict = "*", fast = "*" }
do = "record-merge"
owner = "drive"
timeout = "act_minutes"
to = ["merged"]
say = "bump PR merged outside drover: record it"

[[row]]
id = "pr-closed"
when = { pr = ["closed"], verdict = "*", fast = "*" }
do = "raise-card"
owner = "drive"
timeout = "act_minutes"
escalate = "owner"
to = ["needs-human"]
say = "bump PR closed outside drover: abort or restart release"

[[row]]
id = "reviewed-here"
when = { pr = ["none", "open", "pending", "red", "green", "conflicting"], verdict = ["written", "PASS", "refused", "verify"], fast = "*" }
do = "reconcile"
owner = "drive"
timeout = "act_minutes"
escalate = "orchestrator"
say = "a verdict at bump: reconcile"

[[row]]
id = "no-pr"
when = { pr = ["none"], verdict = ["none", "FAIL"], fast = "*" }
do = "raise-card"
owner = "drive"
timeout = "act_minutes"
escalate = "owner"
to = ["needs-human"]
say = "bump PR missing: check release status"

[[row]]
id = "conflicting"
when = { pr = ["conflicting"], verdict = ["none", "FAIL"], fast = "*" }
do = "raise-card"
owner = "drive"
timeout = "act_minutes"
escalate = "owner"
to = ["needs-human"]
say = "bump PR conflicts with integration: run drover release resume"

[[row]]
id = "ci-red"
when = { pr = ["red"], verdict = ["none", "FAIL"], fast = "*" }
do = "ci-fail"
owner = "drive"
timeout = "act_minutes"
to = ["needs-human"]
say = "bump PR CI red: retry flakes, then halt release without an impl lane"

[[row]]
id = "ci-not-started"
when = { pr = ["open"], verdict = ["none", "FAIL"], fast = "*" }
do = "wait"
then = ["spawn-check"]
owner = "ci"
timeout = "ci_start_minutes"
to = ["review"]
say = "bump PR has no checks yet: review once ci_start_minutes pass"

[[row]]
id = "waiting-ci"
when = { pr = ["pending"], verdict = ["none", "FAIL"], fast = ["none", "pending"] }
do = "wait"
owner = "ci"
timeout = "ci_stuck_minutes"
to = ["review", "needs-human"]
say = "bump PR waiting CI: review once green, halt once red"

[[row]]
id = "fast-green"
when = { pr = ["pending"], verdict = ["none"], fast = ["green"] }
do = "spawn-check"
owner = "drive"
timeout = "act_minutes"
to = ["review"]
say = "bump PR fast tier green: review starts while full tier runs"

[[row]]
id = "fast-green-recheck"
when = { pr = ["pending"], verdict = ["FAIL"], fast = ["green"] }
do = "respawn-check"
owner = "drive"
timeout = "act_minutes"
to = ["review"]
say = "resumed bump PR fast tier green at same head: review again"

[[row]]
id = "pushed"
when = { pr = ["green"], verdict = ["none"], fast = "*" }
do = "spawn-check"
owner = "drive"
timeout = "act_minutes"
to = ["review"]
say = "bump PR CI green: review starts"

[[row]]
id = "recheck"
when = { pr = ["green"], verdict = ["FAIL"], fast = "*" }
do = "respawn-check"
owner = "drive"
timeout = "act_minutes"
to = ["review"]
say = "resumed bump PR CI green at same head: review again"
```

## Bump PR body

Opened against the fleet's integration branch so `core/pr-body` and `rev` pass without an `impl` lane:

```markdown
Closes #412

## For humans

Release bump `v0.2.4` -> `v0.2.5` (`patch`), generated by `drover release drover patch`.

Updated:
- `Cargo.toml` (workspace version + internal dependencies)
- `Cargo.lock`
- `CHANGELOG.md`

Tested head: `a1b2c3d4e5f6...` (manifest parse + lockfile refresh verified).
```

## Core call sites (sketched first)

```rust
// crates/core/src/cli.rs
Command::Release { fleet, action } => cut::run(&ctx, &cfg, &r, &mut out, &fleet, action),

// crates/core/src/drive/blocked.rs
pub(crate) fn laneless(log: &Log, s: &IssueState) -> bool {
    let fix = s.state.starts_with("fix") && !log.blockers(&s.fleet, s.issue).is_empty();
    fix || s.state == "bump" || crate::design::impl_held(log.all, s).is_some()
}

// crates/core/src/spawn.rs — hard invariant: never spawn a build lane on a bump issue
if !f.flow().is_check(role) && cut::state::is_bump_issue(&events, fleet, issue) {
    return gate::refused("RELEASE_NO_IMPL", "release bump PRs never spawn an impl lane; fix and run `drover release <fleet> resume`");
}

// crates/core/src/gate.rs — right after emitting "merged"
cut::advance(&ctx, &cfg, r, out, fleet, None)?;

// crates/core/src/gate.rs — right after emitting "verdict"
if verdict == "FAIL" {
    cut::on_bump_fail(&ctx, &cfg, out, fleet, issue, &code, &summary)?;
}

// crates/core/src/cut/promote.rs — delegates to #2787's guarded promote seam
let res = promote::to_main(ctx, cfg, r, out, fleet, PromoteOpts { sha: &merge_sha, force_reason })?;

// crates/core/src/drive.rs — idempotent catch-up on each pass
cut::advance(&ctx, &cfg, r, out, fleet, None)?;

// crates/core/src/chore.rs — keep #2787's nudge command; only reset counter on `promoted`
let reset = |e: &Event| {
    e.fleet == fleet
        && (e.str("chore") == Some(chore)
            || chore == "promote" && e.kind == "promoted"
            || chore == "lessons" && e.kind == "job-filed" && e.str("job") == Some("lesson"))
};
```

## Acceptance test fixture outline

```text
1. Temp bare repo (with pre-receive hook recording main pushes and rejecting when nightly is red)
   + local forge with initial main & staging at v0.2.4:
   - Cargo workspace (root Cargo.toml with [workspace.package] + [workspace.dependencies] internal dep,
     member crates/a/Cargo.toml with version.workspace = true and crates/b/Cargo.toml with explicit version)
   - Cargo.lock
   - web/package.json at 0.2.4
   - CHANGELOG.md with "## [Unreleased]\n\n- Add widget\n"
   - .drover/release.toml listing Cargo.toml, web/package.json, and CHANGELOG.md
2. Run `drover release <fleet> patch` (with stubbed passing CI, green sweep-checked, `drover verdict PASS` + `drover merge`):
   - Assert PR opened from release/v0.2.5 -> staging; tracking issue enters state `bump` (never `impl`/`fix`); no impl lane spawned.
   - Assert merge commit lands on staging with 0.2.5 in Cargo.toml, crates/b/Cargo.toml,
     [workspace.dependencies], Cargo.lock, web/package.json, and dated "## [0.2.5] - YYYY-MM-DD" in CHANGELOG.md.
   - Assert main advanced via `git push` (pre-receive hook ran!), `promoted` and `cut-done` emitted (zero `release-failed` / `release-tagged` events), annotated tag v0.2.5 points to main, and release / release-tag pipelines queued.
3. Failure & non-impl resume tests:
   - Red CI on bump PR: assert state is `Failed { step: BumpPr }`, zero `impl` spawn, zero `v0.2.5` tag; push fix + run `drover release <fleet> resume` -> assert issue returns to `bump` (never `impl`/`fix`), rev runs, merge + promote + tag succeed.
   - Guarded promote refusal (pre-receive rejects or red nightly): assert state is `Failed { step: Promote }`, zero `v0.2.5` tag, output names `drover release <fleet> resume`; fix nightly (or owner `resume --force --reason "..."`) -> `v0.2.5` lands cleanly.
```

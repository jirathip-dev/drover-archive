# Shapes: types, config schema, events, and refusal codes

## Domain types (`crates/core/src/cut/`)

```rust
/// Strict semver tag value; `pre` is reserved for #2363 release channels.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

/// Requested stable version increment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Bump {
    Patch,
    Minor,
    Major,
}

/// CLI subcommands under `drover release <fleet>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Start { bump: Bump, dry_run: bool, wait: bool, timeout_secs: Option<u64> },
    Status { json: bool },
    Resume { wait: bool, timeout_secs: Option<u64>, force_reason: Option<String> },
    Abort,
}

/// Who may cut a release for a fleet; lives in `fleet.toml` only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReleaseBy {
    #[default]
    Owner,
    Orchestrator,
}
```

## Shared promotion seam (`crates/core/src/promote.rs`, shared with `#2787`)

```rust
/// Input to the single guarded `staging -> main` promotion seam used by `#2787` and `#2897`.
pub struct PromoteOpts<'a> {
    pub sha: &'a str,
    pub force_reason: Option<&'a str>, // owner-only; passes -o force-promote=<reason>
}

/// Result of advancing `refs/heads/main` via non-force `git push`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Promoted {
    pub prev_main: String,
    pub new_main: String,
    pub forced: bool,
}
```

## `.drover/release.toml` schema (`crates/core/src/cut/spec.rs`)

```rust
/// Parsed `.drover/release.toml` or detected ecosystem default.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseSpec {
    #[serde(default = "default_prefix")]
    pub tag_prefix: String,
    #[serde(default)]
    pub lockfile: Lockfile,
    #[serde(default)]
    pub target: Vec<Target>,
    #[serde(default)]
    pub changelog: Option<Changelog>,
}

/// One version-bearing manifest or file to update.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Target {
    Cargo {
        #[serde(default = "default_cargo")]
        path: String,
    },
    PackageJson {
        #[serde(default = "default_package_json")]
        path: String,
    },
    Plist {
        path: String,
        #[serde(default = "default_plist_key")]
        key: String, // "CFBundleShortVersionString"
    },
    Xcconfig {
        path: String,
        #[serde(default = "default_xcconfig_key")]
        key: String, // "MARKETING_VERSION"
    },
    Pattern {
        path: String,
        #[serde(rename = "match")]
        template: String, // literal string containing "{version}"
        #[serde(default = "default_one")]
        count: usize,
    },
}

/// Closed set of lockfile refreshers (no arbitrary shell commands).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Lockfile {
    #[default]
    Auto,
    Cargo,
    Npm,
    Pnpm,
    Yarn,
    None,
}

/// Optional changelog rollover settings.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Changelog {
    #[serde(default = "default_changelog")]
    pub path: String, // "CHANGELOG.md"
    #[serde(default = "default_unreleased")]
    pub unreleased: String, // "## [Unreleased]"
    #[serde(default = "default_section")]
    pub section: String, // "## [{version}] - {date}"
    #[serde(default)]
    pub require_notes: bool,
}
```

### Ecosystem auto-detection (when `.drover/release.toml` is absent)

| Root file present | Synthesized entry |
|---|---|
| `Cargo.toml` | `Target::Cargo { path: "Cargo.toml" }` |
| `package.json` | `Target::PackageJson { path: "package.json" }` |
| `CHANGELOG.md` (with `## [Unreleased]` or `## Unreleased`) | `Changelog` with matched heading |
| *(neither `Cargo.toml` nor `package.json`)* | Refuse `NO_RELEASE_CONFIG` |

### Lockfile command mapping (`crates/core/src/cut/lock.rs`)

| Lockfile mode / detected file | Command (run via `core::runner` in worktree) |
|---|---|
| `Cargo` / `Cargo.lock` | `cargo update --workspace --offline` |
| `Npm` / `package-lock.json` | `npm install --package-lock-only --ignore-scripts` |
| `Pnpm` / `pnpm-lock.yaml` | `pnpm install --lockfile-only --ignore-scripts` |
| `Yarn` / `yarn.lock` | `yarn install --mode=update-lockfile` |
| `None` / no lockfile present | *(no-op)* |

## Release state (folded from `state.db` events, no new table)

```rust
/// Active or last release for one fleet, folded by `cut::state::fold`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Release {
    pub fleet: String,
    pub channel: String,      // "stable" (reserved for #2363)
    pub bump: Bump,
    pub prev: Version,
    pub next: Version,
    pub tag: String,          // e.g. "v0.2.5"
    pub branch: String,       // e.g. "release/v0.2.5"
    pub issue: u64,
    pub pr: u64,
    pub head_sha: String,
    pub merge_sha: Option<String>,
    pub phase: Phase,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "kebab-case")]
pub enum Phase {
    BumpPr,
    Promote,
    Tag,
    Done { sha: String },
    Failed { step: FailStep, code: String, reason: String },
    Aborted { reason: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailStep {
    BumpPr,
    Promote,
    Tag,
}
```

## Events

All `cut-*` events are emitted to `state.db` on `(fleet, Some(issue))` with no new SQLite table and zero overlap with existing `pipelines/release.rs` (`release-published`, `release-partial`, `release-failed`, `release-pruned`) or `forge/mirror.rs` (`release-tagged`).

| Kind | Passive? | Payload fields | Effect in `events::fold` (issue) | Effect in `cut::state::fold` (release) |
|---|---|---|---|---|
| `cut-started` | No | `channel`, `bump`, `prev`, `next`, `tag`, `branch`, `pr`, `sha`, `by` | `s.state = "bump"`, `s.branch = Some(branch)`, `s.pr = Some(pr)`, `s.lane = None` | Creates `Release { phase: BumpPr, .. }` |
| `cut-resumed` | No | `step`, `sha`, `by` | When `step == "bump-pr"`: `s.state = "bump"`, `s.lane = None`, `s.check = None` (listed in `went_on`, closes open `needs-human` card; never sets `impl` or `fix`) | Moves `Failed { step }` back to `step` and updates `head_sha` |
| `promoted` *(shared `#2787`)* | Yes | `prev_main`, `sha`, `into`, `forced` | *(none; resets `chore::promote` merge counter)* | *(none; emitted by `promote::to_main`)* |
| `cut-promoted` | Yes | `tag`, `merge_sha`, `prev_main`, `forced` | *(none)* | Sets `merge_sha`, moves `phase` to `Tag` |
| `cut-tagged` | Yes | `tag`, `sha` | *(none)* | Records version tag pushed at `sha` |
| `cut-done` | Yes | `tag`, `sha`, `channel` | *(none)* | Moves `phase` to `Done { sha }` |
| `cut-failed` | Yes (`.push()`) | `step`, `code`, `reason` | *(paired with `needs-human` when `step == "bump-pr"`)* | Moves `phase` to `Failed { step, code, reason }` |
| `cut-aborted` | Yes | `reason`, `by` | *(paired with `closed` on issue)* | Moves `phase` to `Aborted { reason }` |

## Refusal & failure codes

| Code | When | Tag created? | Next action |
|---|---|---|---|
| `OWNER_ONLY` | Worker lane, orchestrator on `release_by = "owner"`, `major`, or `resume --force` | No | Post owner run card |
| `RELEASE_IN_PROGRESS` | Fleet already has an active or unresumed release | No | `status`, `resume`, or `abort` |
| `NO_RELEASE_CONFIG` | No `.drover/release.toml` and no root `Cargo.toml` or `package.json` | No | Add `.drover/release.toml` |
| `SPEC_INVALID` | Bad TOML, unknown field, missing target path, or `pattern` match count mismatch | No | Fix `.drover/release.toml` and rerun |
| `LOCKFILE_FAILED` | Lockfile refresher exited non-zero | No | Fix workspace/lockfile and rerun |
| `STAGING_RED` | Integration branch currently held by `sweep::held` or check run red | No | Fix staging sweep/check and rerun |
| `NIGHTLY_RED` | Latest local `sweep-checked` or cloud nightly on integration is red/missing | No | Fix nightly (or owner `resume --force --reason`) |
| `PROMOTION_REQUIRED` | Repo has `.drover/pipelines/promotion.toml` with no green run at `merge_sha` | No | Run promotion pipeline, then `resume` (or owner `resume --force --reason`) |
| `PROMOTE_GUARD` | Bare repo `pre-receive` (`forge-promote-guard`) rejected `git push` to `main` | No | Resolve guard reason, then `resume` (or owner `resume --force --reason`) |
| `MAIN_DIVERGED` | `main` is not an ancestor of integration / `merge_sha` | No | Reconcile `main`, then rerun or `resume` |
| `MAIN_PROTECTED` | GitHub branch protection rejected non-force fast-forward push to `main` | No | Adjust protection / promote `main`, then `resume` |
| `TAG_EXISTS` | Target tag `vX.Y.Z` already exists at a different SHA | No | Investigate tag or bump past it |
| `CI_RED` / `REV_FAIL` / `PREMERGE_FAILED` | Bump PR failed CI, review, or premerge | No | Fix `release/vX.Y.Z`, then `resume` or `abort` |
| `CONFLICT` / `MANUAL_CONFLICT` | Bump PR conflicts with integration (`MANUAL_CONFLICT` if branch has manual commits) | No | Run `resume` (auto-merges pure bump) or merge staging manually, then `resume` |
| `PR_CLOSED` | Bump PR was closed without merging | No | `drover release <fleet> abort` |
| `ALREADY_MERGED` | `abort` called after bump PR merged | No | Fix forward with `resume` |
| `RELEASE_NO_IMPL` | Attempt to spawn a non-check lane on an active release bump issue | No | Fix manually and run `drover release <fleet> resume` |
| `RELEASE_USE_RESUME` | `drover extend` invoked on an active release bump issue | No | Use `drover release <fleet> resume` or `abort` |

## Config additions

- `fleet.toml`: `[fleet.<name>] release_by = "owner" | "orchestrator"` (default `"owner"`).
- `[limits]`: `release_wait_secs = 1800` (default timeout for `--wait`, documented in `config/limit_docs.rs` and regenerated into `docs/config/limits.md`).

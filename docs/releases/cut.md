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
  (refused `ALREADY_MERGED` once merged). A cut with no bump commit (PR #0) aborts until its tag exists (then refused
  `TAG_EXISTS`), so a fresh cut can start from the current integration head.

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
- #3262: with `lockfile = "auto"` or `"cargo"`, every other tracked `Cargo.lock` whose workspace path-depends,
  directly or through another path crate, on a bumped crate is refreshed too, with `cargo update -p <crate> …
  --offline` for just those crates, so nothing else in it moves. `--dry-run` and the bump commit's body list each
  lockfile (`lockfile <path>`); a refresh that fails halts the cut `LOCKFILE_FAILED` naming its lockfile.
- Root `package.json` -> `kind = "package-json"`, `path = "package.json"`, `lockfile = "auto"` (refreshes
  `pnpm-lock.yaml` / `package-lock.json` / `yarn.lock` next to bumped targets when present).
- Both present -> both targets in order; root `CHANGELOG.md` is added automatically only when it contains a
  `## [Unreleased]` or `## Unreleased` heading.
- Neither present -> refused `NO_RELEASE_CONFIG`.

# release-verb: drover release for version bump, promote and tag (#2897)

## Summary

Decision: one new core module, cut, implements the release verb with its own non-colliding cut lifecycle events. It reads a per-repo release config (or detects Cargo and npm defaults), writes a deterministic version-bump and lockfile commit onto a release branch, opens a bump PR tracked in a dedicated bump issue state driven by a collected flow table (so neither start nor resume ever enters an implementation or fix state or spawns an implementation lane), and returns immediately; once that PR merges into the integration branch, drover delegates main promotion to the shared guarded promote path from #2787 (non-force git push through the pre-receive guard and nightly or promotion checks, never raw update-ref), creates the version tag, and triggers the existing release pipeline and mirror push while keeping #2787's routine promote nudge intact. Permissions live in fleet config (owner by default, orchestrator allowed for patch and minor on internal tooling, major and force-promote overrides always owner-only).
Slices: 1 config schema, Cargo and npm bumpers, lockfile and changelog updaters, and pure version math; 2 fleet permissions, cut state machine, dedicated bump state and flow table, release start and status, dry-run, and red-bump halt; 3 shared guarded promote seam with #2787, automatic promote, tag, mirror trigger, resume and abort, and promote-nudge counter reset; 4 Swift plist, xcconfig, and pattern targets plus end-to-end test fixture and docs.
Open questions: 1. Allow orchestrators to run patch and minor releases on internal-tooling fleets via a fleet config key, while keeping major releases, force-promote overrides, and all product-repo releases owner-only via run cards? (My default: yes.) 2. Fast-forward main via non-force git push after the bump PR merges on GitHub-hosted fleets too, rather than opening a second promote PR, failing cleanly if branch protection rejects it? (My default: yes.)

## Read in this order

| File | What |
|---|---|
| `usage.md` | CLI verbs, `.drover/release.toml` examples, `bump.toml` flow sketch, failure/resume output, test fixture |
| `adr.md` | revision note, question, options, ten decisions, consequences, slices, `.drover/arch.toml` lines |
| `shapes.md` | `Version`, `Bump`, `ReleaseSpec`, `PromoteOpts`, `Release` state, `cut-*` events, refusal codes, config keys |
| `boundaries.md` | module layout, call rules, release and bump-issue statecharts, bump-to-mirror sequence |

## The design on one screen

```text
  owner / orchestrator (if allowed)                 bump state + flow table (no impl lane)    automatic on bump PR merge
  ─────────────────────────────────                 ──────────────────────────────────────    ──────────────────────────
  drover release <fleet> patch|minor|major          bump.toml: CI → rev lane → drover merge   cut::advance (gate + drive)
    ├─ check release_by + clean preflight           (confirmed red / FAIL / conflict →          ├─ promote::to_main (#2787)
    ├─ compute vPrev → vNext from vX.Y.Z tags        cut-failed + needs-human, no tag;          │   nightly/promotion guard +
    ├─ bump manifests + changelog + lockfile         resume returns to bump, never impl/fix)    │   non-force git push main
    ├─ push release/vNext, file #N, open PR                                                     ├─ tag vNext at merge_sha
    ├─ emit cut-started (state = bump)                                                          ├─ trigger release + release-tag
    └─ return (or --wait until done/failed)                                                     └─ mirror::start → desk line
```

| Today | After |
|---|---|
| Hand-written bump PR per repo (Cargo workspace + internal deps, `package.json`, plists, `CHANGELOG.md`, `Cargo.lock`) | `drover release <fleet> patch\|minor\|major` builds the bump commit deterministically from `.drover/release.toml` or ecosystem defaults |
| Owner tracks bump PR merge, then promotes `main` and runs manual `git tag` | Merge of the bump PR runs `#2787`'s guarded `promote::to_main` (respecting `forge-promote-guard` and nightly/promotion gates), tags `vX.Y.Z`, and kicks the existing release and mirror pipelines |
| `chore::promote` nudges routine `staging → main` promotion (`drover promote <fleet>` in `#2787`) | `#2787`'s `drover promote <fleet>` nudge stays intact; `promoted` from either verb resets the merge counter |
| A failed or partial release leaves ad-hoc branches or stray tags to clean up | No tag is created until `main` moves; failure stops in a named step and `drover release <fleet> resume\|abort` picks up cleanly without spawning an `impl` lane |

## What I decided that the issue left open

- **Non-blocking by default, `--wait` optional.** A bump PR passes CI and review, which routinely exceeds `drover card run`'s 600s timeout. Returning once the PR is opened lets owner run cards succeed in seconds; `drive` and `gate::merged` finish promote and tag automatically.
- **Dedicated `bump` issue state — zero `impl` lanes on start, conflict, or `resume`.** `cut-started` and `cut-resumed` move the tracking issue to `s.state = "bump"` (never `"impl"` or `"fix(n)"`), driven by a collected flow file `crates/core/flow/issue/bump.toml` without touching frozen `waiting.rs`. `spawn::spawn` also refuses `RELEASE_NO_IMPL` for any non-check role on an active bump issue.
- **One guarded `staging → main` promotion path shared with `#2787`.** `cut::promote` delegates to `promote::to_main`, which checks nightly / `promotion.toml` gates and advances `main` via non-force `git push` so bare-repo `pre-receive` (`forge-promote-guard`) always runs. Raw `git update-ref` on `refs/heads/main` is banned.
- **Distinct `cut-*` events.** All release-verb lifecycle events use the `cut-*` prefix so `pipelines/release.rs` (`release-failed`, `release-published`) and `forge/mirror.rs` (`release-tagged`) never collide or misparse events.
- **Zero force-pushes and zero shell commands in `.drover/release.toml`.** Conflicting bump PRs are updated via non-force merge commits; lockfile refresh is a closed enum (`auto|cargo|npm|pnpm|yarn|none`) executed with `--offline` or `--ignore-scripts`.
- **Zero new Cargo dependencies.** `Cargo.toml` edits use `toml::Spanned` (already in `Cargo.lock`) for byte-span format-preserving updates; custom `pattern` targets use literal `{version}` templates instead of pulling in `regex`.

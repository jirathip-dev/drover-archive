# Boundaries and statecharts

## File layout

```text
crates/core/
  flow/issue/
    bump.toml           # collected flow table for state "bump": CI wait, spawn-check/respawn-check, ci-fail (zero build/update rows)
  src/
    promote.rs          # shared with #2787: guarded staging->main fast-forward via non-force git push + promoted event
    cut.rs              # CLI entry (start, status, resume, abort), permissions guard, scratch worktree + PR creation
    cut/
      version.rs        # pure: strict vX.Y.Z tag parsing, ordering, patch/minor/major bump
      spec.rs           # pure: .drover/release.toml parser, validation, Cargo/npm auto-detection
      bump.rs           # pure: byte-span Cargo.toml (workspace + internal deps), package.json, plist, xcconfig, pattern
      changelog.rs      # pure: Unreleased rollover, dated section, compare-link rewrite
      state.rs          # pure: fold cut-* events into Release / Phase; active bump-issue predicate
      lock.rs           # runner: closed-enum lockfile refreshers (cargo/npm/pnpm/yarn)
      promote.rs        # calls promote::to_main, pushes annotated tag vX.Y.Z, kicks pipelines + mirror, emits cut-* + desk line
```

Small wiring edits in existing `shared` files only (zero edits to frozen `waiting.rs`, `events/passive.rs`, `promise.rs`, `docs/config.md`, or `release.rs`):
- `crates/core/src/cli.rs` + `crates/cli/src/main.rs`: parse and dispatch `drover release <fleet> ...`.
- `crates/core/src/config.rs` + `config/limit_docs.rs`: `release_by` on `Fleet`, `release_wait_secs` on `Limits`.
- `crates/core/src/hook/rules.rs`: guard `drover release` (including `--force`) for worker lanes and orchestrators.
- `crates/core/src/events.rs`: add `"bump"` to `STATES`, `"cut-resumed"` to `went_on`, and fold `cut-started`/`cut-resumed` into `s.state = "bump"`.
- `crates/core/src/drive/blocked.rs`: return `true` from `laneless` when `s.state == "bump"` so `waiting::scan_where` refreshes `gh::pr` while `waiting_on` stays a no-op.
- `crates/core/src/spawn.rs`: refuse `RELEASE_NO_IMPL` for any non-check role on an active bump issue (`cut::state::is_bump_issue`).
- `crates/core/src/gate.rs`: call `cut::advance` in `merged`, `cut::on_bump_fail` on `FAIL` verdict, and refuse `RELEASE_USE_RESUME` in `extend` on active bump issues.
- `crates/core/src/drive.rs` + `crates/core/src/drive/table.rs`: call `cut::advance` on each pass for fleets with an active release, and route `ready` conflicts on bump issues to `cut::on_bump_fail(..., "CONFLICT", ...)` instead of `impl --update`.
- `crates/core/src/chore.rs`: keep `#2787`'s `chore::promote` nudge command untouched; reset `"promote"` merge counter in `chore::since` when `e.kind == "promoted"`.

## Module boundaries (who may call whom)

| Module | May call | Must never call |
|---|---|---|
| `cut::version`, `cut::spec`, `cut::bump`, `cut::changelog`, `cut::state` | `std`, `serde`, `toml`, `serde_json` | `Runner`, `events`, `forge`, `policy`, network, git |
| `cut::lock` | `Runner` (inside scratch worktree only), `cut::spec` | `events`, `forge`, `policy`, arbitrary user shell strings |
| `promote` *(shared `#2787`)* | `Runner` (non-force `git push` only), `forge`, `pipelines::runs`, `sweep`, `ci::nightly`, `events` (`promoted`, `override`), `owner_gate` | `git update-ref`, `git push --force`, `cut::*`, `policy` |
| `cut::promote` | `promote::to_main`, `Runner` (non-force `git push` tag only), `forge`, `events` (`cut-*`), `pipelines::trigger::after_merge`, `forge::mirror::start`, `desk`, `cut::state` | `git update-ref`, `git push --force`, `git tag -f`, `cut::bump`, `cut::lock`, `policy` |
| `cut` (facade) | `cut::*`, `forge`, `events`, `config`, `owner_gate`, `sweep::held`, `pipelines::trigger::done`, `drive::kick` | `policy`, `release` (`self-update`), `spawn` (never spawns an `impl` lane) |
| `gate`, `drive`, `spawn` | `cut::advance`, `cut::on_bump_fail`, `cut::state::is_bump_issue` | `cut::bump`, `cut::lock`, `cut::promote` directly |
| `hook` | `config` (`Fleet.release_by`), `cut::guard` | `policy`, `cut::spec` (never reads repo-side `.drover/release.toml` for permissions) |

## Release lifecycle statechart (`cut::state`)

```mermaid
stateDiagram-v2
    [*] --> Idle

    Idle --> BumpPr : "release patch|minor|major (preflight ok, PR opened, cut-started)"
    Idle --> Idle : "preflight refused (no PR, no tag)"

    BumpPr --> Promote : "bump PR merged on integration"
    BumpPr --> Failed_BumpPr : "confirmed CI red / rev FAIL / premerge fail / conflict / PR closed"
    BumpPr --> Aborted : "release abort"

    Failed_BumpPr --> BumpPr : "release resume (cut-resumed -> issue state bump, no impl)"
    Failed_BumpPr --> Aborted : "release abort"

    Promote --> Tag : "promote::to_main succeeded (nightly/guard ok, non-force git push main)"
    Promote --> Failed_Promote : "PROMOTION_REQUIRED / NIGHTLY_RED / PROMOTE_GUARD / MAIN_DIVERGED / MAIN_PROTECTED"
    Failed_Promote --> Promote : "release resume (or owner resume --force --reason)"

    Tag --> Done : "vX.Y.Z pushed, pipelines + mirror kicked, cut-done + desk line"
    Tag --> Failed_Tag : "TAG_EXISTS (different sha) / push error"
    Failed_Tag --> Tag : "release resume"

    Done --> [*]
    Aborted --> [*]
```

## Bump issue statechart (`IssueState`, zero `impl` / `fix` states)

```mermaid
stateDiagram-v2
    [*] --> bump : "cut-started (PR opened, never queued/impl)"

    bump --> review : "bump.toml: CI/fast green -> spawn-check or respawn-check (rev)"
    bump --> needs_human : "bump.toml ci-fail (after flake retries) or cut::advance conflict/closed -> cut-failed"
    bump --> closed : "release abort -> cut-aborted"

    review --> ready : "verdict PASS"
    review --> needs_human : "verdict FAIL -> cut::on_bump_fail (same call, never sits in fix)"

    ready --> merged : "drover merge (CI green + PASS) -> cut::advance"
    ready --> needs_human : "premerge/CI FAIL or conflict -> cut::on_bump_fail (no impl --update)"

    needs_human --> bump : "release resume -> cut-resumed (closes card, clears check lane)"
    needs_human --> closed : "release abort -> cut-aborted"

    merged --> [*]
    closed --> [*]
```

## End-to-end flow (bump to mirror publish)

```mermaid
sequenceDiagram
    participant Caller as "Owner / Orchestrator"
    participant Cut as "core::cut"
    participant Flow as "bump.toml + rev + gate"
    participant Promote as "core::promote (#2787)"
    participant Forge as "Forge (pre-receive / GitHub)"
    participant Pipe as "pipelines + mirror"

    Caller->>Cut: drover release <fleet> patch
    Cut->>Cut: guard(release_by) + preflight + compute vPrev->vNext
    Cut->>Cut: bump targets + changelog + lockfile in scratch worktree
    Cut->>Forge: push release/vNext, file #N, open PR -> staging
    Cut->>Cut: emit cut-started (state = bump) + turn-end (done)
    Cut-->>Caller: exit 0 (or poll if --wait)

    Flow->>Forge: run CI checks (retry flakes)
    Flow->>Flow: bump.toml spawns rev (no impl lane) -> verdict PASS
    Flow->>Forge: drover merge (squash into staging, close #N)
    Flow->>Cut: cut::advance(fleet)

    Cut->>Promote: promote::to_main(fleet, merge_sha, force_reason)
    Promote->>Promote: verify ff + promotion.toml / nightly gate
    Promote->>Forge: non-force git push merge_sha:refs/heads/main (runs pre-receive)
    Promote->>Promote: emit promoted (resets chore::promote counter)
    Cut->>Forge: non-force git push annotated tag vNext
    Cut->>Pipe: trigger release.toml (main) + release-tag.toml (vNext)
    Cut->>Pipe: forge::mirror::start (main, vNext, build-sha7)
    Cut->>Caller: emit cut-done + post desk line
```

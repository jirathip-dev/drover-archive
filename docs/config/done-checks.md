# Done checks (#1362)

`turn done` is a hard gate on its instant rules: before any review it reads, in the lane's worktree, that `HEAD` is the
pushed PR head, the PR commits no lane file, the PR adds no build output or oversize file (#2155), and `.drover/tiers.toml`
at `HEAD` loads with no hard rule under `daily` (`DONE_CHECK`), and that the PR body names the head (`PR_BODY`).
#2975: in a gatekeeper-wrapped worktree, after those instant rules, `turn done` runs all diff-scoped cheap static gates
matching `origin/<integration>...HEAD` (skipping `daily` gates from `.drover/tiers.toml` at merge base on normal PRs,
keeping them on cleanup PRs, and passing `--pr-body` when a gate reads it) under a short per-gate timeout with no heavy
slot wait. Heavy, compiler, and test gates (such as `rust/clippy`, `rust/complexity`, `rust/dead-code`, `rust/bans`,
`ts/tsc`, and test suites) never run in `turn done` (#2457). All selected cheap static gates run and any failure refuses
`DONE_CHECK` with every failed gate's id, findings, and fix hint (no `turn-end`, no check run). A passed `done` asks for
the head's check (`gates`) and returns at once. The check runs its fast tier first: each `done_checks` entry
(`[fleet.<n>] done_checks = ["…"]`), else, with the gatekeeper's `local_check`, `fast` from `.drover/tiers.toml` at the
merge base (#2649) or gatekeeper's done selection (`core/arch` and each lint gate CI would run in its own pack's leg,
with no `timed` step and no test runner in its run lines, whose `paths` match a changed file). The fast tier runs with
CI's merge base and PR body, so a line added to a frozen file is red there (#2157). The review starts once the fast tier
is green while the PR tier still runs; every fast-tier gate runs to completion before a red fast tier skips the PR-tier
gates and ends the check red, and the lane gets one red-CI fix round naming every failed fast gate before any review
(#2974). Rollout: a fleet that set `done_checks` only to stand in for the gatekeeper gates drops the line, so
`.drover/tiers.toml` (or the gates) picks the fast tier.

## Build output and oversize files (#2155)

Every `turn done` runs this built-in check whether or not the fleet sets `done_checks`. It inspects only files **added**
in `origin/<integration>...HEAD` (pre-existing tracked files edited by a PR are never tripped) and refuses `DONE_CHECK`
when an added path matches:

- folders (at any depth): `DerivedData/`, `Intermediates.noindex/`, `Build/Products/`, `out/`, `target/`, `.build/`,
  `node_modules/`, `dist/`, `build/`, `__pycache__/`, `.next/`
- files: `*.o`, `*.d`, `*.a`, `*.dylib`, `*.so`, `*.swiftmodule`, `*.swiftdoc`, `*.swiftsourceinfo`, `*.xcresult`,
  `*.pyc`, `.DS_Store`
- any single added file over the size cap (default `5` MB)

The refusal lists up to 20 offending paths (then a count of the rest), the matched pattern or size, and the fix
(`git rm -r --cached <path>`, add to `.gitignore`, commit, push, `drover turn done` again). For real repo exceptions
(such as drover's `web/dist/` or generated `build/*.rs`), commit `.drover/artifacts.toml`:

```toml
allow = ["web/dist/**", "build/*.rs"]
max_file_mb = 5 # optional; overrides the 5 MB cap (0 disables the size cap)
```

The gate clock (#1797) times each merge-time gate check and `drover hold`'s command. Time a check
spends waiting for a heavy slot (`drover heavy`'s line) is not counted. While it runs, the host it runs on is sampled
every `hold_sample_secs`: its limit is `gate_check_minutes` × the mean load per core (never under 1×), up to
`gate_check_max_minutes` (0, the default: 3 × `gate_check_minutes`). A check past its limit is killed (exit 124), and the
refusal says which applied: `timed out after N min running (limit M min at load L/C; S min waiting for a slot not
counted)`.

#2456: a local fleet's check (`gates`) runs the same parts. Each `done_checks` entry is a part of the fast tier, then
`local_check` is the PR tier; with the gatekeeper's `local_check` each gate is its own part, its tier from
`.drover/tiers.toml` at the merge base (#2649) or gatekeeper's selection unless `done_checks` is set. Gates listed under
`daily` (and `local/coverage`) drop out of a normal PR's check and run in the daily sweep; a cleanup issue's PR keeps
them so it proves the findings are gone. #2490: a gate gatekeeper skips on a lane as CI only (the test shards) is a part
too, run in CI mode (`check --gate <id> --ci`, #3210: since gatekeeper 1.12 the env-only form is skipped as a lane run, and a part whose log still says gatekeeper skipped it `CI only` fails, since it ran nothing); the other gates run as a lane's, so they keep
gatekeeper's result cache. A part that passed on a tree is not run again on that tree: see "Result rows" in
`docs/releases/local-parts.md`.
#2528, #2974: every fast-tier part finishes before failing the check; if any fast part failed, the remaining PR-tier
parts are `skipped` (their log says `red: <gates>`) and give up their slot place, and the check ends red naming every
failed fast gate. Once the fast tier is green, the first red PR-tier part ends the check and skips the remaining PR-tier
parts (`red: <gate>`); an infra error skips nothing and is tried again.

## Required PR sections (#2996)

`.drover/pr-sections.toml` at `HEAD` lists the PR body sections a change to some paths requires. Each `[[section]]`
has a `heading` (the text after `## `), `paths` (globs) and `why`. When `origin/<integration>...HEAD` changes a file
matching a section's `paths` and the PR body has no `## <heading>` line, `turn done` refuses `PR_BODY` naming the file,
the heading and the `why`; a file that fails to load is refused too. `drover pr open` and `drover pr edit` refuse
`PR_BODY` before writing a body `turn done` would refuse for its head sha, `## For humans`, a "Generated with" line or
the issue's `## AC check`, and an impl lane's `.brief.md` carries a `## AC check` scaffold quoting each AC line the
check reads.

```toml
[[section]]
heading = "Parity"
paths = ["web/**", "assets/**", "**/screens.rs", "**/serve.rs"]
why = "name each docs/parity.md row the PR changes or drops, or `none`"
```

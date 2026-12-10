# Done checks (#1362)

`turn done` is a hard gate on its instant rules: before any review it reads, in the lane's worktree, that `HEAD` is the
pushed PR head, the PR commits no lane file, and `.drover/tiers.toml` at `HEAD` loads with no hard rule under `daily`
(`DONE_CHECK`), and that the PR body names the head (`PR_BODY`).
#2457: it runs no check and waits for no heavy slot: a passed `done` asks for the head's check (`gates`) and returns at
once. The check runs its fast tier first: each `done_checks` entry (`[fleet.<n>] done_checks = ["…"]`), else, with the
gatekeeper's `local_check`, `fast` from `.drover/tiers.toml` at the merge base (#2649) or gatekeeper's done selection
(`core/arch` and each lint gate CI would run in its own pack's leg, with no `timed` step and no test runner in its run
lines, whose `paths` match a changed file). The fast tier runs with CI's merge base and PR body, so a line added to a
frozen file is red there (#2157). The review starts once the fast tier is green while the PR tier still runs; a red fast
part ends the check red, and the lane gets the red-CI fix round before any review. Rollout: a fleet that set `done_checks`
only to stand in for the gatekeeper gates drops the line, so `.drover/tiers.toml` (or the gates) picks the fast tier.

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
too, run in CI mode (`GITHUB_ACTIONS=true RUNNER_ENVIRONMENT=self-hosted`); the other gates run as a lane's, so they keep
gatekeeper's result cache. A part that passed on a tree is not run again on that tree: see "Result rows" in
`docs/releases.md`.
#2528: the first red part ends the check: its parts not yet started are `skipped` (their log says `red: <gate>`) and
give up their slot place, the check is red naming that gate; an infra error skips nothing and is tried again.

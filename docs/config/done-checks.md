# Done checks (#1362)

`turn done` is a hard gate: before any review it checks, in the lane's worktree on its host, that `HEAD` is the pushed PR
head, that the PR body names it (`PR_BODY`), and runs each `done_checks` command (`[fleet.<n>] done_checks = ["…"]`),
each on the gate clock (#1797, below). Unset = `drover arch-check` where the repo has `.drover/arch.toml`, then, in a repo with `.gatekeeper/run`
(#2156), CI's own lint gates scoped to the diff: drover reads `./.gatekeeper/run list --json` and runs
`./.gatekeeper/run check --gate <gate>` for each gate that would run there, in its own pack's leg (`rust/*` in `rust`,
`local/*` in `local`: a gate moved to a leg of its own, such as tests, UI, perf or coverage, is CI's), with no `timed`
step and no test runner (`cargo test`, `cargo nextest`, `vitest`, `npm test`, `pnpm test`) in its run lines, and whose
`paths` match a changed file (`git diff origin/<integration>...HEAD`); a gate with no `paths` runs when the diff touches
its `setup` toolchain (`rust`: `.rs`, `Cargo.toml`, `Cargo.lock` and the rust config files; `node`: `.ts`, `.js`,
`package.json`, lock and tsconfig files), or always with no setup. `core/arch` is left to `drover arch-check`. Adding a
gate to `.gatekeeper/` adds it to done; no drover change. A gate runs in a heavy slot of the kind its run line matches,
else `cargo` for a `rust` gate, as CI's flags run it (workspace-wide: gatekeeper's cache keeps a rerun cheap). A repo
with no `.gatekeeper/run` runs `cargo fmt --check` where it has a `Cargo.toml`. CI is the one full gate run a merge
needs; a red CI after `done` is a fix round. A fleet that sets
`done_checks = ["./.gatekeeper/run check"]` opts back into the full set at done: the wrapper fetches gatekeeper, so no
host installs it; drover writes the PR body to a file under the worktree's build folder and hands the fleet's
`private_names` on stdin as `DROVER_PRIVATE_NAMES`, so a remote host needs no fleet config. A check only checks; one
that fails, cannot start or times out refuses the `done` (`DONE_CHECK`, with its output tail).

The gate clock (#1797) times each done check, each merge-time gate check and `drover hold`'s command. Time a check
spends waiting for a heavy slot (`drover heavy`'s line) is not counted. While it runs, the host it runs on is sampled
every `hold_sample_secs`: its limit is `gate_check_minutes` × the mean load per core (never under 1×), up to
`gate_check_max_minutes` (0, the default: 3 × `gate_check_minutes`). A check past its limit is killed (exit 124), and the
refusal says which applied: `timed out after N min running (limit M min at load L/C; S min waiting for a slot not
counted)`.

#2456: a local fleet's check (`gates`) runs the same parts. Each `done_checks` entry is a part of the fast tier, then
`local_check` is the full tier; with the gatekeeper's `local_check` each gate is its own part, its tier the selection
above (fast, with `core/arch`) unless `done_checks` is set. #2490: a gate gatekeeper skips on a lane as CI only (the test
shards, coverage) is a part too, run in CI mode (`GITHUB_ACTIONS=true RUNNER_ENVIRONMENT=self-hosted`); the other gates
run as a lane's, so they keep gatekeeper's result cache. A part that passed on a tree is not run again on that tree:
see "Result rows" in `docs/releases.md`.
#2528: the first red part ends the check: its parts not yet started are `skipped` (their log says `red: <gate>`) and
give up their slot place, the check is red naming that gate; an infra error skips nothing and is tried again.

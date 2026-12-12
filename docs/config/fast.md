# Fast merges (#2486)

```toml
[fleet.app]
fast_max_lines = 50        # unset: 50; added plus removed lines, lockfiles and generated files aside
fast_max_unverified = 2    # unset: 2; fast merges whose full tier has not passed yet
```

- **Mark.** `drover queue <fleet> add <n> --fast` or `queue set <n> fast on|off`. `queue ls` and the board's row show
  `fast`.
- **Eligible** while the PR's diff is at most `fast_max_lines`, touches no serial group's path and no `frozen` file of
  `.drover/arch.toml`, and the issue is not queued `--repro`, `--perf`, `--design` or `--architect`. It also needs a
  local forge (the fast tier is drover's own check), no `SWEEP_RED` hold and fewer than `fast_max_unverified` fast
  merges still waiting on their full tier. A PR that does not fit takes the normal path; `drover waiting` says why
  (`not fast: …`).
- **Merge.** A fit PR merges on rev's PASS and its fast tier green, while the full tier still runs (`waits on: fast
  tier`). It merges only while integration is in its head (`BEHIND` otherwise, as fast-first landing), so the head's
  tree is the merged tree.
- **After the merge.** Each drive pass reads the full tier of that tree (`waits on: full tier`, `full tier at
  <sha7>`). Green logs `fast-verified`. A part that ran red pushes a `git revert` commit of the merge to integration
  (never a history rewrite), reopens the issue with the red part's log path, takes the mark off, queues it on top and
  logs `fast-reverted` (one thread line). A run that ended with no part red (infra) runs again and never reverts.

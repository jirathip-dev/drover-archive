- This issue is queued `--perf`: `drover verdict` refuses a PASS (`NO_BASELINE`) unless the PR's first commit
  message names its `baseline`, and verdict.md carries a `Perf:` block: the command, before (base) and after (head)
  numbers by that same command, the improvement stated, and the benchmark checklist: repeat runs (at least 3, the
  spread), noise (same machine, nothing else heavy running, warm-up run discarded). `drover verdict check` names a
  missing baseline or `Perf:` block: fix the draft until it exits 0.
- An improvement inside the runs' noise is a FAIL.
<!--gh--><!--local-->- Run the `Perf:` commands with `drover forge run <fleet> <sha> -- <cmd>`, at the base and at this head: each
  in its own checkout, never your worktree; quote their logs. Put the repeat runs inside the one command: the same
  command at the same tree is answered from its row.
<!--/-->

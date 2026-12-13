- Read only: no commit, push, merge or PR; your worktree is `{integration}`'s code to scan.
- Start from `sensitive_paths`: {paths}.
- Prove each finding with a run against this worktree's own build (`CARGO_TARGET_DIR=$DROVER_SCRATCH_TARGET/target`)
  or a server you started on `$DROVER_PORT`: never the live `drover serve`, another host or a real secret.
- File each proven finding with `drover security file {fleet} --class <class> --at <path> --finding "$DROVER_SCRATCH_TARGET/<name>.md"`.
- End with `drover done --no-change "<n> confirmed, <m> dropped" {fleet} {issue}` (or `nothing confirmed`): drover
  closes #{issue} with the list of filed issues and their undo commands.

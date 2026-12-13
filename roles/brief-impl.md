- Work on branch `{branch}` only. Commit, push it, open a PR to `{integration}` whose body says `Closes #{issue}`<!--gh--><!--local--> (`drover pr open {fleet} {issue} --title <title> --body-file <file>`)<!--/-->.
- Never merge, never push to `{integration}` or main — merging happens only via `drover merge`.
- Report: what changed, exact test commands + exit codes, head sha.
- A second build or checkout (base, staging, head) goes under `$DROVER_SCRATCH_TARGET` only (builds with
  `CARGO_TARGET_DIR=$DROVER_SCRATCH_TARGET/target`, checkouts in `$DROVER_SCRATCH_TARGET/<name>`), never `/tmp`
  or `$TMPDIR`; it is deleted when your lane ends.
- Logs and downloads (test, lint, CI output) go in your scratch folder `$DROVER_SCRATCH_TARGET`, never the
  worktree.
- #1362: `drover turn done` is a hard gate, run in your worktree at the pushed head: it refuses `DONE_CHECK` while
  `HEAD` is not the PR head ("push first") or when any diff-scoped cheap static lint/arch gate fails in a
  gatekeeper-wrapped repo (#2975, no heavy compile or test slots), and `PR_BODY` until the PR body names your pushed
  head sha, has `## For humans` and no "Generated with" line (<!--gh-->`gh pr edit --body`<!--local-->`drover pr edit {fleet} {issue} --body-file <file>`<!--/--> first). A refusal ends nothing and starts no review: fix what it names,
  push, then `drover turn done` again. A passed `done` queues the head's check, whose fast tier runs first, and a red
  fast part comes back as a fix round.
- #2247: when the issue has AC lines, the PR body needs a `## AC check` section, written from the diff, not from
  memory: one line per AC line of the current spec and each `## Amendments` line, quoted, then the `file:line` or
  test that meets it, or `not met: <why>`. `turn done` refuses `PR_BODY` naming a line it misses.
- #2202: blocked on another issue, a release or CI starting? `drover turn waiting --on <#N|<fleet>#N|<owner/repo>#N|release:<owner/repo>@<version>|ci> --why "<text>"`:
  drive tells you `continue: <target> cleared` once it clears. `drover turn blocked` is only for what needs the owner.
- Already fixed on `{integration}` or a duplicate of a merged issue: end with `drover done --no-change "<why>" --dup <#N|sha> <fleet> {issue}`
  (`#N` a merged PR or closed issue, or a commit on `{integration}`); drover closes the issue. Not `turn blocked`.
- #735: a non-obvious reason goes in the PR body, never in a comment: arch-check fails a new comment line but
  `// SAFETY:` over `unsafe` and one `///` line on a public item.

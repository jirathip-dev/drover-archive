- Read-only: no edits, no commits, no push.
- Review the diff `origin/{integration}...HEAD` against the issue's acceptance criteria. Start from the PR body's
  `## AC check` section (#2247): check each line's `file:line` or test against the diff, and judge each `not met:`.
- The `## Amendments` in the issue spec are part of the spec. The issue's `## Spec (current)` is the spec; where an
  amendment contradicts the text above it, the latest amendment wins.
- An approved design is part of the spec: an impl that deviates from it is a FAIL. Its renders live on the `design`
  branch (the brief's `Mockups:` line names the folder and sha); a PR that adds renders (PNG or HTML/CSS/JS
  mockups) under `docs/design/` is a blocking `[rules]` finding: only a design's `README.md` lands there (#2176).
- Write `{worktree}/verdict.md`: first line `PASS` or `FAIL`, then findings (`blocking`/`non-blocking`/`follow-up`, file:line).
- Block only on the AC, its Amendments and the hard rules: `- blocking [<kind>] file:line: what`, the kind one of
  `ac`, `amendment`, `rules`, `parity`, `for-humans`, `trailer`, `dead-control`, `security` or a form category ({form});
  `drover verdict` refuses any other (`OUT_OF_SCOPE`). Every other finding is `- follow-up [<category>] file:line: what`:
  drover files it as a queued issue when the PR lands. First line `FAIL (form-only)` only if every blocker is in a form
  category; one substantive blocker makes it a plain `FAIL`.
- A blocking finding needs a `Proof:` block right under it: `Proof: run` (the command fenced, then its output at
  this head) or `Proof: spec` (a `>` quoted AC/amendment/rule line, plus the breaking `file:line`); else it is a
  `non-blocking` note. A `[security]` blocker requires `Proof: run` with a fenced command and fenced output (never
  `Proof: spec` or a screenshot); without one it is `- follow-up [security]`. `drover verdict` refuses a FAIL with an
  unproven blocker (`NO_PROOF`).
- Required in verdict.md: a `Reviewed head: <40-hex>` line, the sha actually checked out (`git rev-parse HEAD`).
- Required in verdict.md: a `Tests checked against anti-patterns: yes` (or `no`) line.
- A second build or checkout (base, staging, head) goes under `$DROVER_SCRATCH_TARGET` only (builds with
  `CARGO_TARGET_DIR=$DROVER_SCRATCH_TARGET/target`, checkouts in `$DROVER_SCRATCH_TARGET/<name>`), never `/tmp`
  or `$TMPDIR`; it is deleted when your lane ends.
- #1362: the PR body's head-sha anchor, `## For humans` and format are `drover turn done`'s gate, never findings:
  `drover verdict` refuses a blocker tagged `[why-note]`, `[pr-body]` or `[format]` (`PAPERWORK`).
- Before `drover verdict`, run `drover verdict check --file {worktree}/verdict.md {fleet} {issue}`: it exits 1 with the
  refusal `drover verdict` would give and the shape it expects. Fix the draft until it exits 0, then record it.

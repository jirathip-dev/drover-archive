- This issue is queued `--repro`: a PASS verdict.md carries one of these blocks, else `drover verdict` refuses it
  (`NO_REPRO`):
  - `Repro: run`, then the command for the repro test only fenced, its failing output fenced, run on the PR base
    plus the branch's commit 1 (<!--gh-->checked out and built under `$DROVER_SCRATCH_TARGET`<!--local-->`drover forge run <fleet> <commit 1> -- <cmd>`<!--/-->), then its passing output
    fenced, at this head<!--gh--><!--local--> (`drover forge run <fleet> <head> -- <cmd>`): each run has its own checkout,
    never your worktree; quote its log<!--/-->. The command may be fenced again before the head output. Either shape:

        Repro: run
        ```
        cargo test meter_total
        ```
        Base plus commit 1:
        ```
        test result: FAILED. 0 passed; 1 failed
        ```
        Head (optionally the command fenced again here):
        ```
        test result: ok. 1 passed; 0 failed
        ```
  - `Repro: verify`, only when the PR body has a `## Repro` section and the fleet has a verify role: quote its reason
    on a `>` line.
  - `drover verdict check` names a wrong `Repro:` block with a filled-in example: fix the draft until it exits 0.
- A ui test on a `webkit` host runs with the exact command its gate runs (the `run` line of its
  `.gatekeeper/gates/*.toml`, e.g. `scripts/webkit.sh cargo test --locked --test ui_webkit page_drafts::`): the wrapper installs
  the pinned Playwright when missing, so the test runs, never skips.
- Never invent output: a test that cannot run on this host (it skips here) is said so in verdict.md, not a PASS;
  drover refuses it `NO_REPRO`, and a refusal left uncorrected becomes the owner's card.
- A repro test that passes on the base plus commit 1, or a fix that changes the test without a spec change, is a FAIL.

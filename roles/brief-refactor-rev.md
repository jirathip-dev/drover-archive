- This issue is queued `--refactor`: `drover verdict` refuses a PASS (`TESTS_CHANGED`) when the PR's test files
  change beyond moves and renames. Confirm in verdict.md that the test diff is empty or rename-only and CI is green
  at the head (no full test run of your own). `drover verdict check` gives `TESTS_CHANGED` before you record a PASS.

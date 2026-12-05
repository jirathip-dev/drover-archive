# Merge label (#947, #1876)

`merge_label` is the PR label the full CI needs. It defaults to `"merge-ready"` on a GitHub-forge fleet and to none on a `forge = "local"` one, whose PRs carry no labels; `merge_label = "off"`
opts a fleet out (no label, no wait for a full run). drover adds it on a PASS at the head, at most once a head, and removes it only when
the head moves past that PASS: a CI-only FAIL at the same head leaves it on (#2200), so no label churn cancels a run. `drover setup` creates it in the repo, and `drover doctor` checks that it exists. Pair it with
a CI that runs light gates on an unlabelled PR and the full set on the label: [ci.md](../ci.md).

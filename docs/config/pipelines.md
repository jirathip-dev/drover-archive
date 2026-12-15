# Where a repo pipeline runs (#3056)

`[fleet.<n>.pipeline.<name>]` says where the repo pipeline `.drover/pipelines/<name>.toml` runs. Flipping it is a
fleet.toml change (a config card), never a repo PR. With no entry the pipeline runs as its file says, as before.

```toml
[fleet.cooee.pipeline.testflight]
on = "mirror:github"        # "local" | "runners:<tag>" | "mirror:<name>"
workflow = "testflight.yml" # the mirror's workflow file; default "<name>.yml"
runner = "macos-latest"     # optional: passed as the workflow's `runner` input
```

- `local`: the steps run on the main host, exactly as with no entry.
- `runners:<tag>` (`macos` or `linux`): each step runs through runners on that tag, as a step's own `on` would; a step
  with `secrets` or `approve` stays on the main host.
- `mirror:<name>`: a mirror on GitHub. The pipeline's triggers (`merge`, `tag`, `card`, `schedule`) queue its runs as
  before, but no step runs on our hosts: the run dispatches the mirror's workflow on the run's ref with the inputs
  `sha` (the run's commit) and `runner` (when set), then each drive pass reads that workflow's dispatched runs. Only a
  run started after the dispatch is the pipeline run's own (forward-only), and a second run of the same pipeline waits
  to dispatch until the first one's workflow run shows (one owner per pipeline). Its end is the run's: green is
  `success`, red `failure`, cancelled `cancelled` (`pipeline-failed` as for any red run). An unreadable mirror is an
  infra try. An `approve = true` step is still the owner's run card first: nothing is dispatched until it is approved.
  The run logs `pipeline-dispatched` and `pipeline-mirror-run` (passive).
- `check`, `daily`, `release` and `release-tag` are refused here: `check_on`, `nightly` and `release` place them.

The repo keeps both forms: the local `.drover/pipelines/<name>.toml` and a dispatch-only workflow
(`on: workflow_dispatch` with `sha` and `runner` inputs) under `.github/workflows/` on the mirror. `drover doctor` warns
when that workflow is missing on the mirror's integration branch, and `drover pipeline ls <fleet>` prints each
pipeline's place (`runs on mirror:github`).

## A nightly on several runners

`nightly_runner` may be a list, `nightly_runner = ["ubuntu-latest", "macos-latest"]`: one dispatch carries them as one
JSON array in the `runner` input (`matrix: { os: ${{ fromJSON(inputs.runner) }} }`), so one nightly covers Linux and
macOS. A single string is passed as is.

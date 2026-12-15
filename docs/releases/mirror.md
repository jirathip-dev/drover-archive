## Mirror mode (`release = "mirror"` and `release = "mirror:<name>"`)

Nothing is built on our hosts and nothing is downloaded. When main moves in the bare repo (and no tag already points at
its head), drover tags its head `build-<sha7>` there (once, `release-tagged`) and the mirror push carries the tag and
the code to every mirror. A `release.toml` is not run on such a fleet. `self-update` never reads a `release = "mirror"`
fleet; on `release = "mirror:<name>"` with a GitHub mirror it reads main's `build-<sha7>` release there (`SHA256SUMS`,
then each asset's download URL) with the same checksum and `--version` checks as a local release, and flipping
`release` back to `"local"` reads the local forge again. Production approvals stay in the mirror's own system.

- **`release = "mirror"`:** every mirror's own tag-push pipeline builds, tests and deploys (for example Azure Pipelines
  or a GitLab `.gitlab-ci.yml` release job with trusted publishing).
- **`release = "mirror:<name>"`:** requires `forge = "local"` and a configured `[[fleet.<fleet>.mirror]]` named `<name>`
  on a supported CI host. Standby mirrors still receive git pushes, while drover dispatches the release workflow on
  `<name>` only whenever a release tag (`v*` or `build-<sha7>`) is pushed:
  - **GitHub:** `POST repos/{repo}/actions/workflows/{release_workflow}/dispatches` (default `release_workflow =
    "release.yml"`) with `{"ref": "<tag>", "inputs": {"tag": "<tag>", "runner": "<release_runner>"}}` (omitting `runner`
    when `[fleet.<fleet>] release_runner` is unset).
  - **GitLab:** `POST projects/{id}/pipeline` with `ref = "<tag>"` and variables `RELEASE_TAG=<tag>` (plus
    `RELEASE_RUNNER` when `release_runner` is set).
  - drover's own `.github/workflows/release.yml` is that workflow: dispatch-only, it builds `drover` and `drover-serve`
    for `aarch64-apple-darwin`, signs and notarizes them with the `release` environment's five secrets, and publishes
    them with `SHA256SUMS` to the tag's GitHub release, the same names the local release uses. A release cut's
    `--dry-run` names the workflow it would dispatch.
  - Records a passive `release-dispatched` event on success (preventing duplicate dispatches for the same tag) or
    `release-dispatch-failed` on error (retried on the next mirror step or `drover mirror push`).
  - `drover mirror watch <fleet>` watches push runs and the latest dispatched release tag on `<name>`, respecting each
    mirror's `watch` filter.

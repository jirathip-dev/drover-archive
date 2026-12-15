## Release mode

Each fleet says who builds and serves its releases with `release` in its `[fleet.<name>]` table:

| `release` | who builds | where hosts read it | default for |
|---|---|---|---|
| `github` | the GitHub release workflow (below) | GitHub releases | `forge = "github"` |
| `local` | the repo's `release` pipeline on our hosts | the local forge's releases folder | `forge = "local"` |
| `mirror` | the mirror's own pipeline (drover only tags main) | nowhere: `self-update` never reads it | |
| `mirror:<name>` | the workflow drover dispatches on mirror `<name>` | that mirror's GitHub releases (a GitHub mirror), else nowhere | |

`release = "github"` with `forge = "local"` is refused at config load (GitHub's workflow never sees that forge's
merges), as are `local` and `mirror` on a GitHub forge and `mirror` without a `[[fleet.<n>.mirror]]`.

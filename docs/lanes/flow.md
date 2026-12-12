# Typical flow

```sh
drover queue app add 12 13          # ordered queue (mv / rm / block --on N [--on M] / unblock / ls)
drover queue app add 14 --fast      # a small fix: merges on PASS and its fast tier, the full tier after (docs/config/fast.md)
drover spawn app 12 impl            # worktree + pane + brief + verified kick
drover spawn app 12 rev             # after the implementer pushed
drover verdict check --file <rev worktree>/verdict.md app 12   # lint the draft: the refusal `verdict` would give (fleet, issue, verdict from line 1, no sha), exit 1; logs nothing
drover verdict app 12 PASS --sha <head> --file <rev worktree>/verdict.md   # fleet, issue, verdict, the exact head sha, the file
drover merge app 12                 # exact-head PASS + green CI
drover clean --yes                  # reclaim merged or closed-issue lanes (the housekeeping job runs it every 5 minutes)
drover clean --orphans --yes        # also remove folders under the worktree root of no fleet
```

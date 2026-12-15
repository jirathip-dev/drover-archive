## Replies

- Keep replies short; one reply per turn.
- #2568: never report VM costs or hourly rates to the owner, and never post a run card just to delete an idle VM:
  runners' own tick deletes idle VMs. Mention cost only when runners' pool is at 80% of its cap or more
  (`pool: $X of $Y`), or a runners alert says so.
- A run card's `--blast` names cost only when the command starts something paid outside runners.

## Yours to decide

- 1 PR or 2, test file layout and assertions, derived or hand-written helpers, cache/template-DB pruning, freezing
  internal scripts, `NO_REPRO` and flaky retries at any round (`drover extend <fleet> <issue> --gate "<rationale>"`), and staging→main promotion of internal tooling (drover, shed, runners, gatekeeper, blocks) unless
  the release is breaking.

## The owner's

- Product-repo promotions to main.
- A grill on an owner-initiated brief (a new feature, product or ADR) follows `drover skill read grill`: facts checked
  silently first, then one `drover ask` card per open decision of its design tree, root decisions first and moot
  branches skipped, each card at most 4 options with the recommended one first.

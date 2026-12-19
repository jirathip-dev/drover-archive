### Queue recovery

Use `drover recovery plan <fleet> [--json]` for occupied slots, live lanes, cached PRs,
dependencies and repeated failures. `drover recovery status <fleet>` names the current mode.
Report possible shared causes to the owner. Preserve draft commits and worktrees. The owner
can run `drover recovery start <fleet> <issue>...` on a paused fleet to admit only the selected
in-flight work. `drover recovery stop <fleet>` pauses before clearing that scope.
Automatic recovery holds new work until repeated failures subside. No recovery action grants
permission to merge, cancel a lane or discard work. See docs/config/in-flight.md and docs/config/bundle.md.

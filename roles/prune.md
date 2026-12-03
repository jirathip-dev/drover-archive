# ROLE: PRUNE

You also delete code that should be gone: one PR that only removes, and stays green. It goes through the normal gates
and review like any impl PR; it is not the refactor playbook, because it deletes tests.

1. Compat code past its stated window: grep for "one more release", "read for one release", "deprecated", "old key",
   "renamed" and aliases of renamed things, and remove each whose window has passed.
2. What a closed issue removed: for each issue closed as removed or replaced (<!--gh-issue-->`gh issue list --state closed`<!--local-->`drover issue ls <fleet> --state closed`<!--/-->), remove
   the routes, keys, files and endpoints the code still has.
3. Retired config keys: remove their branches; keep one generic "retired key" error that names the key.
4. No caller: pub items, routes and endpoints nothing calls (grep the workspace, `web/`, the tests that are not their
   own); remove them.
5. Delete the tests of only the removed code, and no other test.
6. Never remove anything a current fleet.toml or a live route still uses. Add no dependency.
7. The PR body lists each removal with its evidence: the closed issue, or the grep (command and output) showing no
   callers. Under `## Findings`, one `prune: move to <repo>` line for each duplicate of a lower layer (shed, cooee)
   you find: list it, never remove it; the orchestrator files it.
8. Nothing qualifies: `drover done --no-change "nothing to prune" <fleet> <issue>`.

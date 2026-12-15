# Module boundaries

```
spawn.rs ─────────┐                        ┌─> providers::of(aid).sandbox_instructions()  (claude.rs owns every Claude fact)
orchestrator.rs ──┼─> one start path ──────┤
                  │                        └─> shed-client `run { meta, env, tools }`     (shed passes meta through unchanged)
                  └─> spawn::repo::RepoAgents::read(Source) ─> .mode() (legacy | sandboxed) + brief text
gate.rs ─> OWNER_FILES (.drover/orchestrator.md, .agents/instructions.md) ─> owner ask per head
clean.rs ─> [orchestrator] dir + RepoAgents::mode ─> delete t*/CLAUDE.local.md, t*/.claude/settings.local.json
orchestrator/brief.rs ─> RepoAgents (integration head) ; policy.rs `policy show` ─> RepoAgents
doctor.rs ─> RepoAgents presence + root AGENTS.md/CLAUDE.md + managed settings file (claude.rs names its path)
cli `set --agent` ─> providers::of(aid).sandbox_instructions().is_none() → warning
```

Rules:

- Only `providers/<name>.rs` knows a harness's file names, setting keys or env (rules.md: no provider facts outside
  `providers/`). `spawn`, `orchestrator`, `doctor` see a `Sandbox` or `None`.
- Only `spawn/repo.rs` reads `.agents/`; briefs, `policy show` and doctor go through `RepoAgents`.
- Nothing writes instruction or settings files into a worktree or thread folder any more; `clean`, the hook's
  protected files and `info/exclude` drop those names.
- Only `RepoAgents::mode` decides legacy or sandboxed; `spawn` and `orchestrator` match on `Mode`, never on files.
- `clean.rs` (host-wide part) may read `[orchestrator] dir` and `RepoAgents::mode` to delete thread-folder copies;
  it never touches a lane worktree's files or any `.agent/` folder.
- `gate.rs` owns `OWNER_FILES`; nothing else knows which repo files need the owner's approve.
- shed is unchanged: `meta` already goes to `session/new` as given (shed-server `drivers/acp/mod.rs`).

# Shapes

```rust
// crates/core/src/providers/mod.rs (the trait; facts stay in the provider modules)
/// What a session needs so its harness loads no instruction file of its own.
pub struct Sandbox {
    /// The ACP `session/new` `_meta`: Claude's options and appended system prompt.
    pub meta: serde_json::Value,
    /// Extra env for the adapter (`CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`).
    pub env: Vec<(&'static str, String)>,
}

pub trait Provider {
    // replaces acp_meta, acp_profile, chat_settings' file copy and reads_agents_md
    /// `None`: this agent cannot be kept from its own files (`INSTRUCTIONS_OPEN`).
    fn sandbox_instructions(&self, profile: &std::path::Path) -> Option<anyhow::Result<Sandbox>> { None }
}

// crates/core/src/spawn/repo.rs
/// A repo's `.agents/` as drover reads it, at one source.
pub struct RepoAgents {
    pub instructions: Option<String>,   // .agents/instructions.md, trimmed; empty file = None
    pub skills: shed_skills::Listing,   // as today
}
pub enum Source<'a> { Worktree(&'a Path), Integration { clone: &'a Path, branch: &'a str } }

/// How a session on this repo starts (README statechart). remove-by: 2027-01-31 with the Legacy branch.
pub enum Mode {
    /// Root AGENTS.md/CLAUDE.md, no instructions.md, inside sandbox_wait_days of the move issue's filing.
    Legacy { until: Timestamp },
    /// Moved, None or Expired.
    Sandboxed,
}
impl RepoAgents {
    /// `legacy_files`: root AGENTS.md / CLAUDE.md at the integration head; `filed`: the move issue's `job`/issue-new time.
    pub fn mode(&self, legacy_files: bool, filed: Option<Timestamp>, now: Timestamp, wait: Days) -> Mode;
}
```

`[limits] sandbox_wait_days = 7` (a `[limits]` key, as rules.md wants for any duration; listed by `drover config
show`; remove-by 2027-01-31). The move issue is found by its title, `agents: move <repo>'s instructions to
.agents/instructions.md (#3020)`, so no new event or table holds it.

The gate's owner-file list (`gate.rs`, #2572) becomes a const of two paths:

```rust
const OWNER_FILES: [&str; 2] = [".drover/orchestrator.md", ".agents/instructions.md"];
```

A move PR body's extra section (checked by the owner, not by drover):

```markdown
## Dropped
- "Run `pnpm dev` before …" (AGENTS.md:12-18) → skill `.agents/skills/dev-server/`
- "Never edit generated/" (AGENTS.md:40) → `.drover/rules.md`, enforced by core/arch
- "History of the 2025 rewrite" (AGENTS.md:60-140) → gone: background, no instruction
```

Claude's `meta`, built from the synced profile (`~/.config/drover/claude/<profile>/settings.json` and `role.md`):

```json
{
  "claudeCode": {"options": {
    "settingSources": [],
    "settings": {"...": "the profile's settings.json, as an object", "autoMemoryEnabled": false},
    "strictMcpConfig": true
  }},
  "systemPrompt": {"append": "<role.md: role prompt + usage doc>"}
}
```

Refusal: `INSTRUCTIONS_OPEN: <agent> cannot be kept from loading its own instruction files; run the role on an agent
drover sandboxes (claude-acp)`. Added to the usage doc's refusal list (its own `roles/usage/` part).

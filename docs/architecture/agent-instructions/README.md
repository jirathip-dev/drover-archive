# agent-instructions: every agent reads only what drover hands it (#3020)

## Summary

Decision: drover starts every lane and orchestrator with the harness's own instruction loading off and hands it
everything inline: role prompt, usage doc, owner policy, the repo's `.agents/instructions.md`. Five repos move their
`CLAUDE.md`/`AGENTS.md` into it, the owner approving each cut; a repo is sandboxed once moved or 7 days after its move
issue. The `.agent/` folders (agent-ops) stay. `drover clean` deletes the old thread-folder copies.
Slices: (1) `.agents/instructions.md` in briefs, owner-approved; (2) the five move issues; (3) the Claude sandbox,
per repo; (4) refuse agents with no sandbox; (5) the clean step; (6) roles, docs, #2913/#2915.
Open questions: none.

Status: proposed, revised after q6678 (architect lane, 2026-12-15). Read on staging `c38b7a88e`, claude-acp 0.117.0
as shed installs it.

What q6678 changed: the repo table and the per-repo 7-day timer (statechart below), the owner's approval of each cut
(adr §3), `.agent/` left alone, and the clean step (adr §4). `.agents/` (plural) stands.

Read this page first (the callers), then [adr.md](adr.md), [shapes.md](shapes.md), [boundaries.md](boundaries.md).

## What loads today (read in the code)

| Source | Lane (claude-acp) | Orchestrator | Where |
|---|---|---|---|
| Role prompt + usage doc | copied into the worktree as `CLAUDE.local.md` | same, in `<state>/conductor/t<n>/` (`[orchestrator] dir`) | `providers/claude.rs` `acp_profile` |
| Hook, permissions | copied in as `.claude/settings.local.json` | same | same |
| Repo `CLAUDE.md`, `.claude/CLAUDE.md`, `.claude/rules/`, `.claude/skills/`, parent folders' `CLAUDE.md` | **loaded** (`settingSources: ["project","local"]`) | loaded from the thread folder's parents | `providers/claude.rs` `acp_meta` |
| `~/.claude/CLAUDE.md` | excluded by path (`claudeMdExcludes`) | same | same |
| Claude's auto memory (`~/.claude/projects/<p>/memory/`) | **loaded** | **loaded** | nothing turns it off |
| Repo `AGENTS.md` | pasted into the brief for agents that do not read it themselves | not | `spawn/repo.rs` `skills` |
| `.agents/skills/` index, `.agents/tools.toml` | brief / `run` tools | tools | `spawn/repo.rs`, `tools.rs` |
| `.drover/rules.md`, `recipes.md`, `verify.md` | brief (rev: integration head) | not | `spawn.rs` `integration_view` |
| `policy.md`, `.drover/orchestrator.md`, `[orchestrator] memory`/`skills` | not | brief / skill | `orchestrator/brief.rs` |

## After

Every agent's instructions are exactly: the session's system-prompt addition (role prompt + usage doc), the brief
drover writes (the issue, `.drover/` files, `.agents/instructions.md`, the skill index; for an orchestrator the owner
policy and the repo file), and `drover help --skill` for orchestrators. Nothing is read from disk by the harness.
`[orchestrator] memory` and `skills` are owner files named in fleet.toml and pasted by drover, so they count as owner
policy and stay.

## The callers, sketched first

**A repo** (the apps monorepo after its move):

```
.agents/
  instructions.md          # pasted into every brief on this repo; ≤ 40 lines; a change to it merges on the owner's approve
  skills/<name>/SKILL.md   # indexed in the brief, read on demand (`shed skill read`)
  tools.toml               # MCP servers and CLIs (#2852), unchanged
.agent/                    # agent-ops' config: not drover's, never read, left as it is
.drover/rules.md           # unchanged: enforced "don't X" lines, drover's own file
AGENTS.md, CLAUDE.md       # may stay for humans' own sessions; drover never loads them
```

**Spawn** (`spawn.rs`, the one place a session's instructions are put together):

```rust
let repo = RepoAgents::read(&source)?;
let run = match repo.mode(legacy_files, move_issue_filed, clock.now(), limits.sandbox_wait_days) {
    Mode::Legacy { until } => legacy_run(&profile, until),          // today's path; remove-by: 2027-01-31
    Mode::Sandboxed => {
        let sandbox = providers::of(&aid).sandbox_instructions(&profile)
            .ok_or_else(|| Refusal::new("INSTRUCTIONS_OPEN", format!("{aid} cannot be kept from loading its own instruction files")))?;
        Run { meta: Some(sandbox.meta), env: sandbox.env, tools, .. }   // no files copied into the worktree
    }
};
brief += &repo.render();   // "## Repo instructions (.agents/instructions.md)" + "## Your skills (.agents/skills)"
```

`source` is the worktree for impl, update, design and architect, the integration head for rev, verify and
orchestrators (a PR cannot rewrite its own reviewer's instructions).

**The orchestrator start** (`orchestrator.rs` `start`): the same `mode` and `sandbox_instructions` calls; its brief
gains the fleet's `RepoAgents` at the integration head (an `all` thread: none; `drover policy show <fleet>` prints it).

**merge** (`gate.rs`, the `OWNER_APPROVE` path #2572 already has for `.drover/orchestrator.md`, given a second file):
`REFUSED OWNER_APPROVE: the PR changes .agents/instructions.md; asked the owner (q7012)`. The ask quotes the PR
body's `## Dropped` section.

**doctor**: `drover: sendmeter is legacy (AGENTS.md, CLAUDE.md; no .agents/instructions.md): sandboxed when #N merges or on 2026-12-24`.

**clean** (`drover clean --yes`, its host-wide part): `removed 112 old instruction copies under <state>/conductor`.

## Statechart: a repo's instructions

Worked out at each session start from the fleet's integration head and its move issue's filing date; no new event,
no new table.

```mermaid
stateDiagram-v2
  [*] --> Moved: .agents/instructions.md exists
  [*] --> None: no instructions.md, no root AGENTS.md or CLAUDE.md
  [*] --> Legacy: root AGENTS.md or CLAUDE.md, no .agents/instructions.md
  Legacy --> Legacy: sessions start as today; doctor names the date
  Legacy --> Moved: the move PR merges (owner approved the cut)
  Legacy --> Expired: sandbox_wait_days (7) since its move issue was filed
  None --> Moved: the file is added (owner approves it)
  Expired --> Moved: the move PR merges later
  state Sandboxed {
    Moved
    None
    Expired
  }
```

`Moved`, `None` and `Expired` all start sandboxed; only `Moved` puts repo text in the brief. `Expired` lanes get no
repo text and doctor keeps naming the repo until its PR lands. The `Legacy` branch, its timer and the
`sandbox_wait_days` key carry `remove-by: 2027-01-31` and go once the five repos are `Moved`.
A session itself has no new states: a start is sandboxed, legacy, or refused before anything is made.

## The repos the move covers

| Repo | Today | Its move PR | Left as it is |
|---|---|---|---|
| the apps monorepo | root `AGENTS.md`, `CLAUDE.md`; `.claude/skills/` copies; `.agents/tools.toml`, `.agents/skills/` | writes `.agents/instructions.md` (≤ 40); the rest to skills or `.drover/rules.md`; deletes the `.claude/skills/` copies | `.agents/tools.toml`, `.agents/skills/` |
| sendmeter | root `AGENTS.md`, `CLAUDE.md` | same | `.agent/` (agent-ops config) |
| sendmeter-legacy | root `AGENTS.md` / `CLAUDE.md` | same | |
| the company website | root `AGENTS.md` / `CLAUDE.md` | same | |
| dotfiles | root `AGENTS.md` / `CLAUDE.md` | same | `.agent/` (agent-ops config) |

Each move lane reads its repo's files at the integration head; a file the table names that the head lacks is not
moved. Another fleet repo found `Legacy` when slice 2 runs gets the same issue and the same 7 days.

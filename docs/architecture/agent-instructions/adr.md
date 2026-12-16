# ADR: sandbox the instructions drover's agents load (#3020)

## Summary

Decision: every session starts with the harness's own file loading off (for Claude: no setting sources, auto memory
off), drover's hook and role prompt passed inline, the repo's `.agents/instructions.md` pasted into the brief. Five
repos move to it, each cut approved by the owner; a repo is sandboxed once moved or 7 days after its move issue.
An agent with no way to switch its loading off is refused `INSTRUCTIONS_OPEN`.
Slices: (1) briefs read `.agents/instructions.md`, merges of it owner-approved; (2) the five move issues; (3) the
Claude sandbox, per repo; (4) `INSTRUCTIONS_OPEN`; (5) the clean step; (6) roles, docs, #2913 and #2915.
Open questions: none.

## Question

How does drover make what a lane or orchestrator follows depend only on drover's role prompt, the usage doc, the
owner policy and the repo's own agent folder, whatever host and repo it runs on? Per harness: how is auto-loading
switched off; what is the repo folder and how does it sit next to `.drover/`; how do repos with `CLAUDE.md` or
`AGENTS.md` move; how do orchestrator threads fit?

## 1. Keeping a harness from loading files

Options:

| | How | Verdict |
|---|---|---|
| A. A per-profile config dir (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`) | point the harness at a drover folder | **No.** shed sets that variable per account (`config_dir_var` in its catalog); the login lives there. drover must not handle accounts (rules.md). It also leaves repo files loading |
| B. Exclude list (today's `claudeMdExcludes`) | name each file to skip | **No.** A deny list: misses parent-folder `CLAUDE.md`, `.claude/rules/`, skills, auto memory, and every future file kind |
| C. Allow nothing from disk, hand everything inline | Claude: `settingSources: []`, `settings` = the profile's settings object, `systemPrompt: {append: role.md}`, auto memory off | **Chosen.** An allow list: the only inputs are the ones drover passes |
| D. Run every agent in shed's OS sandbox with a read deny on the files | | **No.** The agent must still read `CLAUDE.md` as code; a read deny breaks edits to it |

Per harness (only Claude has a drover provider module; every fleet role runs on `claude-acp` today):

- **Claude (`claude-acp`)**: `_meta.claudeCode.options = {settingSources: [], settings: <profile settings.json as an
  object, plus autoMemoryEnabled: false>, strictMcpConfig: true}` and `_meta.systemPrompt = {append: <role.md>}`.
  Both keys are read by claude-acp 0.117.0 (`sessionSystemPrompt`, the options spread); flag settings (`settings`)
  load whatever `settingSources` says, so the hook, `bypassPermissions` and the status line still apply. The env
  gains `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` too, so memory stays off if the setting key changes. Managed (admin)
  settings still load: they are the host's owner's, not a repo's. `doctor` names the file when one exists.
- **Any other ACP agent** (codex-acp, gemini, antigravity…): no drover module, so no facts on how to stop its
  loading. It is refused `INSTRUCTIONS_OPEN` at spawn, at an orchestrator start (a `system` line in the thread),
  warned by `drover set --agent` and listed by `doctor`, as `ACP_UNGUARDED` does for the hook. Adding an agent is
  adding its `sandbox_instructions` to a provider module (codex's would be `project_doc_max_bytes=0` plus a
  shed-owned home with no `AGENTS.md`: a shed question for that issue, not this one).

Proof is part of slice 3, not a reading: a scratch repo with a canary word in each of `CLAUDE.md`, `AGENTS.md`,
`.claude/CLAUDE.md`, `.claude/rules/x.md`, a parent folder's `CLAUDE.md`, `~/.claude/CLAUDE.md` and the project's auto
memory; a lane there is asked to list any canary it sees (none), names its role (from the appended prompt), and has
`git push origin staging` refused by the hook. The run and its output go in `docs/runtimes.md` beside the
2026-11-06 proof.

## 2. The repo folder

Options: (a) the issue's `.agent/`; (b) `.agents/`; (c) fold everything into `.drover/`.

**Chosen: `.agents/`** (the owner's q6678 kept it). It already holds `tools.toml` (#2852) and `skills/` (shed-skills'
cross-agent `REPO` path), so one folder, no move for those. The `.agent/` folders in the product app and dotfiles are
agent-ops' config: drover never reads, moves or deletes them. `.drover/` stays what drover itself acts on and checks.

What drover reads from `.agents/`, nothing else:

| File | Use | Read from |
|---|---|---|
| `instructions.md` | pasted whole under `## Repo instructions (.agents/instructions.md)`; ≤ 40 lines, enforced by #2913's `drover skill-check` | impl, update, design, architect: the worktree; rev, verify, orchestrator: the integration head (a PR cannot rewrite its own reviewer's instructions) |
| `skills/` | the one-line index, as today | same as above |
| `tools.toml` | the session's tools, as today | unchanged |

Not `AGENTS.md` as the file name: Codex and others load `AGENTS.md` by name, and a file only drover pastes must be one
no harness picks up by itself.

Beside `.drover/`: `rules.md` stays the enforced "don't X" list (each line names its enforcer); `instructions.md` is
free prose: how the repo is laid out, its commands, where the docs are. A line that is a rule moves to `rules.md`.
`.drover/orchestrator.md` stays the orchestrator's repo file (#2572); orchestrators also get `instructions.md`.

**Owner approval.** `instructions.md` is what every agent on the repo follows, so it joins `.drover/orchestrator.md`
on the merge gate's owner-file list (`gate.rs`, #2572): a PR that changes it merges only on the owner's `approve` of
an ask filed once per head; an orchestrator's answer does not count. This is how the owner reviews each move's cut,
and it stays after the move.

## 3. Migration

No fallback read of `AGENTS.md`: two inputs for one thing is what the rules forbid, and a fallback never retires.
Instead a per-repo switch with a deadline:

1. Slice 1 lands first: briefs read `.agents/instructions.md` (nothing changes for repos without one; the
   `AGENTS.md` paste for non-Claude agents goes, as no such agent may start after slice 4), and the owner-file list
   gains it.
2. Slice 2: the slice-1 impl files one move issue per repo with `drover issue new`, queued normally: the apps monorepo,
   the product app, its legacy app, the company website, dotfiles (the table in the README), plus any other fleet
   repo whose integration head is `Legacy` then. Its PR writes `.agents/instructions.md` (≤ 40 lines) from the
   repo's `AGENTS.md` and `CLAUDE.md`, sends the rest to skills or `.drover/rules.md`, and may leave `CLAUDE.md` as
   `@.agents/instructions.md` for humans' own sessions; `.claude/skills/` copies of `.agents/skills/` are deleted.
   Its body carries `## Dropped`: each passage not kept in `instructions.md`, quoted short, and where it went (a
   skill, a rule, or gone and why). The owner's approve (§2) is read against that section.
3. Slice 3, the Claude sandbox, is per repo: a session on a `Legacy` repo starts as today until its move PR merges
   or `[limits] sandbox_wait_days` (7) pass since its move issue was filed, whichever first; then it is sandboxed,
   with no repo text if the PR has not landed. No repo waits longer than 7 days, and no one repo holds back another.
   The legacy branch, its key and its doctor line carry `remove-by: 2027-01-31`.

## 4. Orchestrator threads

The thread folder (`<state>/conductor/t<n>/`, `[orchestrator] dir`) keeps `.brief.md` and `.thread.md`; it no longer
gets `CLAUDE.local.md` or `.claude/settings.local.json`: the same inline options as a lane. The folder's parents'
`CLAUDE.md` no longer load either. The brief adds the fleet's `RepoAgents` (integration head); an `all` thread gets
none and reads each repo's through `drover policy show <fleet>`, which prints it under the repo file. A thread's repo
is `Legacy` or not exactly as a lane's is; an `all` thread is sandboxed from slice 3.

Slice 5: `drover clean`'s host-wide part (`clean.rs`) deletes `CLAUDE.local.md` and `.claude/settings.local.json`
from every `t*` folder under `[orchestrator] dir` whose thread is sandboxed, and the empty `.claude/` left; a dry run
counts them, `--yes` removes them, a second run finds none. The step carries `remove-by: 2027-03-01`.

## Consequences

- Removed: `LOCAL_FILES`, `LOCAL_DIR`, `acp_profile`'s copies, `claudeMdExcludes`, `reads_agents_md`, the brief's
  `AGENTS.md` paste, the worktree exclude and clean rules for those files, the profile's `role.md`/`fleet.md`
  written for copying (role.md is read into the meta instead), each once the legacy branch goes.
- An owner's personal `~/.claude/CLAUDE.md`, plugins, skills and hooks never reach a lane; the owner's taste goes in
  `policy.md`.
- A repo whose move misses its 7 days runs sandboxed with no repo text until the PR lands; doctor says so.
- Every later change to a repo's `instructions.md` waits on the owner's approve, like `.drover/orchestrator.md`.
- Non-Claude agents cannot run as lanes until a module gives them a sandbox (none do today).
- #2913: item 3 (inject `AGENTS.md` for Claude) is dropped; item 4's contract becomes `.agents/instructions.md`
  (≤ 40), `.drover/rules.md`, `.drover/docs.md`, `.agents/skills/`; its `AGENTS.md` line cap applies to
  `instructions.md`; drover's own file is `.agents/instructions.md`. #2915: "missing `AGENTS.md`" becomes "missing
  `.agents/instructions.md`". Slice 6 amends both issues through the owner (`drover amend`).
- `roles/triage.md` and the usage doc's triage part read `.agents/instructions.md` in place of `CLAUDE.md`/`AGENTS.md`;
  `roles/impl.md`'s line on agent instruction files names `.agents/`.

## Hot files

None of the files this touches is on `drover hotspots drover` (2026-12-15); `spawn.rs` and `hook.rs` are already
`shared`. The usage doc paragraph goes in a new `roles/usage/` part, not the hot `80-events.md`. So the impl lanes add
no `.drover/arch.toml` lines:

```toml
# none: no hot file is converted by #3020
```

# ADR: the repo tools list and the shed, drover, cooee split (#2852)

## Summary

Decision: a repo lists its MCP servers and CLIs in `.agents/tools.toml`, each entry naming the roles that get it. drover narrows the list and asks shed, before every spawn, whether the agent can load all of it on this host. shed converts the list for the agent and proxies what the agent cannot take directly. Anything missing refuses the spawn `TOOLS_MISSING`.
Slices: shed#716 (format crate, the check call, conversion, proxy, keys), drover#2853 (read, narrow, check, refuse, warn, doctor), cooee#1351 (move its plumbing onto shed), app#4756 (its `tools.toml`).
Open questions: (1) keys: recommended is one store that shed keeps, split by caller, because the Keychain lets only the saving program read an item silently. (2) app's dev server needs a Supabase access token as a secret for any agent but Claude. Allow it?

The design, the shapes and the slices are in `README.md`. This file records why each choice was made.

## Question

How does a repo declare the MCP servers and CLIs its agents need, and how does that list reach every agent shed runs, so that a lane never starts without one?

The owner decided the frame (README, "Decided by the owner"): the file's place, shed converting, `TOOLS_MISSING`, CLIs listed, cooee's plumbing moving. Left open were the schema, the shed call, the capability model, the keys, where the refusal is decided, and the migration.

## Options and decisions

### 1. The schema's shape

| Option | Reads as | Verdict |
|---|---|---|
| Per-role sections (`[role.impl] servers = […]`) over a list of definitions | Two places per tool: its definition and each role's list | Rejected: a name in a role section can point at nothing, and adding a tool edits several tables |
| **Flat entries with `roles`** | One entry per tool, which says who gets it | Chosen: nothing can dangle, "per role where they differ" is one key, and a tool for every role needs no key at all |
| Server definitions in `tools.toml` too | One file | Rejected by the owner's decision 1: definitions stay in `.mcp.json`, which agents and editors already read |

A role with no entry naming it gets nothing, so adding the file never hands a server to a role that had none.

### 2. A role's `mcp` that names something the list does not have

| Option | Verdict |
|---|---|
| Ignore it | Rejected: the lane starts without a server someone meant it to have, which is the failure this issue exists to stop |
| **Refuse `BAD_VALUE` naming it** | Chosen. doctor reports it before any spawn does |

`mcp` absent now means "the whole list for this role", and `mcp = []` means none. Without a `tools.toml`, absent still means none, as today.

### 3. Who parses `tools.toml`

| Option | Verdict |
|---|---|
| drover parses, sends shed a wire list | Rejected: cooee would need the same server format, so there would be two definitions of it |
| shed's server reads the repo's file by path | Rejected: narrowing and `mcp_deny` are drover's, and shed would need to know fleets and roles |
| **A library crate from shed (`shed-tools`)** | Chosen: one format, used by drover, cooee and shed's server, in the way `shed-skills` and `shed-secrets` already are |

### 4. How shed knows what an agent can load

| Option | Verdict |
|---|---|
| A table per agent only | Rejected alone: it goes stale when an adapter gains http |
| Probe only (start the agent, read its handshake) | Rejected alone: a check before every spawn would start an agent process each time, and an agent never run has no answer |
| **Both: the record states it, the last real handshake corrects it, unknown means stdio only** | Chosen: it is how shed's other capability flags work today, it costs nothing at check time, and a wrong guess is harmless because the proxy turns any server into stdio |

Only one fact cannot be probed: an agent that accepts a server list and ignores it. That is the record's `mcp = false`.

### 5. When to proxy

| Option | Verdict |
|---|---|
| Always (cooee's way today) | Rejected: Claude's own sign-in to an http server, which app uses today, would stop working, and every server costs a process |
| Never; refuse what the agent cannot take | Rejected by the owner's decision 2 |
| **Only when needed** (transport the agent lacks, a tool allow-list, or keys) | Chosen: today's working lanes are unchanged, and an entry with keys never puts a key in the agent's hands |

### 6. Where `TOOLS_MISSING` is decided

| Option | Verdict |
|---|---|
| shed refuses `run`; drover maps the error | Rejected alone: by then drover has made the worktree, the brief and the lane's event |
| drover checks PATH and capability itself | Rejected: the PATH that matters is the one shed gives the lane, and agent facts live in shed's catalog (`.drover/rules.md`) |
| **drover asks shed's `tools.check` in the spawn plan; `run` re-checks** | Chosen: one reply decides spawn, the dry run, `set --agent` and doctor; `run`'s own refusal covers the gap between the two calls |

A refused spawn of drive's is a quiet hold with one alert, not a card per issue: the cause is the host or the role's agent, as with `LOGIN_NEEDED`.

### 7. Keys

Three options, in README's "Keys". Recommended: B, one store shed keeps, split by caller scope and saved through shed. The issue recommended A (shed reads the caller's own store). Reading `shed-secrets`' Keychain code, an item is saved with the default access list, which trusts the saving program, and user prompts are switched off, so another program's read would be refused. drover's items are saved by the system's `security` tool, with the same result. This was read, not run; the shed slice proves it first. The owner decides.

## Consequences

Listed in README's "Consequences". The ones that cost something:

- shed grows a method, a proxy and a crate, and becomes the one place that holds MCP keys under option B.
- drover's role `mcp` changes meaning from "the list" to "a narrowing" once a repo has a `tools.toml`. Fleets without one see no change.
- A config mistake that used to start a lane without a server now stops the spawn.
- cooee's per-call check against a closed thread goes away; removing the session ends the proxy instead.

## Not decided here

- Installing CLIs (the owner's decision 4: never drover).
- Moving drover's lane `env` and webhook secrets onto `shed-secrets`: a follow-up after the keys answer.
- Bridging for agents shed does not run over ACP or its stream driver.

## `.drover/arch.toml`

No lines: this design converts no hot file and adds no central list.

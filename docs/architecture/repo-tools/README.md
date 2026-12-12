# repo-tools: one tools list per repo, converted by shed (#2852)

## Summary

Decision: a repo lists its MCP servers and CLIs in `.agents/tools.toml`, each entry naming the roles that get it. drover narrows the list and asks shed one question before every spawn: can this agent load all of it on this host? shed answers, converts the list for the agent, and puts a small proxy in front of any server the agent cannot take directly. Anything missing refuses the spawn `TOOLS_MISSING`.
Slices: shed#716 (format crate, the check call, conversion, proxy, keys), drover#2853 (read, narrow, check, refuse, warn, doctor), cooee#1351 (move its plumbing onto shed), app#4756 (its `tools.toml`).
Open questions: (1) keys: the recommended "shed reads the caller's own store" looks unable to work on macOS, where only the program that saved a Keychain item reads it silently. Recommended instead: one store that shed keeps, split by caller, saved through shed. (2) app's dev server has no key today because Claude signs in by itself; any other agent needs a Supabase access token saved as a secret. Allow that token?

Approved (q6192). Read on staging 1d1fdd23f (drover), with shed and cooee at their staging heads of 2026-12-12. `adr.md` weighs the options; this file is the design.

## The question

How does a repo say which MCP servers and CLIs its agents need, and how does that list reach every agent shed runs, so that no lane starts without a tool it needs?

Today (read in the code):

| Fact | Where |
|---|---|
| The only list is a role's `mcp = [...]` in fleet.toml, copied by name from the repo's `.mcp.json` | `core/src/access.rs` `mcp_servers` |
| drover converts it to ACP's shape itself, with the values in it | `core/src/spawn.rs` `acp_mcp` |
| shed passes that list to the agent and learns only then, from the handshake, whether the agent takes `http` or `sse`; if not, the session ends in `error` after it started | shed `drivers/acp/mod.rs` `open` |
| cooee has a second format (`[[mcp]]`), its own key lookup, its own stdio proxy with a per-tool filter and an http bridge | cooee `cooee-core/src/mcp.rs`, `cooee-server/src/mcp/proxy.rs` |
| No list of CLIs exists anywhere | |

## Decided by the owner (not reopened)

1. **Where:** `.agents/tools.toml` names the servers (defined in `.mcp.json`) and the CLIs, per role where they differ. A role's `mcp` in fleet.toml only narrows it. `mcp_deny` still applies.
2. **Who converts:** shed. drover passes the list, shed writes each agent's form and bridges http to stdio.
3. **Missing tool:** spawn refuses `TOOLS_MISSING`; `drover set --agent` warns.
4. **CLIs:** listed too, checked by spawn and doctor, never installed by drover.
5. **cooee:** format, key lookup, conversion, bridge and filter move to shed. cooee keeps its own `cooee` server, the Face ID card and which persona gets what.

## What this ADR decides

| Question | Decision |
|---|---|
| Schema | Flat entries, `[[server]]` and `[[cli]]`, each with an optional `roles` list. No per-role sections |
| A role's `mcp` in fleet.toml | Absent: the role gets its whole `tools.toml` list. Present: only those names. A name the list does not give that role is an error, never ignored |
| Who parses the file | A new library crate from shed, `shed-tools`, which drover and cooee both use. One format, one parser |
| The shed call | One new method, `tools.check`, and one new `run` field, `tools`. `run`'s old `mcp_servers` goes once both callers moved |
| Agent capability | Both sources, as shed's other capability flags already work: the agent's catalog record states it, the last real handshake corrects it. Unknown means "stdio only", which the proxy always satisfies |
| When a server is proxied | Only when needed: the agent does not take its transport, the entry has a tool allow-list, or it has keys. Else it goes to the agent directly, as today |
| Keys | Proposed below; the owner picks at approval |
| Where `TOOLS_MISSING` is decided | drover's spawn plan, from shed's `tools.check` reply, before anything is made. A dry run shows it too |
| No `tools.toml` yet | Unchanged: the role's `mcp` is the whole list, no CLI check |

## The callers' usage

**The repo** (app's `.agents/tools.toml`, the worked example; `.mcp.json` is unchanged):

```toml
version = 1

[[server]]
name = "supabase-dev"                       # a key of .mcp.json's mcpServers
roles = ["impl", "rev", "verify"]           # absent: every role
headers = { Authorization = "secret:SUPABASE_MCP_AUTH" }   # open question 2

[[cli]]
name = "supabase"
min = "2.0"
roles = ["impl", "verify"]

[[cli]]
name = "deno"
min = "2.0"
roles = ["impl", "rev", "verify"]

[[cli]]
name = "pnpm"
min = "10"
probe = ["pnpm", "--version"]               # the default, shown once
```

`supabase-prod` is in `.mcp.json` but not here, so no role gets it. Naming it here would refuse `MCP_FORBIDDEN` (`mcp_deny`'s `*prod*`), as naming it in a role's `mcp` does today.

**fleet.toml** (narrowing only):

```toml
[fleet.app.role.impl]
# no mcp line: impl gets tools.toml's list for impl

[fleet.app.role.rev]
mcp = []                                    # rev gets no server; its CLIs still apply
```

**drover's spawn** (how the code reads):

```rust
let tools = tools::for_role(cfg, fleet, role)?;        // tools.toml + .mcp.json, narrowed, mcp_deny applied
let reply = shed.tools_check(&agent, &tools)?;         // one call, nothing started
if !reply.missing.is_empty() {
    return refused("TOOLS_MISSING", tools::say(&reply.missing));
}
plan.tools = tools;                                    // run carries the list; shed converts it
```

**What the owner sees:**

```
$ drover spawn app 4760 impl
REFUSED TOOLS_MISSING: impl on antigravity-acp cannot start:
  cli deno: not on PATH (install it on the main host)
  cli pnpm: 9.12.1 is under 10
  server supabase-dev: no secret SUPABASE_MCP_AUTH (drover secret request <thread> SUPABASE_MCP_AUTH)

$ drover set app impl --agent antigravity-acp
warning: antigravity-acp cannot load app's impl tools: server supabase-dev: no secret SUPABASE_MCP_AUTH
impl spawns refuse TOOLS_MISSING until it is fixed
app impl agent: claude-acp -> antigravity-acp

$ drover doctor
tools app impl (claude-acp): supabase-dev direct ✓ · supabase 2.31.4 ✓ · deno 2.1.4 ✓ · pnpm 10.2.0 ✓
tools app rev (claude-acp): deno 2.1.4 ✓ · pnpm 10.2.0 ✓
```

`set --agent` warns and still switches: the spawn refusal is the gate, the warning only says so early.

**cooee** builds the same `Tools` value from its registry and a persona's picks and passes it in `run`. It no longer starts `cooee mcp proxy`.

## Data shapes

**`.agents/tools.toml`**, parsed by `shed-tools`. Unknown keys are an error.

| Key | Meaning |
|---|---|
| `version` | `1` |
| `[[server]] name` | A key of `.mcp.json`'s `mcpServers`. Not there: an error |
| `[[server]] roles` | The roles that get it. Absent: every role |
| `[[server]] tools` | The tools the agent may see and call. Absent: all |
| `[[server]] env`, `headers` | Key references laid over the definition's own: `secret:NAME` or `env:NAME`, never a value |
| `[[cli]] name` | The program's name on PATH |
| `[[cli]] min` | Optional version floor, dotted numbers |
| `[[cli]] probe` | The command that prints the version. Default `<name> --version`. The version is the first dotted number of its first output line |
| `[[cli]] roles` | As a server's |

In `.mcp.json` itself a `${VAR}` value reads as `env:VAR`, a plain value stays plain, and a value that looks like a token is refused naming the key (cooee's rule today).

**The types** (`shed-tools`, also the wire shapes in `shed-proto`):

```rust
pub struct Tools {
    pub servers: Vec<Server>,
    pub clis: Vec<Cli>,
    pub keys: Option<Scope>,          // whose keys `secret:` names: "drover/app", "cooee"
}
pub struct Server {
    pub name: String,
    pub source: Source,
    pub tools: Option<Vec<String>>,   // None: all
}
pub enum Source {
    Stdio { command: String, args: Vec<String>, env: Refs },
    Http { url: String, headers: Refs },
    Sse { url: String, headers: Refs },
}
pub type Refs = BTreeMap<String, Ref>;
pub enum Ref { Secret(String), Env(String), Plain(String) }
pub struct Cli { pub name: String, pub min: Option<Version>, pub probe: Vec<String> }
```

**The shed call** `tools.check` (starts nothing, reads no key's value, only whether it exists):

```rust
pub struct CheckParams { pub agent: String, pub tools: Tools }
pub struct CheckReply {
    pub servers: Vec<Loaded>,         // each server the agent would get
    pub missing: Vec<Missing>,        // empty: a run with these tools would start
    pub config: Option<AgentConfig>,  // the agent's own config text, for a caller that starts the agent itself
}
pub struct Loaded { pub name: String, pub via: Via }
pub enum Via { Direct, Proxy }
pub struct Missing { pub kind: Kind, pub name: String, pub why: Why }
pub enum Kind { Server, Cli, Key }
pub enum Why {
    AgentTakesNone,                   // the agent's record says it loads no MCP servers
    NoCommand,                        // a stdio server's program is not on PATH
    NoKey { key: String },            // a secret: or env: name with nothing behind it
    NotOnPath,
    TooOld { found: String, min: String },
    ProbeFailed { exit: i32 },
}
```

`run` gains `tools: Option<Tools>`. shed plans it again with the live handshake, reads each key when it starts that server, and refuses the run with the same `missing` list if something went away since the check. `config` carries no key value: a proxied server appears in it as a `shed mcp proxy` command.

**The capability model.** shed's agent record gains, under `[capabilities]`: `mcp` (loads servers at all), `mcp_http`, `mcp_sse`. Each is true, false or absent. shed saves the `mcpCapabilities` of every real handshake per agent and version, and that wins over the record. `shed agents` shows the result.

| Agent says | A stdio server | An http server | An sse server |
|---|---|---|---|
| `mcp = false` | missing | missing | missing |
| http: yes | direct | direct | by its own flag |
| http: no or unknown | direct | proxy | proxy |

Any entry with `tools` or key references is proxied whatever the agent takes, so the filter holds and the agent never holds a key.

**The proxy** is `shed mcp proxy <session> <server>`, one stdio process per proxied server, started by the agent. It asks shed over its socket for the server and its keys (in memory, never in its arguments or environment), then runs the stdio server or speaks http or sse to it, answers `tools/list` with only the allowed tools and refuses a call to any other. It ends with the session.

## Keys (the owner decides)

Every option keeps these: a list names keys only as `secret:NAME` or `env:NAME`; shed reads a value only when it starts the server; a value is never stored outside the store, logged or shown (`***`).

| Option | How | For | Against |
|---|---|---|---|
| A. Caller's store, shed reads (the issue's recommendation) | The caller names its `shed-secrets` place; shed opens it | No secret moves | Read in `shed-secrets`' Keychain code: an item is readable without a prompt only by the program that saved it, and prompts are switched off. shed reading cooee's or drover's item would be refused. Not run here; the shed slice's first step proves it either way |
| **B. One store shed keeps, split by caller (recommended)** | Callers save through shed (`secret.set {scope, name}`), name only their scope in `Tools.keys`, and never read back. shed is the one reader | Works with the Keychain's rule. A restart or resume needs no caller. One signed program holds the keys | drover and cooee each move their MCP keys once. A key that is also a lane's `env` secret is saved in both places until drover's own secrets move |
| C. Callers resolve, shed gets values (today's wire) | `run` carries the values, shed keeps them in memory | Nothing to build | Values cross the socket on every start; shed cannot restart a server by itself; the check cannot see keys |

If the shed slice's run shows A does work between two signed programs, A and B differ only in who saves, and B still gives restarts without the caller. drover's other secrets (lane `env`, webhook) stay where they are in this ADR; moving them onto `shed-secrets` is a follow-up, not a slice.

## A spawn, from the list to the lane

```mermaid
sequenceDiagram
    participant D as drover spawn
    participant R as fleet clone
    participant S as shed
    participant A as agent
    D->>R: read .agents/tools.toml and .mcp.json
    alt no tools.toml
        D->>D: the role's mcp is the whole list (today's path)
    else tools.toml
        D->>D: keep the role's entries, narrow by the role's mcp
        Note over D: a name not in the list: REFUSED BAD_VALUE<br/>a name matching mcp_deny: REFUSED MCP_FORBIDDEN
    end
    D->>S: tools.check {agent, tools}
    S->>S: capability (record, last handshake), keys exist, stdio commands and CLIs probed
    S-->>D: {servers, missing}
    alt missing is not empty
        D-->>D: REFUSED TOOLS_MISSING naming each (nothing made)
    else
        D->>S: run {…, tools}
        S->>A: handshake, then session/new with the agent's form
        A->>S: starts shed mcp proxy for each proxied server
        S-->>D: session ready: the lane starts
    end
```

The issue's row, when drive's own spawn is refused:

```mermaid
stateDiagram-v2
    queued --> checking: drive or the owner spawns
    checking --> lane: missing is empty
    checking --> held: TOOLS_MISSING
    held --> checking: next pass, at most once per tools_recheck_minutes
    held --> queued: the owner's or an orchestrator's spawn
```

A held issue keeps its queue place, shows `tools missing: <names>` on its row, takes no in-flight slot and raises no card. One `tools-missing` alert per fleet, role and set of names, cleared by `tools-ok`. It is the host's state, like `LOGIN_NEEDED`, never the issue's fault and never `STUCK`.

## Module boundaries

| Module | May call | Must not |
|---|---|---|
| `shed-tools` (new crate, shed) | `toml`, `serde` | any other shed crate, the network, a process |
| shed server: `tools.check`, `run`'s planner, `shed mcp proxy` | `shed-tools`, `shed-catalog`, `shed-secrets` | write a key's value anywhere |
| drover `core::tools` (new, replaces `access::mcp_servers` and `spawn::acp_mcp`) | `shed-tools`, `config`, `shed-client` | name an agent, know a transport, read a key |
| drover `spawn`, `set`, `doctor` | `core::tools` | call `shed-tools` or `tools.check` directly |
| drover `providers/*` | the reply's `config` text | build an agent's MCP form |
| cooee | `shed-tools`, `shed-client` | convert, bridge, filter or resolve keys itself |

drover reads the two files from the fleet's clone, as it reads `.mcp.json` today, never from the lane's worktree: a lane cannot give itself a server by editing its branch.

## Migration

1. A fleet with no `tools.toml` behaves exactly as today. Its role `mcp` goes to shed as a `Tools` value with no CLIs, so it gets the capability check and the proxy too.
2. A repo that adds `tools.toml`: roles with an `mcp` line keep exactly those servers (each must be in the file for that role); roles without one get the file's list. app's `impl`, `rev` and `verify` keep `supabase-dev`; its other roles are not in any `roles` list and get nothing new.
3. shed keeps `run`'s `mcp_servers` for one release. drover#2853 and cooee#1351 each stop sending it; a shed follow-up then deletes it and raises the minimum protocol.

## Slices

Order: shed first. drover and cooee follow its release, in either order. app's file can land any time; it does nothing until drover reads it.

### shed (#716)

- `shed-tools`: the types above, the `tools.toml` and `.mcp.json` parser, its errors.
- `[capabilities]` `mcp`, `mcp_http`, `mcp_sse` in each agent record; the saved handshake; both shown by `shed agents`.
- `tools.check` and `run`'s `tools`, sharing one planner. `run` refuses with the `missing` list.
- `shed mcp proxy`: stdio, http and sse upstreams, the tool filter, keys over the socket.
- Keys, as the owner picks. First step: a run that shows whether one signed program reads another's Keychain item.
- Proof: a stdio-only fake agent gets an http server through the proxy and lists only its allowed tools.

### drover (#2853)

- `core::tools`: read through `shed-tools`, narrow by the role's `mcp` (now absent, or a list), apply `mcp_deny`.
- Spawn and its dry run call `tools.check`; `TOOLS_MISSING` with each name and its fix; the held row, the `tools-missing` and `tools-ok` alerts, `[limits] tools_recheck_minutes`.
- `set --agent` warns from the same reply. `doctor` prints one `tools` line per fleet role that has any.
- Delete `access::mcp_servers`, `spawn::acp_mcp` and `Plan.mcp`; `providers/claude.rs` writes the reply's `config`.
- Docs: the refusal code, `docs/setup.md`, `docs/runtimes.md`.

### cooee (#1351)

- Its registry entry becomes a `shed-tools` `Server` plus cooee's own keys (`enabled`, `provides`, `catalogue`, sign-in).
- A thread's start passes `Tools` in `run`; `cooee mcp proxy`, its grant route and its key lookup are deleted.
- Kept: `cooee mcp serve`, the proposal card and Face ID, a persona's picks. A catalogue connector with its own sign-in stays cooee's and reaches shed as an http server at cooee's URL.
- A changed pick or a closed thread restarts or removes the session; the proxy ends with it.

### app (#4756)

- `.agents/tools.toml` as in the example above, with the floors its lockfiles and CI pin.
- If open question 2 is yes: the `headers` line, and the secret saved through `drover secret request`.

## Consequences

- A lane cannot start without a listed tool: the check runs before anything is made, on every start, respawns included.
- Switching a role's agent is safe to try: the warning and the refusal say exactly what the new agent lacks.
- One format and one proxy across shed, drover and cooee; drover holds no agent-specific MCP code.
- A proxied server costs one small process per session. A direct server cannot be shown as loaded; a proxied one can (the agent opened it), which `shed get` reports.
- A typo in a role's `mcp` or a server missing from `.mcp.json` now stops the spawn instead of starting a lane without it.
- drover gains two shed crates as dependencies (`shed-tools`, and `shed-secrets` only under key option A or a later follow-up), each with its line in `.gatekeeper/deps.toml`.
- An agent whose record says `mcp = false` can never run a role that lists a server. That is the intended refusal.

## `.drover/arch.toml`

No lines: this design converts no hot file and adds no central list.

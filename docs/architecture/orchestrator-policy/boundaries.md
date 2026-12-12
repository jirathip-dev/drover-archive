# Module boundaries and states (#2572)

## Who may call whom

```
cli ──────────────► policy::load / render      (`policy show`, `help --skill`)
orchestrator::brief ► policy, hard_no::line, setup_facts
propose ──────────► policy::path, policy::valid (a `--policy` proposal's check and write)
owner_gate ───────► hard_no::named
doctor ───────────► policy::path               (too long, or the legacy key in use)

spawn (lane briefs) ✗ policy                   arch ban
owner_gate, card, hook, gate ✗ policy          arch ban
policy ───────────► config, runner (git show through the Runner), hard_no; nothing else
hard_no ──────────► nothing
```

- `policy` is the only module that reads `policy.md` or `.drover/orchestrator.md`.
- `hard_no` is the only place the hard-no topics and words are written. `brief.rs`, `role.md` and `owner_gate.rs`
  lose their copies.
- `setup_facts(cfg: &Config) -> String` lives in `orchestrator/brief.rs` and takes only `Config`: it cannot print a
  fact fleet.toml does not hold.
- The repo file is read with one `git show <integration>:.drover/orchestrator.md` in the fleet's checkout, through
  `Runner`. It runs in the orchestrator's start (already off serve's request path) and in the two CLI commands;
  no serve route calls `policy::load`.

## What the orchestrator's text is made of

```mermaid
flowchart TD
    S[skill: role.md, thread.md, usage doc<br/>baked in] --> F[setup facts<br/>from fleet.toml]
    F --> O{policy.md exists?}
    O -- yes --> OP[owner policy]
    O -- no, instructions set --> L[legacy instructions file]
    O -- no --> D[baked default policy]
    OP --> R{acting on one repo?}
    L --> R
    D --> R
    R -- yes, file at integration head --> RF[repo file: wins for this repo]
    R -- no, or no file --> H
    RF --> H[hard nos<br/>from hard_no.rs, always last]
```

## A policy proposal's states (the config proposal's, unchanged)

```mermaid
stateDiagram-v2
    [*] --> open: config propose --policy (valid, base matches)
    open --> applied: owner apply (backup written, file replaced)
    open --> discarded: owner discard
    open --> stale: policy.md changed since (CONFIG_MOVED on apply)
    stale --> discarded: owner discard
    applied --> [*]
    discarded --> [*]
```

Refused before `open`: `CONFIG_MOVED` (base differs), `BAD_VALUE` (empty, over 16 KB, no change, `--rollout`).
Apply and discard are the owner's (`OWNER_ONLY` in any lane), as today.

## A thread ask's home

| thread is on | `drover ask <fleet> … --thread` | the event's fleet |
|---|---|---|
| a repo | that fleet | that fleet |
| a repo | another fleet | refused `BAD_VALUE` |
| all repos | `all` | `all` |
| all repos | any fleet | refused `BAD_VALUE` |

A lane's ask (no `--thread`) is untouched: its fleet is its lane's.

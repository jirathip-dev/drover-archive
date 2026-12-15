# fleet.toml: host tools (#2929)

`[[host_tools]]` lists CLIs installed on the main host that a lane may use. A lane whose fleet, role and repo match
a tool gets a `## Host tools` line for it in its brief, the tool's `env` in its shell, and the tool's name in its
`spawn` event. Nothing is installed, shimmed or copied into the repo.

```toml
[[host_tools]]
bin = "cargo-nextest"                  # required: an executable name looked up on PATH, or an absolute path
name = "nextest"                       # optional: unique name (default: bin)
detect = ["Cargo.toml"]                # optional: repo-root paths or root globs ("*.xcodeproj"); empty = any repo
fleets = []                            # optional: fleet allowlist; empty = every fleet
roles = ["impl", "verify"]             # optional: role or role family (impl, rev, design, …); empty = every role
hint = "Use `cargo nextest run` for targeted Rust tests instead of `cargo test`."   # required, one line
env = { NEXTEST_TEST_THREADS = "4" }   # optional: plain env vars, never `secret:`

[fleet.blocks]
host_tools_skip = ["agent-browser"]    # never this fleet's, whatever detect and fleets say
host_tools_add = ["nextest"]           # always this fleet's, whatever detect and fleets say
```

## Matching

A spawn checks each tool in order, in the lane's worktree when it exists, else the fleet's `local` checkout:

1. A name in the fleet's `host_tools_skip` is left out.
2. A name in the fleet's `host_tools_add` is kept; otherwise the tool needs `fleets` empty or naming the fleet, and
   `detect` empty or one marker present. A marker without `*` is a path under the repo root; one with `*` matches
   any entry directly in the repo root (`*.xcodeproj`).
3. `roles` empty, or naming the lane's role or its family (`rev` covers every check role).
4. `bin` is an executable on `PATH` (or at its absolute path). A missing one is skipped silently: it never refuses
   or fails a spawn.

With no tool matched, the brief has no `## Host tools` section and the `spawn` event no `host_tools` key.

## Env precedence

A matched tool's `env` is the lowest layer of the lane's environment: the fleet's `env`, its `shared_cache` and the
lane's own build folders (`CARGO_TARGET_DIR`, `DROVER_SCRATCH_TARGET`, the Swift folders) win over it on the same key.

## Validation

`fleet.toml` fails to load on: an empty `bin`, or one with whitespace, a `..` part or a relative path with `/`; a
duplicate name (`name`, else `bin`); an empty or multi-line `hint`; a `detect` marker that is absolute or has `..`;
an `env` value starting `secret:` (secrets stay in a fleet or role `env`); an unknown key; a `host_tools_skip` or
`host_tools_add` name no `[[host_tools]]` entry has, or one name in both lists of a fleet.

## Doctor

`drover doctor` shows `! host_tools — <name> (<bin>) not on PATH (skipped at spawn)` for each tool it cannot find,
else `✓ host_tools — <N> configured, all on PATH`; nothing when none is configured. Neither row fails the doctor.

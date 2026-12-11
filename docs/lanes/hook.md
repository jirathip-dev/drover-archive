# The lane hook

`drover profiles sync` installs `drover hook --role <role>` as a PreToolUse hook for
Claude lanes. Spawn exports `DROVER_LANE`
(`<fleet>:<issue>:<role>`) in the lane shell, which arms the hook. It blocks `gh pr merge`,
issue and PR comments, `gh pr review`, `git push` to main, master, staging or the
integration branch, and edits to fleet config. Reviewer lanes are
read-only: no edits except `verdict.md`, no `git commit|push|merge|rebase|reset`.

The hook fails closed (#508): in a lane, a call whose input isn't JSON or names no tool, under a fleet.toml that
doesn't load, or from a lane whose fleet isn't in it is denied `REFUSED HOOK_FAILED_CLOSED: <what failed>; fix it,
or ask the owner`. Each logs `hook-failed-closed` (lane and cause, never the command), alerted once per cause an
hour. Its rules come from the binary and the loaded fleet.toml only, never from a file in the lane's worktree.

### ACP mode (#1694)

`drover hook --acp` is shed's judge for a judged lane ([agents](agents.md)): one permission request on stdin
(`name`, `labels`, `cwd`, `tool_call`, `options`), one verdict on stdout (`{"decision": "allow"|"deny", "reason"}`).
It maps the ACP `toolCall` onto the same rules: an `execute` is a shell call (its command, a string or an argv list,
and its own absolute folder, else the request's); an `edit`, `delete` or `move` is
a write of every path its `locations`, path fields or patch text name;
#2052: the command and folder keys are the agent's `execute.command_keys` and `execute.cwd_keys` in its provider
record (shed's `config/providers/`, overridable from shed's config folder), read from `shed agents --json` at spawn
and handed to the judge as `--command-keys` / `--cwd-keys` (a test run adds `--probe <dir>`); an agent shed lists none for keeps `command`, `cmd`,
`script` and `cwd`, `workdir`. No fleet.toml key sets them; a `switch_mode` is denied `MODE_SWITCH`;
`read`, `search`, `think` and `fetch` are allowed; `other` reads as a shell call or a write when it carries one.
It fails closed: input that is not a request, no `tool_call`, an `execute` with no readable command, a write with no
path, no `DROVER_LANE` or a fleet.toml that does not load is denied `HOOK_FAILED_CLOSED`.

### Kicks (#304)

The same hook runs on Claude `Stop`: a finished turn with no `drover turn` since its prompt runs
`drover kick <fleet> <issue> --why stop` (#2829: a push kicks nothing, its `drover turn` does).
So do `drover ask`, `verdict` and `answer`, `drover turn` (but `turn working`, which waits on the lane), and the board's answer, override, extend, park and queue
moves. A kick returns at once: it joins its fleet's kick queue, and only a fleet with no kick running starts
one `kick --now` (output in `<state>/kick.log`; #1749: at most one per fleet). That process drives each queued
issue's due steps alone (and starts the fleet's queued pipeline runs, a `turn done`'s check among them, #2459), logs `kick` for each, then waits 10 s for more before it ends: a kick in that time, or one
whose issue is busy, joins its run. A pass's own spawn and job kicks still run one process each. A lane on another host kicks the main host. The tick and fast timers stay the
safety net for CI, outside merges and stalls.

### Denied commands (#216)

The hook also refuses every `deny_commands` entry run as a command word: in a pipeline, after `&&`
or `;`, inside `$( )`, through `sh|bash|zsh -c`, `env`, `sudo`, `exec`, `xargs`, `nice`, `timeout`,
`eval`, `then`/`do`/`{`, past their flags (`sudo -u root`), after `VAR=…`, or by full path
(`/usr/local/bin/docker`). Matching is lexical and best-effort: `D=docker; $D ps`, `ssh h docker ps`
or `open /Applications/Docker.app` pass. An entry is a command word (`"docker"`) or a command plus
subcommand prefix (`"supabase start"`, `"git push --force"`); an entry ending in `=` (`"DOCKER_HOST="`)
refuses that assignment. `{ cmd = "…", why = "…" }` makes `why` the whole message; a bare entry says
``REFUSED NO_COMMAND: lanes never run `<cmd>` ``. The same word as an argument (`grep docker file`) passes.

The default (`[limits] deny_commands`, listed in `assets/deny_commands.toml`) is the owner's
no-containers rule: `docker`, `docker-compose`, `podman`, `nerdctl`, `colima`, `orb`, `orbctl`,
`limactl`, `supabase start`, `supabase db start`, `DOCKER_HOST=…` and `open -a Docker|OrbStack`, each
refused with `REFUSED NO_CONTAINERS: lanes never start containers (owner rule). Use the repo's
non-container test path, or ask the orchestrator.` It also carries the full-gate rule (#2073,
`REFUSED NO_FULL_GATE`): `.gatekeeper/run check` or a gate name (by path too;
`pin`, `list`, `help` and `baseline <gate>` (one gate) pass, any other subcommand is refused), `just check|gate`, `pnpm -r test`, and
`cargo test`, `cargo nextest run` with `--workspace`/`--all` or, in a folder whose `Cargo.toml` has
`[workspace]` (after any `cd`), with no `-p`/`--package`/`--test`/`--lib`/`--bin`, and `npm test` in a
folder with `pnpm-workspace.yaml`; the message says to run targeted tests, push and `drover turn done`.
The check a `turn done` asks for and `drover hold` run outside the hook. `[fleet.<n>] deny_commands` replaces the list (`[]` turns
it off, noted on every config load), `deny_commands_add` extends whichever applies. The board's [config]
sheet shows the active list. Each refusal is logged `hook-denied` (`rule` = the message) and shows on Events.

Per host (#256): spawn exports `DROVER_HOST=<[hosts] name>`, and the hook applies that host's rules on top:
`[hosts.<n>] deny_commands` replaces the fleet's list, `deny_commands_add` extends it, and `allow_commands` drops
entries. A remote lane's hook rules (deny, branches,
heavy slots) are resolved on the main host at spawn and written to its `DROVER_RULES` file (#592); the remote host's
own fleet.toml is never read. A config change reaches a live lane only when it respawns; `drover board` and
`drover waiting` show `rules stale` until then.

Heavy checks (#909): `[fleet.<n>.heavy]` maps a kind to command patterns (`*` matches any text), e.g.
`swiftlint = ["swiftlint analyze*"]`, `vitest = ["*vitest*"]`, `cargo = ["cargo test*", "cargo check*"]`. A lane's
Bash call with a command matching one (claude only: its hook can rewrite the call) runs under `drover heavy`, which
takes one of the host's slots first and frees it when the command exits or its holder dies, even by SIGKILL.
`[hosts.<n>] heavy_max` (default 3) is the slots every lane on the host shares, whatever its fleet;
`heavy_kind_max = { swiftlint = 1 }` caps a kind lower. A full host keeps the command waiting in line, first come
first served (a kind at its own cap lets later kinds by); after `heavy_wait_minutes` (default 30) it runs anyway
and logs `heavy-timeout`. Each command in line is a file in `<state>/heavy/` naming its `lane`, `kind`, `cmd`,
`since`, `running` and its own `--max`; a waiter that its own `--max` keeps out takes no place from those behind it.
Other commands are unchanged, and so is a call that already runs `drover heavy` or `drover hold`: it is in line
already. A slot's command runs with `DROVER_HEAVY_SLOT` set, and a `drover heavy` under it runs at once in that slot
with no second ticket. Lanes never type `drover heavy` themselves (#2170).

Text in quotes, comments and here-doc bodies never makes a command a heavy kind. A fleet with any heavy kind gets the
`cargo` kind (`heavy::CARGO`: build, check, clippy, test, nextest, run, xtask) unless it sets its own. Remote build
machines (#1708, #1747) are retired (#2043): a fleet.toml with a `[fleet.<n>.remote.<kind>]` table, `remote_deny` or
a `runners` group in `[orchestrator] allow` fails to load, naming the retired key; every heavy command runs here in a slot.

A CI job on a self-hosted runner that shares the main host runs its step as `drover hold --wait <minutes> -- <cmd>`
(#1492): it waits until the host's load admits it (`MEM_LOW`, `HOST_BUSY`; never `LOGIN_NEEDED`, a disk floor or a
host turned off, which hold agent lanes only, #2676) and a slot is free by the main host's `heavy_max`, holds that slot as kind `ci` and holder `ci:<repo>` (from `GITHUB_REPOSITORY`) while the command
runs, and exits with its code. Lanes' heavy commands wait behind it as behind each other; at the front of the line it
samples admission every `[limits] hold_sample_secs` (default 10). Past the wait it never runs the command: it exits
75 and names the reason on stderr. `drover top` lists it under `holds`. In a local check it records why it waits
beside the step's log, so `drover waiting` says `waits on: heavy slot: <why>`; its exit 75 is an infra try
(`check_infra_tries`, then `checks-down`). A running run whose step has had no process and no log line for
`stall_minutes` is stopped, queued again and logged `run-requeued`, so it frees its check slot.

`drover top` (#910; `--json` for the same data) shows what each live lane is really doing: every process in its
shed terminal's tree (`terminal.procs`) with its CPU % (the CPU time it used between two reads `[limits]
cpu_sample_secs` apart, default 5), run time and heavy kind, and `waiting for heavy slot <kind> <age>` for each of its
commands in line; the header gives the host's CPU idle against `min_cpu_idle`, heavy slots used of `heavy_max` and
the respawns the last drive pass held back (`RESPAWN_PACED`), then drover's own share of the busy CPU (#1749: its
processes' CPU % in shed's `machine.stats` against the host's busy CPU by its ticks). When CPU idle stays under `min_cpu_idle` for
`[limits] overload_minutes` (default 10) in the host history, `drover check` alerts `host-overloaded` once, naming
the 5 busiest processes and their lanes; once idle is back over the floor, the next overload alerts again.

Enforcement: the Claude `PreToolUse` hook (`drover hook`) refuses the command mechanically.

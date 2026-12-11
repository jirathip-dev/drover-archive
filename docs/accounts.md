# Accounts

## Accounts are shed's (#1576: #923 is reversed)

#923's rule, lanes on the host's own login and no account layer, is reversed on the main host: shed keeps the
accounts (their folders and setup tokens) and injects one into each run. Name the main host's logins in shed
first (`shed account add claude work`, then its sign-in); `drover doctor` shows one `✓ account <agent>: …` row per
agent a role or an orchestrator starts over ACP.

fleet.toml picks the account with `account`, a name or `"auto"`, on a fleet, a role or
`[fleet.<n>.role.orchestrator]` (its threads); the role's wins, then the fleet's, and no key at all is `"auto"`:

```toml
[fleet.web]
account = "work"
[fleet.web.role.rev]
account = "auto"
[fleet.web.role.orchestrator]
account = "personal"
```

`auto` on a lane's start on the main host resolves to a ready named account with room (#2675): one under
`[limits] usage_reserve_pct` and not held by a lane's usage limit, shed's preferred first, then the lowest used
percent; never one past the reserve while another has room. `default` (the CLI's own login) is used
only when named. A lane's or a thread's ACP start on the main host carries it (the `run` call's `account`), and its
`spawn` or `orchestrator-start` event records the account it resolved to. A terminal (dsh) lane and a lane on another host carry none.

## A signed-out or limited account holds its starts

On the main host drover reads `account.ls`, plus a lane's or orchestrator's sign-in prompt (below). A start whose account is signed out, limited or
missing (for `auto`: no named account ready) is refused `LOGIN_NEEDED`, and goes through again by itself once
shed lists the account ready. For `auto` the refusal names each named account it skipped and why (a setup and
its folders, signed out, drifted, limited until), each with its fix; with no named account at all it says
`shed account add <agent> work`. An account whose folder holds a setup is refused `ACP_UNGUARDED`: its run would not
load drover's profile. `drover check` raises one alert per account and episode (`signed-out` or `usage-limit`). An
orchestrator thread gets one row: for a limit, `<agent> account <name> hit its usage limit until <reset>; your
message is kept. New threads will fail too until then.`; for a sign-out or a missing account, the hold line and
`your message is kept`, a card whose [sign in] starts shed's `account.login` in the sign-in sheet. The kept message
is sent once, by itself, on the first `check` where an account is ready (or at the reset), with one row `your kept
message is sent`. #2352: sign-in is shed's `account.login` only: the retired `[[setup]]` table (its `cmd` and
`env`) fails to load with one retired-key error, and a host card's sign-in list (`setups`, each login's `vendor`) and
the setup pane's screen (`urls`) are gone. When shed moves a live orchestrator to another
account, its thread shows `<was> hit its limit; now on <now>` (or `switched to <now>`).

## A signed-out account's lanes move to a ready one (#2114)

A live lane or orchestrator showing the sign-in prompt (shed's `error` with an `auth:` note) marks the account it runs
on signed out, though `account.ls` may still list it ready: one `signed-out` alert per account and episode (until a
sign-in, or shed lists it ready from a later check) names where its lanes go. Each such lane is respawned with
`--supersede` (its unsaved work pushed to `wip/` first) on a ready named account, shed's preferred first, and logs
`lane-moved` with `from` and `to`. New starts skip that account and run on a ready one; the host is never held for
it. With no ready account left the lanes wait: no respawn, the alert says `its lanes wait`. An orchestrator on it
sleeps (`why: signed out`) and its thread gets `<agent> account <name> is signed out; the next message resumes the
orchestrator on <ready>`.

## A lane's usage limit holds its account, not the host (#2675)

A lane on a shed account that shows its usage limit raises one `usage-limit` alert carrying that `account`
(`<agent>/<name>`, the one shed ran it on) and its reset: `<role> lane <lane> hit the usage limit of <agent> account
<name>; new lanes on it wait until <reset>, …`. Until that reset (or the owner's `hosts on`) the account counts as
limited: new starts go to another ready account with room, and the live lane is moved there like a signed-out one
(`lane-moved` with `from`, `to` and `why: usage limit`, its unsaved work pushed to `wip/` first). Only when no ready
account of that agent has room is the start refused `LOGIN_NEEDED`, its line naming the account and its reset
(`claude account guyjrt hit its usage limit until Mon 08:00`). A lane off any shed account still holds the host (below).

## Usage windows hold new lanes (#1746)

shed reads each login's usage windows (shed#386: each window's percent used and reset time, whether the account
draws paid extra usage); drover only acts on that reading. A lane's start on a ready login is refused
`LOGIN_NEEDED` once any window not yet reset is `[limits] usage_reserve_pct` (default 90) percent used, naming
the window and its reset (`claude account work used 93% of its 5h window, past the reserve, until Tue 12:00`), and
while the login draws paid extra usage. For `auto` the start waits only when every ready named login is held so.
Live lanes run on. The hold clears by itself once the window resets or shed reads it lower; a login with no
reading is never held.

Extra usage is spend, so it stays the owner's call: `drover check` raises one `extra-usage` alert per login and
window, and the board's Hosts sheet lists each login's usage (`5h 40% · 7d 12% · resets Tue 12:00`, its windows
as shed names them) with an `extra usage` flag whose [Allow] (owner only) logs `usage-allowed` with who and until
when: new lanes may start on that login until its fullest window resets. Not allowing it is the hold.

#2376: the service follows the main host's shed `changes` stream: subscribed, then `account.ls` and `machine.links` read once, each account or link change applied as it comes (an account change reads `account.ls` again for its usage), kept in `shed-changes.json` beside the state. Spawn's `LOGIN_NEEDED`, `check`'s account alerts and the Hosts sheet read that state while the stream spoke within `link_stale_secs`, and `check`'s `host-offline` / `host-online` follow a host's link state from it; with no live stream (no service, or it dropped and is dialled again, 1 s doubling to `link_retry_max_secs`) they read shed once, as before.

#2378: what lanes spend comes from shed's daily cost rollups (`account.usage`), never from drover's own sums:
`drover spend [--days N] [--json]` prints, per day, each account's and each ACP agent's cost as shed rolls it up,
an agent's lanes that day (`<fleet>#<issue> <role>`) beside it; a host whose shed keeps no rollups names why and the
others still show. The Hosts sheet's spend section and `GET /api/v1/spend` show the main host's.

## A lane on another host: a usage limit or a sign-out holds the host

A lane there whose shed reports it `rate-limited`, or `error` with an `auth:` note (a sign-in), raises one alert
(`usage-limit` or `signed-out`) naming the lane, the host and the login command. Drive then starts no new lane on
that host (spawn refuses `LOGIN_NEEDED`) until the owner signs in there and turns the host back on.

## Retired keys

A fleet.toml that still has a role's `accounts` / `fallback`, `[chat] account(s)` or the `[accounts]` tables
fails to load with an error naming the key and saying it is retired (#1560): delete it. The old board's Accounts panel is gone with them, and with it the account
API fields `tone`, `meters`, `hint` and each meter's `label` and `pct`.

## The old store

drover ≤ #683 kept secrets in the login Keychain as `drover/<fleet>/<NAME>`. It reads none of them now and deletes
none: the owner deletes them with `security delete-generic-password`. `secret:` env and the
other secrets are files: see [providers](providers.md).

On macOS, Claude Code's own login lives in the login Keychain (the `Claude Code-credentials` item), so a headless Mac
keeps that keychain unlocked with no timeout and stays awake: see [troubleshooting](troubleshooting.md) §7.

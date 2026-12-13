# Boundaries and statecharts

## The module (`security.rs` in core, new)

| Function | Pure | What |
|---|---|---|
| `SensitivePaths` (`Deserialize`, `hits`) | yes | the checked list and its matching |
| `section(paths, files) -> Option<String>` | yes | rev's brief section, or none |
| `Finding::read(r, f, class, path, file) -> Result<Finding>` | reads the write-up, asks the forge whether `path` is a file | the one way to build a finding |
| `open(events, fleet, &finding) -> Option<u64>` | yes | the open issue for the same class and path |
| `file(ctx, cfg, r, out, fleet, &finding) -> Result<()>` | no | `open`, else file, queue and log |
| `cli(ctx, cfg, r, out, args) -> Result<i32>` | no | the verb |

## Who may call whom

| Module | May call | Never |
|---|---|---|
| `security` | `config::glob`; `gate::run_proof` and `gate::refused`; `events` (read, append); `hygiene::file` and `hygiene::public`; the fleet's forge (`has_file`) and tracker (the undo command); `queue_change`; `triage::log` | `spawn`, `drive`, `jobs`: the verb starts no lane and runs no job. `gate::verdict`, `gate::merge`: a finding is no verdict |
| `config` | `security::SensitivePaths` as the field's type | checking the list in `Config::parse` |
| `spawn::integration_view` | `security::section`, with the changed files it lists in the rev worktree; the section joins the note it already returns | calling it for a verify lane; touching `start` (over its size limit) |
| `spawn::role_prompt`, `prompt_kind`, `brief` | `roles/security.md`, `roles/brief-security.md` (its `{paths}` is the fleet's list, or "none set") | |
| `gate::no_proof`, `gate::unproven` | nothing in `security`: the run-only list is gate's own | reading `sensitive_paths` or a diff: the rule holds for every PR |
| `jobs` | nothing new: `security.toml` is one more collected entry, run by the code that runs `triage` | naming `security` |
| `hook` | nothing in `security`: it matches the role name and the verb | |
| `cli` | `security::cli` for `Cmd::Security(security::Args)` | holding the verb's arguments or logic |
| `digest` (`BUG_TAGS`) | unchanged: `security` is a bug tag already | |
| server, web, chat | nothing: no new screen, route or block | |

Enforced by: the layer check (core never calls server), `arch-check`'s size baselines (`cli.rs`, `dispatch`,
`Config::parse`, `gate::verdict` and `spawn::start` may only shrink), and S3's and S4's tests for the refusals.

## Every place that names the new role

A job role is named in six places today. `security` joins each; nothing else needs the name.

| Where | Today | With `security` |
|---|---|---|
| `spawn::role_prompt` | an arm per role | `"security" => roles/security.md` |
| `spawn::prompt_kind` | `lesson`, `triage`, `deps`, `prune` use their own prompt | and `security` |
| `spawn::brief` | `triage` gets `brief-triage.md`, the rest impl's | `security` gets `brief-security.md` |
| `hook::Rules::resolve`, `reviewer` | rev roles and `triage` are read-only | and `security` |
| `hook::Rules::resolve`, `builds` | not `lesson`, not `triage`: they end with `drover done`, never `drover turn` | nor `security` |
| `pipeline::stage_of` | a job role enters the first stage | and `security` |

The hook's verb rule is new: `drover security …` from a lane is `ORCHESTRATOR_ONLY` unless the lane's role is
`security`, beside the same rule for `drover triage …`.

## A candidate finding

The same three questions in rev and in the scan. Only the last step differs.

```mermaid
stateDiagram-v2
    [*] --> candidate
    candidate --> dropped: outside input cannot reach it
    candidate --> reachable: it can
    reachable --> dropped: reaching it gains nothing
    reachable --> proven: a run at this head shows the exploit
    reachable --> unproven: no run shows it
    proven --> blocking: rev writes a blocking security finding with its run proof
    unproven --> followup: rev writes a security follow-up
    proven --> filed: the scan lane files it
    unproven --> dropped: the scan lane drops it
    blocking --> [*]
    followup --> [*]
    filed --> [*]
    dropped --> [*]
```

`drover verdict` guards the edge into `blocking`, and `drover security file` the edge into `filed`: both refuse
`NO_PROOF` without a well-formed run proof.

## A scan

```mermaid
stateDiagram-v2
    [*] --> off
    off --> due: the fleet sets every, or the job is run by hand
    due --> skipped: the last scan issue is open, or today's title exists
    due --> scanning: scan issue filed, security lane started
    scanning --> scanning: security file (filed, already open, or NO_PROOF)
    scanning --> closed: done --no-change with the counts
    scanning --> nudged: the turn ends with no done
    nudged --> closed: done after the one prompt
    skipped --> [*]
    closed --> [*]
```

Nothing here is new machinery: `due`, `skipped`, `nudged` and `closed` are the job engine's and drive's steps for
any job with an `empty` line.

## A finding's issue

```mermaid
stateDiagram-v2
    [*] --> open: security-filed, queued on top with the repro mark
    open --> open: a later scan proves it again (nothing filed)
    open --> merged: impl, rev and the gates, as any `--repro` bug
    merged --> [*]
    merged --> open: a later scan proves it again (a new issue, same title)
```

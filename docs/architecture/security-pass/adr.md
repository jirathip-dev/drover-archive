# ADR: security-pass: a security check in rev, and a scheduled deep scan (#2164)

## Summary

Decision: a fleet lists its sensitive files in `sensitive_paths` (empty by default); a PR touching one gets a security
section in rev's brief. A `[security]` finding blocks only with a run that shows the exploit. A `security` job, off by
default, starts a read-only lane that files each proven finding as its own issue, never one that is already open.
Slices: the key and its docs; rev's brief section; the proof rule in `drover verdict`; the `security` role, job and file verb.
Open questions: on a public repo a filed finding is a public issue with a working exploit: refuse to file there (recommended)?

## The question

Rev checks the acceptance criteria and the hard rules. Nothing asks it to look for security holes, and nothing
scans the code that is already merged. The owner decided to build both: a security check in rev for PRs that touch
sensitive files, and a scheduled deep scan. A security finding blocks a merge only with a `Proof: run` that shows
it can be reached and exploited; anything else is a follow-up tagged `[security]`.

Six choices are left to this ADR:

1. the default of `sensitive_paths`;
2. how rev's brief gets the security section;
3. where the `[security]` proof rule lives in the verdict gate;
4. the role that runs the scan;
5. how often the scan runs;
6. how a scan avoids filing a finding that is already open.

The aim behind all six is low noise: a finding nobody can reach is dropped, and a finding that blocks or is filed
always carries the command that shows the exploit.

## Options

### 1. The default of `sensitive_paths`

| | Option | Why not, or why |
|---|---|---|
| A | **Empty: a fleet with no list has no security section** | Chosen. It is how `ui_paths` and the serial groups work. An upgrade changes no fleet's reviews until its owner writes the list |
| B | A built-in list of guesses (`**/auth/**`, `**/*secret*`, `**/*token*`, …) | The guesses miss this repo's real files (the lane hook, the run cards, the host calls) and hit unrelated ones in others. A wrong list is noise, which is what this design avoids |
| C | A built-in list the fleet's list is added to | B's noise, plus a fleet cannot remove an entry without a second key |

### 2. How rev's brief gets the section

| | Option | Why not, or why |
|---|---|---|
| A | A paragraph in `roles/rev.md`, read by every rev | Every review of every PR then hunts for holes. The owner decided on sensitive PRs only |
| B | **A section drover adds to rev's brief at spawn, when the diff at that head matches the list** | Chosen. Rev's brief is already built per head and already reads the diff there (`integration_view`). One pure function decides; one golden brief shows it |
| C | A second review lane or a new check stage (like verify) | A second lane on every sensitive PR doubles its review cost, and a new stage needs flow rows, a status and its own stuck rule. Rev already has the diff open |

### 3. Where the proof rule lives

| | Option | Why not, or why |
|---|---|---|
| A | **In the gate, for every PR: `security` joins `BLOCKING`, and a list of run-only kinds makes its blocker need `Proof: run`** | Chosen. The rule is about the finding, not about the PR's files: a proven hole in any file should block. The gate needs no diff |
| B | The same, but only when the PR touches `sensitive_paths` | The gate would read the diff inside `verdict`, a function over its size limit that may only shrink. And a proven exploit outside the list would be refused as `OUT_OF_SCOPE` |
| C | Only a line in the brief | A rule nothing checks. A `Proof: spec` security blocker would stop a merge on an argument |

### 4. The role that runs the scan

| | Option | Why not, or why |
|---|---|---|
| A | The `rev` role | A rev lane reviews a PR at a head and ends with a verdict. A scan has no PR and no verdict |
| B | The `triage` role | Its prompt and verbs are about issues and the follow-up digest. A scan in it is a second job inside one prompt |
| C | **A new `security` role** | Chosen. Read-only like triage, with its own prompt. With no `[fleet.<n>.role.security]` it runs on impl's harness, as every job role does; a fleet points it at rev's model with that table, so the scanner is not the model that wrote the code |

### 5. How often

| | Option | Why not, or why |
|---|---|---|
| A | **Built in as `off`** | Chosen. A deep scan is one long lane run on every fleet, each time: that is spend, and spend is the owner's call per fleet. `prune` and `integration` are built in as off too |
| B | Built in as `7d` | Every fleet starts paying on upgrade, and a fleet with a public tracker starts filing (see the open question) |

The rollout turns it on weekly for this repo.

### 6. No second issue for an open finding

| | Option | Why not, or why |
|---|---|---|
| A | An `{item}` job: its check prints one JSON line per finding, the job files one issue per item | An item comes from a check, and a check is a shell command that runs inside `tick`. A scan needs an agent, an agent needs a lane, and a lane needs an issue. A check cannot be the scan |
| B | The lane files with `drover issue new` and looks for duplicates itself | Nothing checks the proof or the duplicate. The model names the same hole differently each week |
| C | **The lane files through one verb. The title is built from a fixed class and the file's path. The verb skips a finding whose issue is still open** | Chosen. The same hole gets the same title every scan, so the comparison is exact. The proof check and the duplicate check are in code |

This differs from the issue text in one point: the job's own title is the scan issue's, and a finding's title
carries the item. The outcome the issue asks for is kept: one issue per confirmed finding, none when nothing is
confirmed, no duplicate of an open one.

## Decision

### `sensitive_paths`

A per-fleet list of repo-relative globs, `**`, `*` and `?` as in `ui_paths`. It is its own type, checked when
fleet.toml loads: an empty entry, a leading `/`, a `..` part, a backslash or a control character is a load error
that names the entry. Empty is the default and means the fleet has no security section.

### Rev's section

At each rev spawn (the review stage, not verify), drover lists the files the PR changes against the integration
branch and matches them with the list. With a match, the brief carries `## Security check` (`roles/brief-security-rev.md`)
naming the matched files. With none, the brief is today's. The section tells rev to:

- look for flaws in the changed code that can be reached and exploited;
- answer three questions before writing a candidate up: can outside input reach it, can it be exploited, what is
  the impact; drop what cannot be reached;
- write a proven one as `- blocking [security]` with `Proof: run`, and any other as `- follow-up [security]`;
- run a proof only against its own worktree's build or a server it started on `$DROVER_PORT`.

`roles/rev.md` gets the blocking rule itself, since it holds for every PR.

### The proof rule

`security` is the ninth blocking kind. A blocker of a run-only kind (a list with one entry, `security`) needs a
`Proof: run` with a fenced command and a fenced, non-empty output. `Proof: spec` and a screenshot in place of the
output are refused `NO_PROOF`, and the text names the finding and says to make it a `- follow-up [security]`.

The gate checks the form, as for every proof today. Whether the output shows a real exploit is the impl lane's
pushback and the next reviewer's call.

### The scan

`roles/jobs/security.toml`: `every = "off"`, no check, the title `security scan: {fleet} {date}`, the role
`security`, `empty = "nothing confirmed"`. A run (by `tick` when a fleet sets `every`, or `drover job <fleet> security`)
files the scan issue and starts the lane, like `triage`.

The `security` lane is read-only: the hook treats it like a reviewer (no edit, no commit, no push). Its brief names
the fleet's `sensitive_paths` as where to start. It reads the whole repo on the integration head, follows input
from where it enters (a CLI argument, a route, a file, issue or PR text, hook input), checks each candidate with
the same three questions, and proves it with a run in its own worktree. Then, for each proven one:

`drover security file <fleet> --class <class> --at <path> --finding <file>`

- `<class>` is one of `injection`, `auth-bypass`, `secret-leak`, `path-traversal`, `unsafe-shell`, `missing-guard`, `other`.
- `<path>` is a file tracked on the integration head.
- `<file>` is the write-up: what, the three answers, and a `Proof: run` block. The verb runs the gate's own check
  on it and refuses `NO_PROOF` when the proof is missing or malformed.
- The title is `security: <class> in <path>`. When an issue filed for the same class and path is still open, the
  verb says so and files nothing (exit 0: running it twice does what running it once did).
- Else it files the issue, queues it on top with the `repro` mark, and logs `security-filed` on the scan issue with
  its undo.

A candidate the lane could not prove is dropped. The lane ends with
`drover done --no-change "<n> confirmed, <m> dropped" <fleet> <scan issue>`; drover closes the scan issue with that
line and the list of what was filed. A finding's issue is a normal bug from there: an impl lane, whose first commit
is the failing test made from the proof.

Only a `security` lane, an orchestrator or the owner may run `drover security file`; any other lane is
`ORCHESTRATOR_ONLY`.

## Consequences

- Fleets with no `sensitive_paths` and no `every` see one change: `security` is a blocking kind for their rev too,
  with the run-only proof.
- A rev lane now runs exploit proofs. The section limits them to its own worktree and its own server. The hook's
  existing refusals (containers, broad kills, pushes) still apply.
- An unproven security suspicion on a PR is a `follow-up [security]` line. It lands in the follow-up digest on the
  merge, where triage may promote it: `security` is already a bug tag.
- The three answers (reach, exploit, impact) are asked for in prose. Only the run proof is checked by code.
- "Open" means not done in drover's event log, as for a job's item today. A finding's issue the owner closes by
  hand without a merge still counts as open, so a scan does not file it again. To have it filed again, the owner
  runs the scan after reopening and merging, or files it by hand.
- Two holes of one class in one file share a title. The second is skipped while the first is open; the lane's
  prompt says to put both in the one write-up.
- A new role is not one line: six places in core name the job roles (`lesson`, `triage`, `deps`, `prune`), and
  `security` joins each ([boundaries.md](boundaries.md) lists them). This ADR does not merge those lists.
- `cli.rs` and its `dispatch` are over their size limit and may only shrink. The new verb's arguments live in
  `security.rs`; the two lines it adds to `cli.rs` are paid for by moving as many out, in the same PR.
- `spawn.rs` is 36 lines under its limit. The section's text and matching live in `security.rs`; `spawn.rs` gets
  the call, one prompt arm and one brief arm.

### The open question: public repos

On a fleet whose repo is public, `drover security file` would put a working exploit in a public issue before the
fix exists. Recommended: the verb refuses there (`PUBLIC_FINDING`, using the `public` check the leak guard has),
and `docs/config/jobs.md` says the job is for private trackers. The lane then ends with its count and the owner
reads the write-ups in the lane's pane. A private channel for public repos is a later issue.

Rev's side needs no such rule: a verdict's findings stay in drover's log; the PR gets only PASS or FAIL. A `follow-up [security]` line
does reach a public digest issue on the merge; it is unproven by definition, and this ADR leaves it as it is.

## Slices

One PR, four pieces in this order. Each is green alone.

| | Piece | Files | Proof |
|---|---|---|---|
| S1 | `sensitive_paths`: the type, the fleet key, its docs | `security.rs` (new), `config.rs` (the field), `fleet.example.d/30-fleet-drover.toml`, `docs/config/sensitive-paths.md` (new) | a config with the key loads and matches; a bad entry shows in `config_invalid.rs` |
| S2 | Rev's section | `roles/brief-security-rev.md` (new), `security.rs`, `spawn.rs` (`integration_view`), `roles/rev.md` | `brief_golden.rs`: a new `rev-security` golden for a touching diff, and the `rev` golden (not touching) has no `## Security check` |
| S3 | The proof rule | `gate.rs` (`BLOCKING`, the run-only list, `unproven`, `no_proof`), `roles/brief-rev.md`, `roles/usage/30-refusals/NO_PROOF.md` and `OUT_OF_SCOPE.md` | `proof.rs`: `blocking [security]` with `Proof: run` is recorded; with `Proof: spec` and with a screenshot it is `NO_PROOF`, named |
| S4 | The role, the job, the verb | `roles/security.md`, `roles/brief-security.md`, `roles/jobs/security.toml` (all new), `security.rs`, `spawn.rs`, `hook.rs`, `pipeline.rs`, `cli.rs`, `roles/usage/38-security.md` (new), `roles/usage/34-jobs.md`, `docs/config/jobs.md` | `jobs.rs`: `drover job <fleet>` lists `security off`, a run by hand files the scan issue and starts the role. A new `security.rs` test: file once, file again (nothing filed), no proof (`NO_PROOF`), another lane (`ORCHESTRATOR_ONLY`) |

Then `just gen` for the brief goldens and `fleet.example.toml`.

## Rollout

The PR body's `## Rollout` section carries these lines. They go in the `drover` fleet only; no other fleet needs a
line, since both parts are off until set.

```toml
[fleet.drover]
sensitive_paths = [
    "crates/core/src/hook.rs",
    "crates/core/src/hook/**",
    "crates/core/src/acp/**",
    "crates/core/src/secret.rs",
    "crates/core/src/accounts.rs",
    "crates/core/src/devices.rs",
    "crates/core/src/sandbox.rs",
    "crates/core/src/hygiene.rs",
    "crates/core/src/card.rs",
    "crates/core/src/runner.rs",
    "crates/core/src/host.rs",
    "crates/core/src/hosts.rs",
    "crates/core/src/hosts/**",
    "crates/core/src/shed.rs",
    "crates/core/src/outbox.rs",
    "crates/core/src/webhook.rs",
    "crates/core/src/webpush.rs",
    "crates/server/src/**",
    "crates/sys/**",
]

[fleet.drover.job.security]
every = "7d"
```

The list covers the lane hook and shed's judge, secrets and accounts, device pairing, the sandbox, the leak check,
run cards and the process runner, the host calls, the webhook and push, every web route and the one crate with
`unsafe`. The impl lane checks each entry still names a file on its head.

Optional, the owner's choice: a `[fleet.drover.role.security]` table that copies `[fleet.drover.role.rev]`'s
harness, model and effort lines, so the scan runs on rev's model. Without it the scan runs on impl's.

## `.drover/arch.toml`

No hot file is converted here. Every new file goes into a folder that is already collected (`roles/jobs/`,
`docs/config/`) or is new on its own (`roles/usage/38-security.md`, `security.rs`). The one line the impl lane
adds, in the PR that adds the golden, is in the `generated` list:

```toml
generated = [
    # … the existing entries …
    "crates/cli/tests/golden/briefs/rev-security.md",
]
```

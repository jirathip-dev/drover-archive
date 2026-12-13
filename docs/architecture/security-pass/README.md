# security-pass: a security check in rev, and a scheduled deep scan (#2164)

## Summary

Decision: a fleet lists its sensitive files in `sensitive_paths` (empty by default); a PR touching one gets a security
section in rev's brief. A `[security]` finding blocks only with a run that shows the exploit. A `security` job, off by
default, starts a read-only lane that files each proven finding as its own issue, never one that is already open.
Slices: the key and its docs; rev's brief section; the proof rule in `drover verdict`; the `security` role, job and file verb.
Open questions: on a public repo a filed finding is a public issue with a working exploit: refuse to file there (recommended)?

Read on staging `9c4057d509`. No product code here.

| File | What |
|---|---|
| this page | how the callers read, the design on one screen, what changes for the owner |
| [adr.md](adr.md) | the question, the options for each of the six choices, the decision, the consequences, the slices, the rollout lines, the `arch.toml` line |
| [shapes.md](shapes.md) | the types, the job entry, the event, the refusals |
| [boundaries.md](boundaries.md) | which module may call which, every place that names the new role, the statecharts |

## The callers, sketched first

### The owner: fleet.toml

```toml
[fleet.drover]
sensitive_paths = ["crates/core/src/hook.rs", "crates/core/src/hook/**", "crates/server/src/**"]

[fleet.drover.job.security]
every = "7d"                        # built in as "off"
```

No list: rev works as today. No `every`: the scan runs only by hand, with `drover job drover security`.

### Rev: the brief, only when the diff touches the list

```markdown
## Security check

This PR changes sensitive files: `crates/core/src/hook.rs`, `crates/server/src/serve/v1.rs`.

Look for flaws in the changed code that can be reached and exploited: injection, auth bypass, a secret leak,
path traversal, unsafe shell, a missing guard check. Before you write a candidate up, answer three questions:
can outside input reach it, can that input exploit it, what does the attacker gain. Drop a candidate that
cannot be reached.

- Proven: `- blocking [security] file:line: what`, with a `Proof: run` block under it: the command, then its
  output showing the exploit work at this head. `Proof: spec` is refused for `[security]`.
- Not proven: `- follow-up [security] file:line: what`, with your three answers. It never blocks.
- Run a proof only against this worktree's own build, or a server you started on `$DROVER_PORT`: never the
  live `drover serve`, another host or a real secret.
```

### Rev: verdict.md

````markdown
FAIL

- blocking [security] crates/server/src/serve/tails.rs:41: `name` reaches `read_to_string` unchecked, so `../` reads any file
Proof: run
```
curl -s "localhost:$DROVER_PORT/api/v1/tail?name=../../../etc/hosts" | head -2
```
```
##
# Host Database
```

- follow-up [security] crates/core/src/card.rs:88: the card's sha is compared after trimming; could not make two commands collide
````

`drover verdict` takes this FAIL. With `Proof: spec` under the first finding, or a screenshot in place of the
output, it refuses `NO_PROOF` and names the finding. On the merge, the follow-up goes to the digest like any other.

### The scan lane: one verb

```sh
drover security file drover --class path-traversal --at crates/server/src/serve/tails.rs --finding "$DROVER_SCRATCH_TARGET/f1.md"
# filed drover#2431: security: path-traversal in crates/server/src/serve/tails.rs (queued on top, repro)

drover security file drover --class path-traversal --at crates/server/src/serve/tails.rs --finding "$DROVER_SCRATCH_TARGET/f1.md"
# drover#2431 is open for path-traversal in crates/server/src/serve/tails.rs: nothing filed

drover security file drover --class unsafe-shell --at crates/core/src/card.rs --finding "$DROVER_SCRATCH_TARGET/f2.md"
# REFUSED NO_PROOF: f2.md (run proof has no output): prove it with a run, or drop it

drover done --no-change "1 confirmed, 4 dropped" drover 2430
# closed drover#2430: 1 confirmed, 4 dropped
#  - filed #2431 security: path-traversal in … · undo: `drover issue close drover 2431`
```

### Core: how the code reads

```rust
// spawn.rs, integration_view, a rev lane's review stage only
let files = diff_names(r, &wt, int);
let note = join(changed, crate::security::section(&f.sensitive_paths, &files));

// gate.rs, no_proof
let need = if RUN_ONLY.contains(&kind) { Need::Run } else { Need::Any };
unproven(&lines, need)

// security.rs, the verb
let finding = Finding::read(class, at, file)?;          // NO_PROOF unless gate::unproven(.., Need::Run) is None
if let Some(n) = open(&events, fleet, &finding) { return said(out, n) }
let n = file_issue(ctx, cfg, r, fleet, &finding)?;      // hygiene::file, queue add top + repro, `security-filed`
```

## The design on one screen

1. **`sensitive_paths`** is a list of repo-relative globs on the fleet, checked when fleet.toml loads. The
   default is empty: no built-in list.
2. **Rev's brief** gets the section above when the PR's changed files match the list. It is computed at each
   rev spawn, from the diff at that head, where rev's brief already reads the diff.
3. **The proof rule** is in the verdict gate for every PR, sensitive or not: `security` is a blocking kind, and
   its blocker needs `Proof: run` with a fenced command and a fenced output. The gate checks the form. Whether
   the run shows a real exploit is the next round's call, as for every proof today.
4. **The scan** is one job entry, `roles/jobs/security.toml`, off by default. A run files one scan issue and
   starts a `security` lane on it: read-only like triage, on impl's harness unless the fleet sets
   `[fleet.<n>.role.security]`.
5. **A finding** is filed by the lane with `drover security file`. Its title is built from a fixed class and the
   file's path, so the same hole gets the same title next week. The verb skips a finding whose issue is still
   open and refuses one without a run proof: the same check the verdict gate uses.
6. **Nothing confirmed**: no finding issue. The scan issue closes with one line.

## What changes for the owner

- Two new things to set per fleet: `sensitive_paths`, and `[fleet.<n>.job.security] every`. Both are off until set.
- A rev FAIL can now name a `[security]` blocker. It always comes with the command that shows the exploit.
- A scan that finds something puts `security: <class> in <path>` issues on top of the queue, marked `--repro`:
  the fix starts with a failing test made from the proof.
- A scan spends one long lane run each time. Weekly on this repo is the rollout's suggestion, not a default.

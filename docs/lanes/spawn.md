# Spawn

`drover spawn` refuses before creating anything:

- `HOST_BUSY`: memory pressure critical, CPU idle under `min_cpu_idle` (#2314: the host's CPU ticks over
  `cpu_window_minutes`, drover's own drive, kick, housekeep and serve counted idle;
  #1780: macOS's load average counts waiting threads, so it is no gate), or pressure warn with a sustained
  swap-out rate (the median of the last 5 samples) over `swapout_rate` (#2072: warn alone admits);
  one spike admits. The reason names the limit that refused. `--force` overrides and logs an `override` event with `by` (`owner` or `orchestrator-<id>`);
  only the owner and orchestrators pass it, the lane hook refuses it in any other lane (#908).
  A `[hosts.<n>]` may set its own `min_cpu_idle`, `min_free_mem_gb` and `swapout_rate` over `[limits]`; `drover doctor`
  shows a `limits <name>` row per host with its last values against its limits.
- `MEM_LOW`: free + inactive memory under `[limits] min_free_mem_gb` (default 2 GB); a lane needs about 0.5–1.5 GB.
- `DISK_LOW`: free disk on `/` under `[limits] min_free_gb` (default 10 GB). `drover clean --yes`
  frees the build folders (`target/`, `node_modules/`, `.next/`, `dist/`) of merged or closed lanes,
  even kept ones (never a live lane's, never one git tracks), and reports the bytes freed (approximate: a
  hard-linked file counts once per link).
- `DISK_BUDGET`: worktrees over `[limits] worktree_budget_gb` (default 25 GB) by drive's last walk, after it freed the idlest
  lanes' build folders. A lane's build folders also go at its verdict (reviewer) or PASS (builder).
- `drover reclaim` (#361) lists, per worktree idle 7 days, the build folders that would go (`target/`, `node_modules/`,
  `.next/`, `dist/`, `.cache/` and the fleet's `build_dirs`, only git-ignored ones) and their sizes, then asks; `--apply`
  skips the question. Idle means no live lane, no process with its cwd there, HEAD not moved and no changed or
  untracked file modified in 7 days. Sources, branches and worktree registrations stay. Sizes are logical: an
  APFS-cloned folder shares blocks, so freeing it may save less. A verdict frees its reviewer's scratch folder.
- #2911: a fleet paused longer than `[limits] paused_reclaim_days` (default 7, `0` off; since its last `pause`, else the
  worktree's mtime) has the same build folders of its lanes freed by housekeeping's `budget` chore, a busy lane's kept;
  worktrees, branches and issue state stay for `drover resume`, and each run that frees any logs `paused-reclaim`.
- `LANE_LIVE`: a live agent is in the worktree, or the log has an unfinished lane whose terminal is still up. A logged lane whose terminal is gone from the host it started on is a failed start (#2228): the spawn replaces it, logs `supersede` and counts it in the start count, with no card.
- `WORKTREE_DIRTY`: unpushed or uncommitted work from no known lane.
- `SERIAL_BUSY`, `CAP`, `MCP_FORBIDDEN`, `MERGED`: see `drover help --agent`.

A fleet's `env` table is exported into every lane's shell. #630: every lane gets its own Cargo build folder,
`CARGO_TARGET_DIR=<root>/.build/<agent>` under its workspace root (docs/hosts.md). #2506: at spawn it is cloned
copy-on-write (`cp -c`, `--reflink=always`) by `warm::clone_into` from the fleet's newest idle CI slot's
`co/target` (docs/pipeline.md), under the slot's lock and without rustc's `incremental` folders; then every tracked
file of the worktree is made newer than the clone, so cargo rebuilds what the lane's tree changed. It logs
`build-cloned {dirs, from, secs, errors}` with the slot as `from`. No idle slot (none yet, or each held by a run):
nothing is cloned and the folder starts empty; a sibling lane's folder is never a source, and a lane on a `[hosts]`
machine clones nothing. A filesystem without reflinks skips with the error in `build-cloned.errors`, never a full
copy. A `CARGO_TARGET_DIR` in a fleet's `env` or `shared_cache` does not load: a build folder two checkouts share
gives one the other's build (#2337). Over `[limits] build_budget_gb` (default 20), drive's pass removes the
build folders' profiles (`<agent>/debug`, ...), oldest first, whose `.cargo-lock` no cargo holds, never one
building nor a live lane's (and in `reclaim`). A host short
of disk (`DISK_LOW`) first loses every such profile, then its disk is read again. #536: each lane also gets a private scratch
dir, `DROVER_SCRATCH_TARGET=<root>/.build/.scratch/<agent>`, for second builds and checkouts (base, staging, head);
the hook refuses a `CARGO_TARGET_DIR` or `--target-dir` outside `<root>/.build` (`REFUSED SCRATCH_TARGET`). Scratch dirs
count toward `build_budget_gb` (oldest go first); drive deletes a lane's once it ended. #651: a scratch dir stays only
while its agent is working, or its agent still runs in shed and it is an open issue's latest lane of its role or no spawn names it yet;
a lane no longer running in shed counts as finished, verdict or not (#1215), so its build folder goes too.
Under `min_free_gb` every non-working lane's goes, largest first; each removal is logged with host, size and reason. `drover clean` lists the Cargo folders lanes left in `[limits] stray_roots`
(`/tmp`, `$TMPDIR`) untouched a day, and with `--yes` removes them and each removed worktree's Claude temp dir. Node fleets: pnpm's store is
already shared; for npm set `npm_config_cache`. #1641: `cache_size = "50G"` in this host's `[hosts.<name>]` entry
gives each lane started here `RUSTC_WRAPPER=sccache`, `SCCACHE_DIR=<root>/.cache/sccache`,
`SCCACHE_CACHE_SIZE=<cache_size>` and `npm_config_store_dir=<root>/.cache/pnpm`, and (#2505) each CI part run on
this host the same four at its first root, so the host's lanes and CI parts build each dependency once; a lane's own
crates stay in its `.build/<agent>`, a part's in its working copy. A part sent to a build machine gets none; a cold
start and a release (a chain with `secrets` or `approve`) get `RUSTC_WRAPPER` empty and none of the others. The host
setup recipe installs sccache; unset, no lane or part gets them. The tools trim themselves: `reclaim`, `clean` and
doctor print `shared cache <dir>: <GB> (kept)` and never delete it; doctor prints `! sccache` when the running server
serves another folder, with the fix `sccache --stop-server`. A fleet's `env` or `shared_cache` key of the same name wins. `clone_build = ["target"]` (or `["node_modules"]`) clones, by the same `warm::clone_into`, each listed
folder of the local checkout into a new lane (never a reopened one) when its lockfile matches: `Cargo.lock`
for `target`, `package-lock.json` and `pnpm-lock.yaml` for `node_modules`; other names are logged and skipped.
It runs beside the kick once the lane has started, never over a folder the lane already has, and logs
`build-cloned {dirs, secs, errors}`. With no clone available (another volume; Linux without reflinks) it skips
and logs the error, never a full copy. The worktree budget and Host disk row count blocks used (`du -k`), not
apparent size. `clone_node_modules` is retired: a fleet.toml that still sets it fails to load naming
it; write `clone_build = ["node_modules"]`.

#1478: a Swift fleet sets `swift_build = true` in `[fleet.<n>]` (off by default: other fleets get no Swift folders and no
new env). Each of its lanes then also gets `DROVER_DERIVED_DATA=<root>/.build/<agent>/xcode` and
`DROVER_SWIFT_SCRATCH=<root>/.build/<agent>/swiftpm`, and its brief tells it to build with
`xcodebuild -derivedDataPath "$DROVER_DERIVED_DATA"` and `swift build --scratch-path "$DROVER_SWIFT_SCRATCH"`.
Both sit in the lane's own build folder; the spawn clones the idle slot's `xcode` and `swiftpm` into them
(`build-cloned` lists them; no idle slot, nothing is cloned), `build_budget_gb` trims them oldest first and the sweep
removes them with the lane's. A folder is never trimmed while xcodebuild holds its build database
(`Build/Intermediates.noindex/XCBuildData/build.db`) or SwiftPM its `.lock`; on a `[hosts]` machine `lsof` tells.
The hook refuses a `-derivedDataPath` or `--scratch-path` outside `<root>/.build` (`REFUSED SCRATCH_TARGET`).

#630: a repo's optional `.drover/worktree-include` lists ignored files (one path per line, `#` comments), such as
local env templates or tool config, that each new lane's worktree gets copied from the main checkout when missing.
Never secrets: those stay in `secret:` env. `drover status`, the lane sheet and `/api/v1/lanes` (its `unsaved` list:
`root`, `dirty`, `unpushed` per lane) show each lane's unsaved work, `+<uncommitted files> ⇡<unpushed commits>`, before a kill, supersede
or eject.

Every lane gets `DROVER_PORT` (#187): a stable hash of `<fleet>/<branch>` into the fleet's `port_range`
(default `"41000-41999"`), the next free one if a lane of an open issue already holds it; the spawn event
logs it and the Lanes tab shows it (`:41234`). Lanes start dev servers on it, never a fixed port; `env`
values expand it: `[fleet.web.env] PORT = "$DROVER_PORT"`. `scripts/ui-audit.sh` serves on it when set.

`sandbox = "srt"` in `[fleet.<n>]` (#782, a spike, off by default) starts the lane's agent as `srt --settings <worktree>.srt.json <harness …>`:
spawn writes those rules (worktree, build and its own temp writable; `~` read-denied but toolchains, its repo and the agent's own
folders; the secrets folder denied; network through srt's proxy to an allowlist). Profile, proofs and numbers: docs/spikes/lane-sandbox.md.

`drover stop <agent>` cancels the lane's ACP turn with `shed cancel` (logs `stop`). `drover kill <agent>` prints what is lost
(state, unpushed commits, dirty files, open PR); with `--yes` it commits dirty files as `wip: kill
snapshot`, pushes the branch to `wip/<agent>-<yyyymmdd-hhmm>` (never main/staging, never force;
refused `SECRET_IN_WIP` when the diff has a secret-looking value), closes the pane and logs
`lane-killed`. The worktree stays; a killed impl goes back
to `queued` (or `fix(n)`), a killed review to the state before it, both re-spawnable.
#646: every wip snapshot (kill, supersede, clean's auto-save, a cloud stop) stages tracked changes and new source
files only. It always skips `target*/`, `node_modules/` and `.lane-logs/` (whatever `.gitignore` says), #1367: an untracked
`*.log` (lane scratch: it neither counts as dirty nor is refused `SECRET_IN_WIP`; it stays in the worktree), any file over
5 MB, and the largest files once the snapshot passes 50 MB. #2330: the secret scan skips minified files (`*.min.js`, `*.min.css`, or any added line over
2000 chars), and `clean` clears a stale git lock first as a respawn does (#2065), logging `stale-lock-cleared`. The skipped files are listed on the kill output and in
the wip commit message, never committed. `drover wip prune <fleet> --dry-run` lists origin's `wip/*` branches
(#2330: a `forge = "local"` fleet's in its `forge_path` bare repo, never GitHub's)
with the size each adds over the integration branch, its issue's state and whether it carries build output, after
the counts per issue. Without `--dry-run` (the owner's, through a run card) it deletes on origin every one of a merged or
closed issue (#2358), after a `git bundle` of them per issue in `~/backups/branches/<fleet>/<n>.bundle`; an open issue's
stay. `drover merge` and `drover triage` `close` do the same for their issue, its branch included (never main, staging or
the integration branch); a failed delete logs `branch-delete-failed` and never fails them. `drover clean` lists the same, and deletes them with `--yes`: a branch delete, never a history rewrite or force-push. #2246: it also
deletes each fleet clone's local branch named like a lane (`issue-N`, a check's `<role>-N-rK`, a stage's `<role>-N`, the issue's own branch) with no
worktree whose issue is merged or closed, after a `--prune` fetch (a `forge = "local"` branch deleted at merge counts as gone); commits under no remote
ref and no reviewed head go to `wip/` first; one line per clone, `--verbose` lists each branch. A drover-made clone (a lane's first
use of a host) takes the integration branch only, and its later fetches skip `wip/*`. drover itself never comes from
a clone: a host installs a signed release ([A manual install](../releases/manual.md)) and `self-update`
keeps it current.
`drover clean <fleet> --lane <agent>` applies `clean`'s safety to one lane and refuses
`UNSAFE_CLEAN` with the reason. #605: a merged or closed issue's lane whose agent is not `working` for
`[limits] idle_merged_minutes` (default 15) has its pane closed by `clean` (and so by drive's pass) the `kill --yes`
way, logged `lane-closed` with `why: merged-idle`, then its worktree removed; the dry run says `would close`. A
`SECRET_IN_WIP` or failed snapshot keeps the pane, one `lane-kept-dirty`, never retried; drive's own restart
refused `SECRET_IN_WIP` is one owner card naming the file and line. A working agent, an open
issue's lane, an orchestrator or any other agent in the folder stays `keep …: live agent`.

`--supersede` kills the old agent and logs it. `drover adopt` records a lane by hand.

Harness: `claude` runs Claude Code as an ACP session with the synced profile folder (#1726: the only one).
#1859: a lane's always-on text is one line (its role, agent, issue and fleet, the hard nos and "read the drover
skill"), atop its brief and as the profile's `CLAUDE.local.md`; its role prompt (with the role's `prompt` file) and the
usage doc are its drover skill, `drover help --skill --fleet <fleet> --role <role>`. The rules and docs lines stay in
the brief.
`drover set <fleet> <role> --harness <name>` switches one role.

#2571: every lane brief lists the repo's `.agents/skills/<name>/SKILL.md` skills under "Your skills", one line each
(name and description, never a body), read with `shed skill read <name>`; a `SKILL.md` without front matter or over
shed's limits is named there as skipped and never fails the spawn. No folder, or an empty one, adds nothing. #3020: every lane brief carries the repo's
`.agents/instructions.md` whole under "Repo instructions" (impl, update and design read it in the worktree; rev and
verify at the integration head, so a PR cannot rewrite its reviewer's instructions); drover never pastes `AGENTS.md`.
#2913: a `SKILL.md` may scope itself with optional `roles:` (role or family names) and `paths:` (repo-relative globs)
front matter lists. A lane gets only the skills whose `roles:` names its role or family (none: every role). When the
PR has a diff (`git diff --name-only origin/<integration>...HEAD`: rev, verify, a fix-round impl), a path-scoped skill
whose `paths:` match no changed file is left out and one that matches is listed first, marked "read before
proceeding"; with no diff yet (a first impl round) each is listed with its `(paths: …)` hint. Bad `roles:`/`paths:`
is named as skipped, like any refused skill.

### The agent-doc contract (#2913)

Every fleet repo keeps its agent docs in four files, each with one job and a check:

- `.agents/instructions.md` (≤ 40 lines, `drover skill-check`): repo-wide only: a 2–3 line overview and layout, the
  core check and test commands, pointers to `.drover/rules.md`, `.drover/docs.md` and the skills (`shed skill ls`).
  No subsystem runbooks, app inventories or hand-kept skill lists. Pasted into every brief (#3020).
- `.drover/rules.md` (≤ 30 lines, `drover lesson-check`): the enforced "don't X" lines, each naming its enforcer.
- `.drover/docs.md`: the map of docs an agent may trust.
- `.agents/skills/<name>/SKILL.md` (≤ 150 lines, `drover skill-check`): on-demand runbooks, read with
  `shed skill read`; longer detail goes in files beside it (`examples/`), which the cap does not count; optional
  `roles:`/`paths:` scoping. A skill retires on proven drift, dead paths or promotion to a CI check, never by date.

`drover skill-check` (CI, at the repo root, no fleet config) exits 1 on a skill shed-skills refuses, a `SKILL.md`
over 150 lines, bad `roles:`/`paths:`, or `.agents/instructions.md` over 40 lines (none is fine). A `SKILL.md` already
over the cap is listed in `.drover/skill-baseline.toml` (`<skill> = <lines>`): it may not grow past its entry, and the
entry is dropped once the file is within 150 lines (a stale entry fails too).

`drover doctor` prints `! instructions <fleet> — legacy (AGENTS.md, CLAUDE.md; no .agents/instructions.md on <branch>)`
for each fleet whose integration head (the forge's branch, or `origin/<branch>` in its clone) still has a root
`AGENTS.md` or `CLAUDE.md` and no `.agents/instructions.md` (#3247), until that repo's move PR lands. #3248: the row
ends with when its sessions are sandboxed (`from <date>`, `with no repo text` once past, or not until its move issue
is filed) and `(remove-by: 2027-01-31)`; the sandbox itself is in docs/runtimes.md.

`drover skill weight` (#3017, the nightly `local/brief-weight` gate) reports, per lane role, the tokens (bytes
/ 4) of the brief it sees: its role prompt, the usage doc, `.drover/rules.md` and the repo instructions
with its skills index (skill bodies, read on demand, are not counted). It exits 1 when a role has no entry in
`.drover/brief-baseline.toml` (`<role> = <tokens>`) or is over 110% of it; a smaller brief is reported, and
`--write-baseline` lowers the entries to today's sizes.

## An existing PR (#2220)

An issue carries on an open PR it did not open itself. At its first impl start, drover lists the open PRs from the
fleet's repo (never a fork) into the integration branch that link the issue (`Closes`, `Fixes` or `Resolves #N` in
the body, or GitHub's linked PRs; a local forge's PRs by their body). One PR by the repo owner or an agent or bot is
adopted at once: its head branch becomes the issue's branch, logged `pr-adopted` with how it was found. One by anyone
else, or two or more, is one owner card ([adopt] [ignore], or one [adopt #N] each) and the start is refused
`ADOPT_ASKED` until it is answered; [ignore] starts the issue on `issue-<n>`. A PR that does not link the issue is
handed over with `drover queue <fleet> add <n> --from-pr <pr>` (`queue set <n> from-pr <pr|off>` changes or drops it);
both refuse a PR into another base (`BASE_MISMATCH`) or from a fork. Every lookup of the issue's PR (gate, `drover pr`,
`wait`, merge, verdict, board, waiting) reads the recorded branch, `issue-<n>` otherwise, and an impl, fix or update
worktree starts at `origin/<branch>` whenever the branch is on the forge, so the lane's pushes fast-forward the PR.

## Draft and validate on a local forge

A regular impl lane starts in draft mode on integration. If Drover fetched
the issue branch or an adopted PR branch, the brief asks the lane to check
that diff against the issue first. An outside author can push the draft to
`issue-N` and hand off its commit and focused test results. The lane owns
the remaining work, including verification of any supplied evidence.

Run focused tests and push changes. From the impl lane, run
`drover turn validate --body-file <file>` with a complete PR body. Drover
opens a PR using the issue title or updates the open PR. Omit the flag to
keep an existing body. A refusal can leave a PR open. Fix the reported
problems and retry in the same session, refreshing evidence after a push.

Validation checks the registered worktree against the pushed head and runs
the normal done and UI gates. Success queues CI and records a done turn
with phase `validate`. Review, fix rounds and landing still run as usual.
Other roles and GitHub fleets keep their existing turn commands.

## Interactive drafts on the local forge

Run these commands on the host. The CLI assumes trusted local access and coordinates with #1627's
scoped access boundary: lanes and orchestrators are refused (`OWNER_ONLY`), remote/MCP access uses
`drover serve keys` (#1627) rather than `--by`, and `--by` labels a local session (disallowing
internal actor names and `mcp-*`). Owner decisions (`approve`, `revise`, `revoke`) are host-owner
only without `--by`.

```sh
drover interactive reserve lib#42 app#17 --by pairing-3 --minutes 240
drover interactive status
drover interactive renew lib#42 app#17 --by pairing-3
```

The reservation takes every idle queued local issue together or none (`NOT_QUEUED`, `RESERVED`,
`INTERACTIVE_BUSY`). Reserved issues are skipped by `drover next`, automatic `drive` starts and
manual `spawn`/`adopt` while keeping their queue order and blockers. Work privately until ready,
push the draft on the issue's adopted branch or `issue-N`, and submit each commit separately
before expiry with its exact full `--head` and `--evidence`.

```sh
drover interactive submit app#17 --by pairing-3 --head "$sha" --evidence "$results"
```

Review holds survive lease expiry. `drover interactive status` (or `list`) shows the evidence,
exact draft commit, live branch head and whether they match. The owner chooses one decision:

```sh
drover interactive approve app#17 --head "$sha"
drover interactive revise app#17 --minutes 240
drover interactive revoke app#17
```

Approval lets the normal impl lane start once queue order and blockers allow it, retiring the
approval once that lane registers. If the branch head changes or disappears after approval, the
start is refused (`DRAFT_CHANGED`) and approval is invalidated (held in `invalidated` until the
owner runs `revise` to re-submit or `revoke`). Release an unsubmitted lease with
`drover interactive release lib#42 --by pairing-3`. Expiry, release and revocation restore normal
scheduling. Approval never skips `drover turn validate`, CI or independent review.

## Cross-repository guidance and dependencies (#3341)

Every `impl` and `rev` lane brief carries a default `## Cross-repository changes`
section: keep reusable producer capabilities upstream and app-specific behavior in
the consumer, link related issues with fleet and issue number, coordinate other
repos through their own lanes, compare the pinned release and exact candidate SHA
on disposable synthetic fixtures in an isolated job or an opted-in
`compat-<producer>` pipeline run (#3331), keep private results private, commit no
candidate overrides, verify publication before updating exact pins and lockfiles
together, and keep each repo's own CI, review and landing gates independent.

A repo may declare an optional `.drover/dependencies.toml` on its integration
branch (`[dependencies.<name>]` with `fleet`, `compatibility` and optional
`ecosystem`). `drover spawn` reads declarations only from each configured fleet's
integration ref (`refs/heads/<integration>` on a local forge, or
`refs/remotes/origin/<integration>` in its local clone) and never executes the
declared compatibility command. A consumer brief lists its declared producers and
compatibility commands; a producer brief lists dependent fleets without exposing
the consumer's private compatibility command. An invalid declaration warns only
its own fleet's brief without failing spawn, and a PR modifying
`.drover/dependencies.toml` is flagged to reviewers like other `.drover/` files.

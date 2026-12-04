# Slice 1: drover without GitHub (Tracker + Forge, local adapters)

Owner decision (2026-12-03): go GitHub-independent now. Built in one hand session, since the fleet can't
see its PRs while the org is flagged. This plan replaces #2234's separate ADR round for the Tracker and Forge
parts. The MCP door and the cooee plugin removal stay in #2234 for later.

Owner decision (2026-12-04, grill 6/6): **GitLab only.** herdsman (and the other hobby repos) drop the GitHub
mirror altogether: GitLab is the one public mirror, the demo moves to GitLab Pages and public packages publish
from GitLab CI. The `gh` adapter stays for fleets still on GitHub; nothing new is built on GitHub.

## Goal (done when)

A fleet with `tracker = "local"` and `forge = "local"` takes one issue all the way: queued → impl → review →
gate → merged, **with `gh` missing from PATH**. GitHub fleets work exactly as today.

## Shape

### 1. Two traits in `crates/core` (new `tracker/` and `forge/` modules)

- **Tracker**: `spec(n)`, `title(n)`, `find_by_title(title)`, `file(title, body, labels) -> n`,
  `amend(n, body)`, `close(n, comment)`, `reopen(n)`, `label(n, labels)`, `list(open|closed)`, `closed(ns)`.
- **Forge**: `pr_for_branch(branch)`, `pr_create(branch, base, title, body)`, `pr_edit_body`, `pr_ready`,
  `diff_names(pr)`, `checks(head) -> rollup`, `rerun(check)`, `set_status(head, context, state, text)`,
  `merge(pr, into)`, `protection(branch)`, `artifact(run, name, dir)`.
- **Slice-1 shortcut:** each method returns the same `serde_json::Value` shape gh gives today (number, title,
  body, state, labels, headRefOid, statusCheckRollup…). Then the 60 call sites change only *who* they call, not
  their logic. Typed structs come later, file by file.
- Picked per fleet from `Fleet`: `fn tracker(&self, r: &dyn Runner) -> Box<dyn Tracker>` (same for forge).

### 2. GitHub adapter (no behaviour change)

`gh.rs`'s functions move behind `GhTracker` / `GhForge`. Every direct `r.run("gh", …)` outside the adapter
goes through a trait method. A test fails the build on any `"gh"` string outside `tracker/gh.rs`, `forge/gh.rs`
(plus doctor/auth). This is the first commit, and it must leave all tests green.

### 3. Local Tracker

- `issues` and `issue_comments` tables in state.db: fleet, number, title, body, state, labels, timestamps.
- Numbers start above the repo's highest GitHub number (a `start` value in config), so `#N` never collides.
- New verbs: `drover issue new <fleet> --title … --body-file …`, `issue show|edit|close|ls`. `drover brief`,
  `amend`, `triage`, jobs and `merge`'s closing comment all go through the trait.
- One import command: `drover issue import <fleet> <n>…` copies drover's cached specs (and `gh issue view`
  where it still works) into the local tracker, for the open queue.

### 4. Local Forge

- **Code:** a bare repo on the main host (default `~/forge/<repo>.git`). Lanes push there (`origin` in their
  worktree). Integration branch and main live there. Remotes elsewhere are mirrors only (section 6).
- **PR = a row in state.db:** branch, base, title, body, head sha, state. Lanes open it with a new
  `drover pr open` (the lane hook refuses `gh` on a local fleet). `turn done`'s PR_BODY check reads the row.
- **Checks = the premerge gate on our hosts, once per head:** after a passed `turn done`, drive runs
  `.gatekeeper/run check` in a heavy slot (`drover hold`) and stores the result as a check row. No Actions,
  no run on every push. `drover pr`/`wait`/`gate` read those rows. Rerun = run it again.
- **Statuses** (`drover/review`, `drover/verify`, `drover/override`) = rows keyed by head sha.
- **Merge** = drover merges the branch into integration in a scratch clone and pushes to the bare repo; the
  `MAIN_TARGET` and gate rules stay. `protection` reports "local: drover-only pushes" (lane hook already blocks
  pushes to main/staging/integration).
- **Other hosts (the Air):** a lane on another host clones and pushes to the bare repo over ssh through the
  tailnet (`forge_url = "ssh://<main-host>/~/forge/<repo>.git"`, the same ssh drover already uses to reach
  that host). Its PR row, checks and statuses are written by drover on the main host (the outbox, as today),
  so the Air needs no new service, only ssh access to the main host's `~/forge/`. The premerge gate may run
  on the lane's host or the main host, like any heavy slot. A test covers a remote-host lane with a fake ssh.
- Forgejo is the **next** adapter (slice 2), behind the same trait; its API is close to GitHub's.
- The check run itself is not Forge's: Forge stores the check rows, Pipelines (4b) runs the `check` pipeline.

### 4b. Pipelines (its own module, apart from Forge; owner decisions 2026-12-04)

- Six parts: Tracker, Threads, Runner, MCP door, Forge, Pipelines. **Forge** = where code and PRs live
  (swappable: github or local). **Pipelines** = what runs on our hosts that is not a lane (checks, releases,
  deploys, nightly/flaky reports); it runs the same whichever forge a fleet uses.
- Rule: gatekeeper judges, drover runs. gatekeeper keeps the engine and the Rust/Node/iOS recipes
  (`.gatekeeper/`, `.gatekeeper/run`, the pin); its binary and pinned tools download from the GitLab mirror,
  each checked against its sha256 (gatekeeper#191).
- Generic, no language in drover: a pipeline is steps; a step is a command, the host tags it needs (mac,
  container), the secrets it gets, the files it keeps, and its trigger (each head, merge, tag, schedule, run
  card). Each repo declares its own in `.drover/pipelines/*.toml`. The default `check` pipeline runs
  `./.gatekeeper/run check` once per head after a passed `turn done`; a repo with no gatekeeper puts any command.
- A step that touches production (Supabase deploy, TestFlight upload) is marked `approve` and waits for the
  owner's run card.
- Moves out of GitHub Actions into repo pipelines: gates.yml, release.yml, testflight.yml,
  supabase-deploy.yml; the flaky and nightly jobs read Pipelines' own run records instead of Actions artifacts.
- Owner decision (grill 5/5): agent-review-release.yml (sendmeter and the client app repo) is retired: drover's rev
  lanes already review. herdsman's sim.yml becomes a nightly pipeline in a heavy slot (baseline metrics.json in
  Pipelines' artifacts; a failing seed files an issue as today). pages.yml becomes a pipeline that builds the
  demo site, runs the leak gate on our host, then publishes to a per-repo target: `git-branch` (pushes the
  finished site to the GitLab mirror's `pages` branch, whose one-job `.gitlab-ci.yml` serves it on GitLab Pages;
  no new token, the demo URL moves from github.io to gitlab.io) now; provider CLIs (Cloudflare, Vercel) only when a repo needs one,
  their token and cost being the owner's call.
- Owner decision (learnings from t326, 2026-12-04): runs are keyed by tree as well as sha: a head whose tree id
  matches a green run of the same pipeline file reuses it (no-op rebase, empty update round, same merge result);
  red is never reused. A run's checkout is a `git worktree add --detach` of the forge's bare repo, removed after,
  never a clone. Build caches are per host keyed by the lockfile hash, never a target dir shared by concurrent runs.

### 5. Config (new fleet.toml keys)

```toml
[fleet.<name>]
tracker = "local"          # default "gh"
forge = "local"            # default "github"
forge_path = "~/forge/herdsman.git"                   # on the main host
forge_url = "ssh://<main-host>/~/forge/herdsman.git"  # what other hosts' lanes use
issue_start = 2300         # local numbers start here
```

### 6. Mirrors (code only, per fleet)

- Each fleet lists its mirrors. After each merge (and on a tag), drover pushes main, staging, the integration
  branch and tags to each with a plain fast-forward push. A mirror that diverged raises an alert
  (`mirror-diverged`) and is never overwritten.
- Issues, PRs, reviews and asks never leave state.db: a mirror carries code and commit messages only.
  For a public mirror, the `PUBLIC_LEAK` / hygiene check runs on the pushed commits as today.
- Credentials are `secret:<NAME>` (a PAT or deploy key) the owner enters; never in fleet.toml.
- The client fleets mirror to Azure Repos (private, in the client's own org and project); hobby fleets
  (herdsman) to GitLab only (owner decision, grill 6/6: no GitHub mirror). The premerge gate is ours (section 4); after the push, a fleet in
  `release = "mirror"` mode lets the mirror's pipeline build and deploy (the client fleets: Azure Pipelines).
- A mirror branch under a policy that refuses direct pushes (Azure "require a PR"): drover pushes
  `mirror/<branch>` and opens (or updates) the mirror's PR into it; `mirror_pr = true` per mirror.

```toml
[[fleet.<name>.mirror]]
name = "gitlab"
url = "git@gitlab.com:guyjrt/drover.git"
key = "secret:GITLAB_MIRROR_KEY"
```

### 6b. Backup (before cutover; owner decisions 2026-12-04, #2250)

Once the tracker and forge are local, state.db holds the issues, PRs and checks, so it gets off-site copies first.
The runbook and details are in docs/backup.md.

- **Stream:** Litestream (v0.5.19 or later, its own binary, never linked into drover) replicates every write to a
  Cloudflare R2 bucket under `stream/`, syncing every minute. It is encrypted at rest with R2 SSE-C:
  `sse-customer-key` exists for S3 replicas in v0.5.19's `cmd/litestream/main.go` and `s3/replica_client.go`.
  `drover backup install` (owner or orchestrator, logged `backup-install`) writes the Litestream config and the
  `dev.drover.backup` job beside the timer's. That job runs `drover backup stream`, which hands the keys to
  `litestream replicate` through its environment only and restarts it with backoff. Without a valid SSE-C key
  nothing streams.
- **Nightly snapshot** (the housekeeping job's `backup` chore): `VACUUM INTO`, gzip, `age` to `age_recipient`
  (only the public key on the mini), uploaded with `curl --aws-sigv4` under `snapshots/daily/`, and also under
  `snapshots/weekly/` on Sundays. 7 daily and 4 weekly are kept. It logs `backup-snapshot` with the size, key and
  sha256.
- **Checks:** `drover backup status`. `drover check` alerts `backup-stale` once per state: the stream quiet for
  10 min, or no snapshot in 26 h. Doctor shows the same as an ✗, and reports Litestream or age missing.
- **Restore test:** weekly, it restores the stream, runs `PRAGMA integrity_check` and compares the events count;
  it also checks the newest snapshot's sha256. It logs `backup-restore-ok` or alerts `backup-restore-failed`.
  `drover backup restore --from stream|snapshot` writes a copy and refuses the live state.db.
- **Live fleet.toml lines**, for the owner to propose as a config card. The `<account-id>` and the `age1…` public
  key are the owner's (R2 dashboard; `age-keygen` run off the mini). The three secrets are entered with
  `drover secret request`.

```toml
[backup]
bucket = "drover-state"
endpoint = "https://<account-id>.r2.cloudflarestorage.com"
access_key = "secret:R2_ACCESS_KEY_ID"
secret_key = "secret:R2_SECRET_ACCESS_KEY"
sse_c_key = "secret:R2_SSEC_KEY"
age_recipient = "age1<public key from age-keygen, run off the mini>"
sync_interval = "1m"
keep_daily = 7
keep_weekly = 4
```

### 8. Releases (per fleet)

- `release = "local"`: our hosts build and sign; files go in the local releases folder and hosts
  self-update from it (drover: the Mac binary needs our Mac and Apple keys).
- Set per repo (owner decision, grill 4/5): public packages publish from their public mirror's own CI with
  tokenless trusted publishing (OIDC: npm `--provenance`, crates.io trusted publisher), as Blocks does today;
  private releases and deploys (TestFlight, Supabase, internal binaries) run in drover Pipelines, a prod step
  marked `approve` (the owner's run card). No registry token is ever a drover secret.
- `release = "mirror"`: drover only pushes code and the tag; the mirror's pipeline builds, tests and deploys
  (the client fleets: Azure Pipelines; openworks/Blocks: their GitLab mirror's `.gitlab-ci.yml` release job to
  crates.io/npm, trusted publishing from GitLab CI's OIDC id token; openworks moves off its stored CARGO_REGISTRY_TOKEN / NPM_TOKEN first).
- Production approvals stay in the mirror's own system (Azure Environments) and stay the owner's.

### 9. Client fleets: Azure Repos + Azure Pipelines (owner decision, part of this plan)

Client repo work, filed and run on the client fleets, not drover code:
- Per app: rewrite each GitHub workflow as `azure-pipelines.yml` (build, test, deploy to staging).
- Service connections to the Azure subscriptions replace the Actions secrets (the owner enters them).
- Production approvals move to Azure Environments (the owner approves).
- The gates stage runs the gatekeeper wrapper, its pinned binary fetched from a source Azure can reach.
- Cutover per app: Azure pipeline green on staging, then that app's GitHub workflow is removed.

## Build order (one commit each, tests green after each)

1. Traits + gh adapter, all call sites routed, the "no stray gh" test. No behaviour change.
2. Local Tracker + `drover issue` verbs + import.
3. Local Forge: bare repo, PR rows, `drover pr open`, statuses, merge.
4. Local checks: premerge gate once per head on own hosts.
4b. Pipelines: `.drover/pipelines/*.toml`, the step runner (host tags, secrets, kept files, triggers,
   `approve` steps through run cards), the default `check` pipeline; step 4's check becomes it.
5. Hook + briefs: lanes on a local fleet are told `drover pr open`, never `gh`; `gh` refused there.
6. Mirrors: push after merge, `mirror-diverged` alert, `drover mirror status <fleet>`.
6b. Backup: Litestream stream and nightly age snapshot to R2, `backup-stale`, weekly restore test (before cutover).
7. Dogfood: a `herdsman-local` fleet in a test (fake runner, no `gh` on PATH) runs one issue end to end.
8. Release mode per fleet: `local` (build, sign, self-update from local) or `mirror` (mirror pipeline).
9. Client fleets (their own fleets, in parallel from now): Azure Pipelines per app, service connections,
   Azure Environments, cutover.
10. Docs + ADR, last (after 7, when the traits have settled): docs/architecture.md's Target shape gets
   **Forge** (code in the bare repo, PRs, check rows, statuses, merge, mirrors) and **Pipelines** (checks,
   releases, deploys, reports run on our hosts) as their own parts,
   taken out of Runner ("gates, merge") and out of the "GitHub holds code, PRs, CI" bullet; Tracker's
   "spec is the GitHub issue text" becomes "the spec is the tracker's issue (local or GitHub)". The
   README's parts paragraph to match. The ADR docs/architecture/modules-tracker-forge-mcp/ (owed by
   #2234) records the Tracker and Forge traits as built, the gh and local adapters and the config keys;
   the MCP door part stays open there for #2234.

## Out of scope (later issues)

Forgejo adapter, MCP door and cooee plugin removal (#2234), typed structs instead of gh JSON, phone screens
for writing issues (reading works through the trait), exporting local issues back to GitHub (not wanted for now), Azure Boards (code and pipelines move to Azure; issues stay local). A merge queue that tests a batch of ready PRs
by stacking `git merge-tree --write-tree` results on the bare repo (no checkout) and gates the batch's tree once.

## GitHub exit (follows from grill 6/6)

- herdsman's GitHub workflows (ci, arch-check, nightly, pages, release, sim) stop: their work is Pipelines (4b)
  or GitLab CI (public publishing). The checkout's `origin` (GitHub) is replaced by the local forge, with
  `gitlab` as the mirror.
- herdsman switches to `tracker = "local"`, `forge = "local"` as soon as slice 1 lands (no longer optional).
- Archiving or deleting the GitHub repos, and moving the npm/crates.io trusted-publisher entries from GitHub to
  GitLab, are the owner's (deletion, registry settings).
- If a registry won't take GitLab CI as a trusted publisher, that package needs a stored token: the owner's
  call (secret), asked then.

## Open points for the owner

- Bare repo location: `~/forge/` on the mini (my pick) vs. an external disk.
- Settled (grill 6/6): herdsman switches to local as soon as slice 1 lands.

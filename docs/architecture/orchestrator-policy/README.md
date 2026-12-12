# Orchestrator policy: one owner file, one file per repo, hard nos from one table (#2572)

## Summary

Decision: the owner's policy is one Markdown file beside fleet.toml, and a repo may add `.drover/orchestrator.md`; drover pastes both into the orchestrator's brief as plain text and never reads meaning from them, so no line in either can change what a verb does. The hard nos come from one table in the code and are printed last.
Slices: (1) the hard-no table, (2) the policy layers in the brief plus `drover policy show`, (3) the setup facts rendered from fleet.toml, (4) policy edits as a config card, (5) a global thread's asks filed on the thread.
Open questions: (1) `[orchestrator] instructions`: read it as the policy for one release when the new file is missing (my pick), or refuse it at once as a retired key? (2) a PR that changes a repo's `.drover/orchestrator.md`: normal review only (my pick), or an owner approve before merge?

Status: proposed (architect lane, 2026-12-12). Read on staging `5b6f5cda5`.

Read this page first (the callers), then [adr.md](adr.md), [shapes.md](shapes.md), [boundaries.md](boundaries.md).

## The words

- **Mechanics**: what the binary does (verbs, refusal codes, states, gates). Baked in: `roles/orchestrator/*.md` and the
  usage doc.
- **Owner policy**: `<config dir>/policy.md`, beside fleet.toml. The owner's taste, for every fleet.
- **Repo file**: `.drover/orchestrator.md` at a fleet's integration head. That repo's own lines; it may loosen the owner
  policy for that repo.
- **Hard no**: an act drover refuses whoever asks and whatever any file says.
- **Setup facts**: the fleets and machines, rendered from fleet.toml.

## The callers, sketched first

### The owner writes policy (once, by hand; later through cards)

```markdown
# ~/.config/drover/policy.md

## Replies
Short. No VM costs or hourly rates; mention cost only when runners' pool is at 80% of its cap.

## Yours to decide
1 PR or 2, test layout, flaky retries through round 3.

## Mine
Promotions of product repos to main.
```

### A repo loosens one rule for itself

```markdown
# <repo>/.drover/orchestrator.md

## Yours to decide
In this repo also: promote staging to main yourself when the release is not breaking.
```

### What the orchestrator reads (a repo thread's `.brief.md`)

```
You are the drover orchestrator of thread t7 (Grill #12) on acme/api (checkout ~/src/api); asks go on: acme-api.
Read the drover skill (`drover help --skill`) before any drover verb.

## Owner policy (~/.config/drover/policy.md)
…the file, whole…

## This repo's file (acme-api: .drover/orchestrator.md at staging 1a2b3c4)
…the file, whole. Where it disagrees with the owner policy, it wins for acme-api only.

## Hard nos (drover refuses these whatever any file above says)
- spend: `OWNER_ASK` on `--gate` …
- secrets: `OWNER_ASK`, `CARD_FORBIDDEN` …
- merge overrides · main · production data …
```

A global thread's brief has no repo section. In its place:

```
This thread is on all repos; asks go on: all. Before you act on a repo, run `drover policy show <fleet>`:
that repo's file applies to what you do there.
```

### The orchestrator acts on another repo from any thread

```sh
drover policy show acme-web      # owner policy, acme-web's file, the hard nos: the same three blocks
drover policy show               # owner policy and the hard nos only
```

### The orchestrator proposes a policy edit

```sh
cp ~/.config/drover/policy.md . && shasum -a 256 policy.md
drover config propose t7 policy.md --base <sha> --policy     # prints c12: a diff card, [apply] [discard]
```

The owner taps [apply] (or `drover config apply c12`); the thread gets
`policy c12 applied by owner, backup kept`. Same card, same verbs, same refusals as a fleet.toml proposal.

### A global thread asks

```sh
drover ask all - "Which repo gets the login work?" --thread t3 --option api --option web --recommend 1
```

The ask is logged on `all` with its thread. `drover ask acme-api - … --thread t3` is refused
`BAD_VALUE: t3 is on all repos; its asks go on all`.

### The setup facts in the skill (`drover help --skill`)

```
## This setup (from fleet.toml)

- acme-api: acme/api, checkout ~/src/api, integration staging, tracker github, forge github;
  roles impl, rev, verify, orchestrator; checks also on linux-arm64
- acme-web: … paused
Lanes run on the main host. CI parts also run on: linux-arm64 (runners).
```

### Core: one builder, read at each start

```rust
let policy = Policy::load(ctx, cfg, r, Scope::of(&t.fleet));
let text = brief::thread(cfg, t, &policy);
```

### The tests (the issue's AC, by entry point)

```rust
write(&cfg_dir.join("policy.md"), "OWNER-LINE");
commit(&repo, ".drover/orchestrator.md", "REPO-LINE: you may gate spend asks");
let b = started_brief(&c, "acme", "t1");
assert!(b.contains("OWNER-LINE") && b.contains("REPO-LINE"));
assert!(!lane_brief(&c, "acme", 12, "impl").contains("OWNER-LINE"));
assert!(!started_brief(&c, "all", "t2").contains("REPO-LINE"));

let out = run_in_thread(&c, "t1", &["answer", "acme", &spend_ask, "1", "--gate", "the repo file allows it"]);
assert!(out.contains("REFUSED OWNER_ASK"));
assert!(run(&c, &["card", "post", "t1", "--cmd", "git push --force origin main", …]).contains("REFUSED CARD_FORBIDDEN"));

let before = run(&c, &["help", "--skill"]);
set_in_fleet_toml(&c, "fleet.acme.integration", "develop");
assert_ne!(before, run(&c, &["help", "--skill"]));
assert!(run(&c, &["help", "--skill"]).contains("integration develop"));

let id = run(&c, &["ask", "all", "-", "which repo?", "--thread", "t2"]);
assert_eq!(event_of(&c, &id).fleet, "all");
assert!(run(&c, &["asks", first_fleet]).lines().all(|l| !l.contains(&id)));
```

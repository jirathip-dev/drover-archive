# ADR: owner policy file and per-repo orchestrator file (#2572)

## Summary

Decision: the owner's policy is one Markdown file beside fleet.toml, and a repo may add `.drover/orchestrator.md`; drover pastes both into the orchestrator's brief as plain text and never reads meaning from them, so no line in either can change what a verb does. The hard nos come from one table in the code and are printed last.
Slices: (1) the hard-no table, (2) the policy layers in the brief plus `drover policy show`, (3) the setup facts rendered from fleet.toml, (4) policy edits as a config card, (5) a global thread's asks filed on the thread.
Open questions: (1) `[orchestrator] instructions`: read it as the policy for one release when the new file is missing (my pick), or refuse it at once as a retired key? (2) a PR that changes a repo's `.drover/orchestrator.md`: normal review only (my pick), or an owner approve before merge?

## The question

Orchestrator text mixes what the binary does with what the owner wants. Where does each kind live, who may change
it, and what stops a policy line from switching off a rule drover must keep?

## What is there today (staging `5b6f5cda5`)

- `roles/orchestrator/role.md` and `thread.md` are baked in. They hold mechanics and also taste: the `## Spend`
  reporting lines, "keep replies short", the "always yours" list, and lines about this repo and the owner's other
  repos (#927, the archived plugin repo, the internal-tooling names).
- `[orchestrator] instructions` names an owner file the skill tells the orchestrator to read by path. It may sit
  anywhere, so the hook does not guard it: an orchestrator can edit it.
- The hard nos are written by hand in three places that can drift: the one-line brief
  (`orchestrator/brief.rs`), `role.md`, and the `OWNERS` word table in `owner_gate.rs`.
- The skill has no fleet or host facts from fleet.toml; one hand-written host line sits under `## Spend`.
- A global thread's brief says `fleet for asks: <the first fleet that has an orchestrator role>`
  (`orchestrator::role`), so its asks land on that fleet's cards.

## Options

**A. Structured policy (TOML keys drover reads).** Each policy is a key (`replies = "short"`,
`gate.promote_internal = true`) and a repo file overrides keys. Layering is exact. But every new taste needs a new
key and a release, the owner cannot write a sentence, and a key that changes a verb's outcome is a second
fleet.toml. Rejected.

**B. Markdown merged by heading.** drover parses `##` sections and a repo section replaces the owner's section of the
same name. Deterministic, but drover then owns a merge format for text only a model reads, and a typo in a heading
silently adds instead of replacing. Rejected.

**C. Markdown pasted in a fixed order, never parsed (chosen).** drover prints the owner file, then the repo file
under a line that says it wins for that repo, then the hard nos from code. The reader resolves a disagreement by the
stated order. drover's verbs read neither file.

## Decision

1. **Location and format.** The owner policy is `<config dir>/policy.md` (beside fleet.toml), free Markdown, at most
   16 KB. No fleet.toml key names it. The hook already refuses any lane's write under the config folder
   (`PROTECTED_PATH`, `hook/rules.rs`), so "only the owner edits it" needs no new guard. With no file, drover uses
   the baked default `roles/orchestrator/policy.md`: the taste lines that leave `role.md` and `thread.md` in slice 2.
   The owner's file replaces the default whole.
2. **The repo file** is `.drover/orchestrator.md`, read at the fleet's integration head (`git show`, as lane briefs
   read `.drover/rules.md`), never from a worktree: only merged text applies. At most 16 KB; a longer one is not
   carried, and the brief and `drover doctor` say so.
3. **Layering order**, as printed: the skill (mechanics) → owner policy → the repo file → hard nos. A later block
   wins over an earlier one, except that nothing wins over mechanics or hard nos. A repo file loosens a rule by
   saying so in words; the frame line above it gives it precedence for that repo only.
4. **Hard nos** are one table in `crates/core/src/hard_no.rs`: spend, secrets, merge overrides, production data,
   main. Each row carries its trigger words and the refusal codes that enforce it. `owner_gate::owners` reads the
   words from it; the brief's block and the skill's block are rendered from it; the hand-written copies in
   `brief.rs` and `role.md` are deleted. Enforcement stays where it is: `OWNER_ASK` on `--gate` and `--basis`,
   `CARD_FORBIDDEN` at card post, approve and in the hook, `OWNER_ONLY` for merge overrides, park, config and card
   approval. No enforcing function takes a `Policy`, so no file can reach it.
5. **Proposing an edit.** `drover config propose <thread> <file> --base <sha256> --policy`: the same card, ids,
   [apply] [discard], backup (`policy.md.bak-<time>`), `CONFIG_MOVED` and `PROPOSAL_TRUNCATED` as a fleet.toml
   proposal. Validation is: UTF-8, not empty, at most 16 KB. Apply writes the file and tells the proposing thread;
   other threads read the new text at their next start, and `drover policy show` always reads the live file.
6. **Setup facts.** `drover help --skill` gains `## This setup (from fleet.toml)`, rendered by one function from
   `Config`: per fleet its repo, checkout, integration branch, tracker and forge kind, roles, `check_on` platforms and
   paused mark; then the hosts. The hand-written host line under `## Spend` is deleted. The usage head's "every lane
   runs on the main host" stays: it is a mechanic (#1691), not a fact about this setup.
7. **Global threads.** A thread's asks are filed on the thread's own repo: `all` for a global thread. With
   `--thread`, `drover ask` refuses (`BAD_VALUE`) a fleet argument other than the thread's. The brief says
   `asks go on: all`. The fleet whose orchestrator role runs a global thread (harness, model, env) is still the first
   that has one; it is named nowhere in the brief and files nothing. A global thread's brief carries the owner policy
   only; a repo's file reaches it through `drover policy show <fleet>`.
8. **Who reads.** Only `orchestrator::brief` and the `policy show` and `help --skill` commands load a `Policy`.
   Lane briefs are built in `spawn.rs`, which may not name the module (an arch ban). Lanes keep `.drover/rules.md`.

## Slices (each one PR, in this order; 2 to 5 need only 1)

1. **Hard-no table.** `hard_no.rs`; `owner_gate::owners` and the brief line read it. Test: a repo file with a
   loosening line, then `answer --gate` on a spend ask is `OWNER_ASK` and a force-push card is `CARD_FORBIDDEN`
   (the file lands in slice 2; this test starts as the table's own and gains the file there).
2. **Policy layers.** `policy.rs`, the brief's blocks, `drover policy show [fleet]`, the default
   `roles/orchestrator/policy.md`, the taste lines moved out of `role.md` and `thread.md`, this repo's own
   `.drover/orchestrator.md` (the #927 and plugin-repo lines), the `instructions` fallback, the arch ban, two brief
   goldens.
3. **Setup facts.** `setup_facts(cfg)` in the skill; the fleet.toml-change test.
4. **Policy proposal.** `--policy` on `config propose`; apply and discard.
5. **Thread asks.** The ask's home from the thread; the global-thread test.

## Consequences

- The owner changes taste without a release, and a release never overwrites it.
- Policy is advice to a model. A rule that must hold is code or a fleet.toml key, never a policy line; the ADR's
  test for "is this policy?" is "may an orchestrator safely get it wrong once?".
- A repo file is trusted text in the orchestrator's brief. It lands only through a merged PR, and it cannot lift a
  hard no, so the worst a bad line does is a wrong routine choice the owner may [change]. That is why my pick for
  open question 2 is normal review.
- The brief grows from one line to at most about 32 KB of owner text. It is written at each start, as today.
- `[orchestrator] instructions` (open question 1): for one release, when `policy.md` is missing and the key is set,
  its file is carried as the owner policy and `doctor` names the move; the fallback carries a `remove-by:` date, after
  which the key joins the retired list. `memory` and `skills` are unchanged.
- An awake orchestrator in another thread keeps the old policy until it sleeps and starts again (30 idle minutes).
- Asks of fleet `all` now exist. `drover asks` with no fleet lists them; `drover asks <fleet>` does not. Run cards and
  config proposals in a global thread are on `all` already, so the board has that home.

## Hot files

None is converted here: `roles/orchestrator/role.md` and `brief.rs` are not on the hotspots list. The lines the impl
lane adds to `.drover/arch.toml`, in slice 2:

```toml
generated = [
    "crates/serve/tests/golden/briefs/orchestrator.md",
    "crates/serve/tests/golden/briefs/orchestrator-all.md",
]

[[ban]]
pattern = "policy::"
paths = ["crates/core/src/spawn.rs", "crates/core/src/spawn/**"]
reason = "#2572: lane briefs never carry the owner policy or a repo's orchestrator file"

[[ban]]
pattern = "policy::"
paths = ["crates/core/src/owner_gate.rs", "crates/core/src/card.rs", "crates/core/src/hook.rs", "crates/core/src/hook/**", "crates/core/src/gate.rs"]
reason = "#2572: no enforcing module reads policy text, so no file lifts a hard no"
```

(The two goldens join the existing `generated` list; `sh scripts/arch-gen.sh` writes them.)

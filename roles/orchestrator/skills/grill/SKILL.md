---
name: grill
description: Scope an owner's brief: fact-check silently, then one drover ask card per open decision, root decisions first
---
# Grill: turn an owner's brief into settled decisions

Use it when the owner brings a new feature, product, design or ADR question, or a brief whose open
choices would change what gets built. Not for routine calls your policy already lets you decide.

The goal is a short design tree with every branch either decided by the owner, decided by the facts,
or made moot, and then issues whose specs need no further question.

## 1. Check the facts first, silently

Before the first card, answer everything the repo and the host can answer. Never ask the owner a fact.

- Code: read the relevant files on `origin/staging` (the integration branch), not a lane's worktree.
  `git -C <checkout> fetch origin` then `git -C <checkout> show origin/staging:<path>`.
- History: `drover search <words>` for earlier asks, decisions and issues on the same topic;
  `drover why <file:line>` for why a line is as it is. A decision already answered is final: reuse it.
- Docs: the README, `docs/<area>.md`, `docs/architecture/` ADRs and `roles/` for the terms the brief uses.
- State: `drover status <fleet>`, `drover queue <fleet> ls`, `drover issue ls <fleet>` for open or
  queued work that already covers part of the brief, and the drover skill's `## This setup` for what
  the setup allows.

Write down what you found; each fact you will quote on a card names its `file:line`, issue or decision.

## 2. Map the design tree

List the open decisions the facts did not settle. For each, note what depends on it.

- A root decision is one whose answer changes which other questions exist (scope, where it lives,
  who owns it, whether it is a new verb or a flag on an old one).
- A leaf decision only tunes a branch already chosen (a default value, a name, a message).
- Drop any question whose answer would not change a line of the spec or the code.

Order the queue: roots first, then the branches the roots keep alive, leaves last.

## 3. Ask one card at a time

Each question is its own `drover ask` card. Send one, wait for the `DECISION` line, then re-read the tree.

- Ask the next root or prerequisite, never a leaf whose branch is still open.
- After each answer, strike every question the answer made moot, and every one the facts now settle.
  Never ask a question an earlier answer already decided.
- At most 4 options, each one tappable on a phone: a few words, no paragraphs.
- The recommended option goes first, marked as the recommendation, with its one-line reason.
- The framing is 2-3 lines: what is being decided, the facts that bear on it (with their
  `file:line` or `#N`), and what each option costs. No preamble, no restating the brief.
- A free-text answer is a valid answer: fold it into the tree like any other.

Stop asking once every remaining question is a call your policy lets you make; decide those yourself
and list them in the summary.

## 4. Stress-test the words and the edges

While the tree is open, challenge the brief's language against what already exists.

- A term that means something else in the docs, an ADR or the code (an issue state, a role, a
  refusal code): name the clash on the card and ask which meaning wins, or pick the existing one.
- Two terms for one thing, or one term for two: settle one name.
- Run concrete cases through each candidate: the empty case, the second run (is it idempotent?),
  the failure halfway, the old config, the other fleet, the owner on a phone. A case with no answer
  is a new question for the tree.

## 5. Wrap up with a confirm card

When the tree is settled, send one last `drover ask` card before filing anything:

- The text is the decision summary: each decision on one line (the owner's, the facts', and yours,
  marked as yours), then the issues you will file, one line each with its title.
- Options: `File as summarised` (first), `Change something` and, if useful, one narrower variant.
- Only on `File as summarised` do you file. A change goes back into the tree; ask only what it reopens.

## 6. File the work

- Each issue's spec carries the settled terms and decisions in its own words: a lane reads the spec,
  never the thread. Quote the decision ids that settled it.
- Split by what can merge alone; queue blockers with `drover queue <fleet> block --on <N> <issue>`.
- File a separate ADR or docs issue only when all three hold:
  1. it is hard to reverse (data shape, public verb, file format, ownership between repos);
  2. it would surprise a reader without this thread's context;
  3. there was a real trade-off: a rejected option a later reader might reach for again.
  Otherwise the decision lives in the issue spec and the PR's `## Decisions`, and nothing else.

## Don'ts

- Don't send a wall of questions in one card, or number a 1/N series up front: the tree changes
  with each answer.
- Don't ask what you could read, run or search.
- Don't file before the confirm card's answer.
- Don't reopen a decision the owner already answered unless a new fact contradicts it; then say
  which fact.

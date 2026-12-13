## Summary

Decision: /desk gets a New issue page, edit and queue controls on the issue page, and a Settings page with one form per fleet.toml section. Every write runs the CLI verb's own code, a refusal shows as its code and text with nothing changed, and Settings never writes fleet.toml: Save files a proposal you [apply] in the desk thread.
Screens: (1) New issue, with "queue it" and its marks; (2) the issue page's edit and queue controls, shown for a queued issue and for one with an open PR; (3) Settings, shown while checking a change and after fleet.toml moved.
Open questions: none. Three pieces are already built on blocks staging but not in drover's pin (3.1.1), so impl needs a blocks release and bump first; one new piece is filed (blocks#1044).

## What each image shows

Each fixture in `screens/` is drawn by blocks' own renderer at drover's pin (blocks-cli 3.1.1, what `just guard` runs). `<name>-390.png` and `<name>-1440.png` come from `blocks check --shot` (the 390 × 844 and 1440 × 900 viewport). `<name>-390-page.png` and `<name>-1440-page.png` are the whole page at the same widths, drawn by the same harness. The fleets and issues are made up (shopfront, orders-api).

| image | decision it shows |
|---|---|
| `1-new-issue-*` | **New issue** (#2370): opened from Backlog's `+ New issue` or ⌘K. It holds fleet, title, a Markdown body with a preview, and labels (existing ones to pick from). **Queue it** shows the `queue add` marks only while it is ticked: place (Top, End or After #N), design, architect, repro, playbook (none, perf or refactor, since they exclude each other), serial group, needs and epic. One button, **File and queue** (just **File** when unticked), runs `issue new` and then `queue add`. A refusal shows as a red card with the code, like on screen 2. |
| `2-issue-*` | **The issue page for a queued issue** (#2311 plus #2370). **Edit**: title, body and labels, saved as `issue edit`, with Discard. **Queue**: the place row's menu has Move to top, Move after… and Remove from queue (asks first), and dragging in Backlog (#2349) works too. The marks form is `queue set`. **Blocked on** lists each blocker with Unblock, plus one "Block on" field that takes `#N`, `fleet#N` or `owner/repo#N`. **Epic** shows the current epic with Remove, plus an Add picker. The red card shows a refused write: `REFUSED EPIC_CHILD` with the CLI's text and "Nothing changed". |
| `2-issue-pr-*` | **The same page with an open PR**: a warn card at the top says a spec change is now an amendment, which needs an owner-answered ask, and **Amend in the thread** opens the issue's thread. Title and labels still save here. The issue has left the queue, so it has no place row. Marks, blockers and epic stay as rows that open the forms above. Park, unpark, answer, merge, amend and override have no controls on any of these pages. |
| `3-settings-*` | **Settings** (#2367): a new **Settings** entry at the foot of the sidebar. The ⚙ for look and this device stays as it is. Each section is a folding section, in this order: `[limits]`, `[chat]`, `[orchestrator.*]`, `[hosts.*]`, `[[notify]]`, `[job.*]`, then each `[fleet.<n>]` with its roles, jobs, mirrors and notify as rows that open their own forms. Fields come from `GET /api/v1/config`: the label is the key, the note under it is the doc, and an unset key shows its default greyed (`default 30`). A changed key shows `was 30`. **Reset to default** on each key that is set removes it. **Check** runs `config-check` and shows its errors on the field (red note) plus the diff underneath, with "nothing written". **Save as proposal** files a proposal against the hash the page loaded, in the repo's desk thread. You settle it there with the existing proposal card's [apply] / [discard] (`docs/design/config-card`), and a toast links to it. A secret shows only as its reference (`secret:STRIPE_KEY`), greyed, with a note pointing to `drover secret request`. |
| `3-settings-moved-*` | **Save after fleet.toml moved**: `REFUSED CONFIG_MOVED` as a red card, explaining that nothing was filed or written. **Reload** redraws the form from the new file, and Save stays off until then. |

## Stand-ins

Each is marked `⚠ STAND-IN` where it is drawn:

- **S1, a multi-line text field in a form** (body, spec): [blocks#838](drover://blocks/issues/838). It is merged on blocks staging but not released past 3.1.1. Drawn here as an `editor` block beside the form.
- **S2, a multi-pick field in a form** (labels): [blocks#1023](drover://blocks/issues/1023), also on staging and unreleased. Drawn as a multi `choice` (chips).
- **S3, Write | Preview on a Markdown field**: filed as [blocks#1044](drover://blocks/issues/1044). Drawn as a `text` block under the editor.
- **S4, a stacked form with its submit under the fields**: the `columns` form, [blocks#961](drover://blocks/issues/961), on staging and unreleased. At the pin, a form with a `submit` draws as a one-line bar ([blocks#889](drover://blocks/issues/889)), so each multi-field form is drawn without its submit, with the submit (and `beside`) as buttons under it.

## blocks check

- `check-lint.txt`: `blocks check --all` on the 5 fixtures with drover's pinned CLI. **0 errors, 2 warnings (no theme pinned, no handlers listed), PASS.**
- `check-render.txt`: `blocks check --all --render` in the pinned harness. **52 findings, all from blocks' own drawing at the pin, with no app CSS involved:**
  - 43 `render/tap-target`: buttons, menus and chips drawn 28 px high.
  - 8 `render/overlap`: the phone's bottom nav bar over the content, and the pin's one-line form bar (sticky) over the list above it, which S4 removes.
  - 1 `render/contrast`: warn text at 4.48:1.

  These are the same classes the #2349 design reported for blocks' own drawing.

## How to draw them again

`fixtures.mjs` writes `screens/*.json`, and `shoot.sh` draws each one and writes both check files. Set `BLOCKS` to drover's pinned CLI (`cargo build -p drover-blocks`, binary `blocks`). Set `BLOCKS_SHOT` to a blocks v3.1.1 checkout's `web/shot/cli.ts`, with playwright (WebKit), esbuild and react resolvable from it.

## Renders

`2757-desk-writes/` at 9c37851

# Brief — acme-web-impl-41 (acme/acme-web#41)

# ROLE: IMPLEMENTER

You implement the issue on its branch, push, and end each turn with `drover turn done`.

## Issue #41: Dark-mode toggle persists across reloads

## Problem

The dark-mode toggle resets on every reload, so a reader who picked dark sees light again.

## Where it is read

| place | reads the choice |
|---|---|
| settings page | yes |
| first paint | no |

## AC

- [ ] The choice survives a reload.
- [ ] First paint uses the stored choice, with no flash.

Architecture: the owner approved the ADR in `docs/architecture/theme-store/` on this branch; build to it.

## Amendments

- 2026-12-10 (owner): keep the choice per device, not per account.

## Shared rules (rules/shared.md)

- Subtract before you add.
- Prove it works with a run.

## Output contract

- Work on branch `issue-41` only. Open a PR to `staging` whose body says `Closes #41`.

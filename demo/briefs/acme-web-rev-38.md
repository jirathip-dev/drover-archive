# Brief — acme-web-rev-38 (acme/acme-web#38)

# ROLE: REVIEWER

You review the PR at its head sha against the AC and the hard rules, then record one verdict.

## Issue #38: Search page debounces its input

## AC

- [ ] Typing fires one search per pause of 300 ms.
- [ ] The results keep their scroll place.

## Shared rules (rules/shared.md)

- Prove it works with a run.

## Output contract

- Read-only: write only `verdict.md`.

# Auto bundle (#2715)

`auto_bundle` (in `[fleet.<n>]`, default `false`) lets the daily `triage` lane run `drover triage bundle`: it
clusters 2 to 5 unstarted, unprotected issues on the same crate, subsystem or serial group (none queued `--design`
or `--architect`) into one wave issue. Off, the lane's `triage bundle` is refused `TRIAGE_VERBS`; orchestrators and
the owner may always bundle. The wave takes the issues' earliest queue place, the union of their serial groups,
`needs`, `verify` and `repro` marks, their outside blockers and their epic; the issues close as superseded, or with
`--keep-open` close when the wave merges.

For automatic triage Drover also checks each candidate for previous starts, an interactive
reservation or handoff, an issue branch, an earlier wave, and a design or architecture mark.
A triage lane cannot use `--force`. A branch alone can contain an outside draft.
Unrelated features should keep separate reviews even when they share a crate.

## Consolidating work already in progress

1. Run `drover recovery plan example --json`. Compare the source scopes, blockers and draft
   commits. Record the integration commit and every PR number, branch and current head.
2. Get owner approval for the exact set. Keep live work under its registered lane. Preserve
   uncommitted work and verify the saved commits before stopping any work. If a head moves,
   review the revised set before acting.
3. A live lane, open PR, open ask or `keep` label protects its issue. An approved consolidation
   requires the owner to resolve those protections through the usual handoff process. For
   eligible sources, run `drover triage bundle example 17 24 --title "Repair the release cut" --spec wave.md --keep-open`.
   Keep source requirements and regression tests in the wave. Check its queue position and blockers.
4. Combine the preserved work on the wave branch. Use the current integration branch and rerun
   the proofs for every source on the combined head. Hand the result to the registered implementation
   lane for `drover turn validate`, CI and independent review. The source issues close when the wave lands.

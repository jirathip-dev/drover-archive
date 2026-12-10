# Auto bundle (#2715)

`auto_bundle` (in `[fleet.<n>]`, default `false`) lets the daily `triage` lane run `drover triage bundle`: it
clusters 2 to 5 unstarted, unprotected issues on the same crate, subsystem or serial group (none queued `--design`
or `--architect`) into one wave issue. Off, the lane's `triage bundle` is refused `TRIAGE_VERBS`; orchestrators and
the owner may always bundle. The wave takes the issues' earliest queue place, the union of their serial groups,
`needs`, `verify` and `repro` marks, their outside blockers and their epic; the issues close as superseded, or with
`--keep-open` close when the wave merges.

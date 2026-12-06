# Lane groups (#2312)

The Lanes screen grouped by what each in-flight issue is doing, rendered from the `--demo` export.

## Renders

The 390 and 1440 screenshots are in the PR body (only this README lands under `docs/design/`, #2176). The demo shows working, drive next, owner, stuck and idle pane.

The demo has no issue in its gates or held; `crates/cli/tests/waiting.rs` feeds one issue in each group.

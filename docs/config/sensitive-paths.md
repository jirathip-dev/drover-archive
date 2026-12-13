# fleet.toml: sensitive paths (#2164)

`sensitive_paths` is a per-fleet list of repo-relative globs (`**`, `*`, `?`, like `ui_paths` and serial groups).
Default: empty — a fleet with no list gets no extra section in rev's brief.

```toml
[fleet.drover]
sensitive_paths = [
    "crates/core/src/hook.rs",
    "crates/core/src/hook/**",
    "crates/core/src/secret.rs",
    "crates/server/src/**",
]
```

## Validation

Every entry is checked when `fleet.toml` loads. An empty string, a leading `/`, a `..` path component, a backslash
`\`, or a control character is a load error naming the entry.

## What it changes

- **Rev's brief**: when a PR's diff against the integration branch touches any file matching `sensitive_paths`, the
  review stage's brief carries `## Security check` naming the matched files (the first 20, then a count). Non-touching
  PRs and the verify stage are unchanged.
- **Verdict gate**: on every PR (sensitive or not), `security` is a blocking category (`- blocking [security]`),
  requiring a `Proof: run` block with a fenced command and fenced non-empty output showing the exploit at that head.
  `Proof: spec` and screenshots are refused `NO_PROOF`; unproven suspicions go as `- follow-up [security]`.
- **`security` job**: a scheduled deep-scan lane (`roles/jobs/security.toml`, off by default) receives the fleet's
  `sensitive_paths` in its brief as where to start scanning. See [jobs.md](jobs.md).

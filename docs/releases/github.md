## The release workflow (`release = "github"`)

For fleets still on `release = "github"`, the repo's GitHub release workflow runs after its `ci` workflow ends green on
a push to main or staging (`workflow_run`). (Herdsman itself uses `release = "local"` via `.drover/pipelines/release.toml`.)
It builds `aarch64-apple-darwin` (macOS runner) and `x86_64-unknown-linux-gnu` (the oldest hosted Ubuntu, for a low
glibc floor), then publishes one GitHub release:

| | main | staging |
|---|---|---|
| tag | `build-<sha7>` | `build-staging-<sha7>` |
| kind | release, kept for good | prerelease; the staging run deletes those over 14 days old, tag included |
| assets | `drover-aarch64-apple-darwin`, `drover-x86_64-unknown-linux-gnu`, their `drover-serve-*` twins (#1755), `SHA256SUMS` | the same |

The macOS binary is signed with the owner's Developer ID Application certificate (hardened runtime, secure timestamp,
identifier `drover`) and notarized with an App Store Connect API key by `scripts/release-sign.sh`, which then checks
it with `codesign -dv`, `codesign -v -R=notarized --check-notarization` and `spctl -a -vv -t install`. A bare binary
cannot carry a stapled ticket, so the notarization is recorded with Apple and checked online. Only the signed binary
is published.

#2366: the script brings its own intermediate: it imports Apple's Developer ID Certification Authority (G2), vendored
as `scripts/certs/DeveloperIDG2CA.cer`, into its temporary keychain after checking the file's sha256 against the one it
pins (a mismatch exits non-zero before `codesign`). Signing needs nothing from the host's login or System keychains
and fetches nothing from the network.

A failed build, signing or publish step ends its job green with an error annotation, so the workflow never turns
staging red. #1288: a failed macOS build or signing publishes the Linux build alone (its `SHA256SUMS` lists only it), so
the Linux hosts still update; a failed Linux build publishes nothing. No release shows up as `self-update-waiting`,
which names the release run's failed job and its first error annotation. Re-run the workflow run; the next pass
installs.

#2459: `drover pipeline stats <fleet> [--days N]` (default 7) gives, per pipeline, its runs to a verdict, the time from
the push (the run queued) to its verdict (median and p90) and the wait before it started; per part, slowest first,
its runs, the share reused from a result row, the median and p90 on the run clock, how long after the push it started
and where it ran (the main host's name, or `runners <tag>`). A `turn done` that queues the head's check no longer
waits for the next full drive pass to start it: the kick its turn end sends starts the fleet's queued runs.

### Secrets

Set by the owner in the repo's `release` environment (branches main and staging); only the macOS job reads them:

| Name | What |
|---|---|
| `MACOS_CERT_P12` | the Developer ID Application certificate and key, a base64 `.p12` |
| `MACOS_CERT_PASSWORD` | that file's password |
| `ASC_API_KEY_P8` | the App Store Connect API key, a base64 `.p8` |
| `ASC_API_KEY_ID` | its key id |
| `ASC_API_ISSUER_ID` | its issuer id |

## Self-update

`dev.drover.update` runs `drover self-update` every 5 minutes (`drover setup` or `timer install` writes it). It
fetches `[self_update] branch` (default `main`) of the drover fleet and reads that head's release (`SHA256SUMS`: one
`gh release download` on `release = "github"`, the releases folder on `release = "local"`).

1. **No release yet:** nothing changes and nothing is built. The pass prints that it waits, and logs
   `self-update-waiting` once per head when the release is still missing `[limits] self_update_wait_minutes` (45)
   after the head was first seen (`self-update-seen`).
2. **Stage:** when the main host is not on the head (#1296: or, on macOS, its binary is not Developer ID signed,
   as `drover doctor`'s signature row shows), it downloads its asset to `drover.new` beside its live binary,
   checks it against `SHA256SUMS`, checks that `drover.new --version` names the head's sha and, where a fleet.toml is,
   runs `drover.new doctor --config-only`. Any failure removes `drover.new`, keeps the live binary and alerts
   `self-update-failed` once per head; a release with no asset for it (a Linux-only release) is such a failure. #1755: it
   stages `drover-serve.new` beside it from the `drover-serve-*` asset the same way, and a build counts as live only
   when both binaries report it; the swap renames both. The
   host needs `curl` and `sha256sum` or `shasum`.
3. **Swap:** once staged, the same pass swaps the binary (`self-updated`), runs `profiles sync` and hands serve
   over: the running serve starts the new binary on its listening sockets, drains and execs it in place. A serve that does not answer on `<state dir>/serve-<port>.sock`
   is restarted instead. A restarted serve must run with a pid and answer on its port; else it is bootstrapped
   again once, and a serve still down alerts `serve-down` with the launchctl error. `drover check` bootstraps an
   installed serve job that is not loaded (`serve-revived`).

`drover self-update --dry-run` prints the build and what the pass would do; `--pause` / `--resume` toggle it
(logged). #1031: the doctor gate also says `hello` to the local `shed serve`; a server on another shed protocol fails
it, so the old drover stays and the alert goes out once per mismatch.

`[self_update] staging_serve = true` (off by default) installs the staging head's `build-staging-<sha7>` the same way
into `<state dir>/update-staging/bin/drover` and runs it as `dev.drover.serve-staging`: `serve --read-only` on
`staging_addr` (default `127.0.0.1:7787`).

# Checks through runners (#2454)

`[fleet.<n>] check_on = "macos" | "linux"` sends a local forge's `gates` check and its pipeline steps to a build
machine through runners instead of running them on the main host. A `[[step]]` may set its own `on = "macos"` or
`"linux"`. Unset, every part runs on the main host, as before.

`check_on` may also be a list, `check_on = ["macos", "linux"]` (#2523); a single string means a list of one.

- Each part goes to the first listed tag with a free machine right now (`runners run --tag <tag> --wait 0`). When
  none has one, it waits `runners_wait_minutes` on the first busy tag, then runs on the main host as below, its why
  in the log. With one tag the part waits on it at once, as before.
- A tag whose machines cannot meet the tree's needs (`65` or `69` in the status file) is skipped for that part and
  the next tag is tried. Only when every listed tag answers so is it red (`65`) or one owner card (`69`,
  `checks-down` for the place `macos, linux`).
- A step's own `on` stays one tag and wins over the fleet's list; a step with `secrets` or `approve` stays on the
  main host.
- A green result is recorded under the tag the part ran on, and any listed tag's green result answers the part.

- Each part (a gatekeeper gate, or a step's command) is one `runners run --tag <on> --shared --wait
  <runners_wait_minutes> --dir <checkout> --env DROVER_PRIVATE_NAMES --status <file> [--out <kept path>]... -- sh -c
  <command>`. The fleet's `private_names` go only through that one `--env`, never argv. Kept files come back by
  `--out` and land beside the step's log, as before.
- drover reads the code in runners' `--status` file and never guesses from the process exit. `outcome=ran` is the
  command's own result, green or red. `65` (the tree's own `.runners/needs.toml` is refused) is red. `69` (no machine,
  the main host included, has a need) is one owner card (`checks-down`) and an infra try, never red. `75` (not run)
  runs the part on the main host at once. `76` (lost) is an infra try: the run is queued again. `64`, `78` and `79` (runners'
  usage, config or a refused host key) run it on the main host and raise `checks-down` for the tag.
- On the main host the part runs `runners run --local` with the same arguments, in a heavy slot (`drover hold`), so
  its tools and services match the machine's. A part sent away takes no heavy slot on the main host.
- Neither wait counts against the part's budget: the budget is `runners_wait_minutes` longer away.
- The step's log says where it ran (`# ran on <machine>`), and on the main host why (`# ran on the Mini: <why>`).
- `runners` missing from `PATH`: the part runs on the main host as before, and `drover doctor` says so.
- A step with `secrets` or `approve` never leaves the main host: an `on` beside them is refused when the file loads.
  It ignores the fleet's `check_on`.

## Shadow, trusted, shadowed (#2561)

A host earns its place on real PR heads and never reddens a PR by itself:

- A `check_on` tag not yet trusted for the fleet runs in shadow: each part of a head's `gates` check runs on the main
  host, whose result is the PR's, then on the tag (`--wait 0`, its log `<part>.<tag>.log` beside the part's), whose
  pass or fail is only compared. A busy tag, a runners error or an infra try compares nothing.
- After `[limits] check_promote_heads` (default 10) PR heads where every compared part matched, the tag is trusted:
  `check-host-trusted`, one line to the fleet's orchestrator thread. A head with one part that differs starts the count
  again. `0` trusts every tag at once.
- A trusted tag's red is never the PR's: the part runs again on the main host and that result counts. Green there,
  the tag goes back to shadow (`check-host-shadowed` with the part and the log tail: a pushed alert and one thread line
  per episode). No fix round, no stuck count.
- A merge's `premerge` parts run only on trusted tags (else the main host), with the same rerun on a red; they are not
  compared.
- `drover pipeline ls <fleet>` prints each tag's standing: `check host macos: shadow 3/10 (shadowed for core/docs)`
  or `check host macos: trusted`.

Rollout for a fleet: `runners repo add`, the repo's `.runners/needs.toml` merged, `runners machine sync`, then the key.

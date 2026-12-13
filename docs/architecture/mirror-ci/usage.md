# Usage: how the callers read

## The owner and the orchestrators

By default, every `[[fleet.<n>.mirror]]` whose URL is on `gitlab.com`, `dev.azure.com` (or `ssh.dev.azure.com`,
`*.visualstudio.com`) or `github.com` is watched for `push` (and for `nightly` when selected by `nightly = "mirror:<name>"`
or legacy `local_nightly = false`). Any other URL (a path, `file://`, a host drover does not know) is pushed and not
watched.

For dual-mirror fleets or config-driven nightly dispatch (#2968), set `watch` and `nightly_workflow` per mirror and
`nightly` / `nightly_runner` on `[fleet.<n>]`:

```toml
[fleet.app]
nightly = "mirror:github"       # "local" | "runners:<tag>" | "mirror:<name>" | "off"
nightly_runner = "ubuntu-latest"

[[fleet.app.mirror]]
name = "github"
url = "https://github.com/owner/app"
watch = ["push", "nightly"]
nightly_workflow = "nightly.yml"

[[fleet.app.mirror]]
name = "gitlab"
url = "git@gitlab.com:group/app.git"
watch = []                      # push-only standby mirror: ignored by `drover mirror watch`
```

```text
$ drover mirror ci app
app: nightly mirror:github
  github: watch push, nightly
  gitlab: watch none
app github   release  staging  build-image   red     2 runs  since 4f1c2aa  #2861 fix(1)   <run url>
app github   release  staging  test          green           at 9be01d3
app github   release  main     build-image   green           at 77a0c1e
app github   nightly  staging  soak          red     1 night since 9be01d3  (desk told)    <run url>
```

`--json` returns `{"fleet", "nightly", "mirrors", "jobs"}`. `drover mirror status <fleet>` also prints the active
`nightly` target and each mirror's `watch` roles (and includes `watch` and `nightly` on each JSON mirror entry).

The desk thread gets one line when an issue is filed, through the same door a lane's ask uses:

```text
release: app build-image red at 4f1c2aa on gitlab (staging), filed #2861 on top of the queue: <run url>
```

The owner gets a card in two cases only, each once per episode:

```text
#2861 release fix is stuck: <the STUCK reason, as today>            [one more round] [park]
release red 4h: app build-image on gitlab (staging, main) since 4f1c2aa · #2861 fix(2) · <run url>
```

`drover waiting` shows a merged watch issue until its run is green:

```text
app #2861 waits on: release run of build-image on staging (gitlab)
```

That line is written through `promise::Say`, like every waiting line.

## The filed issue

```markdown
release: app build-image red at 4f1c2aa

The job `build-image` failed twice on `app`'s `staging` branch on the mirror `gitlab` (#2850).

- Run: <run url> (attempt 2)
- Step: `docker build`
- First error: `error: package `newcrate` is not a member of the workspace`
- PRs since the last green run (9be01d3): #2841, #2843, #2847

<details><summary>Log tail</summary>
…60 lines…
</details>

## Acceptance Criteria
- The job `build-image` is green on `staging` on the mirror `gitlab`.
- A cheap PR-time check that would have caught this failure is added. Where none is cheap, the PR body says
  why under `## Prevention`.

## Later failures
- 2026-12-12 14:02 staging 5aa93b0: same step, same first error. <run url>
- 2026-12-12 15:40 main 77a0c1e: step `docker push`, `denied: requested access to the resource is denied`. <run url>
```

The fix PR goes to the integration branch like any other. `## Later failures` is the only part drover rewrites;
it holds the last 10 lines. The lane working the issue is not interrupted by a later failure.

## The timer

```rust
pass.step("mirror-ci");
crate::ci::tick(ctx, cfg, &pass, out);
```

`ci::tick` starts `drover mirror watch <fleet>` detached for each fleet not paused that has a watched mirror and
whose last poll is older than `[limits] mirror_ci_poll_secs`. It is the mirror step's pattern: its own process, its
own `mirror-ci-<fleet>.lock`, never in a drive pass.

## One poll, as the code reads

```rust
pub fn step(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    for m in &f.mirror {
        let Some(ci) = ci::of(r, ctx, fleet, m) else { continue };
        for watch in ci::watches(f) {
            for branch in watch.branches(f) {
                let seen = ci.newest(&branch, watch.trigger)?;
                let episodes = Episodes::read(&working(&ctx.state)?, fleet, watch.name, &m.name);
                for effect in episode::step(&episodes, &seen, watch, ctx.now, &cfg.limits) {
                    effects::apply(ctx, cfg, r, out, (fleet, m, &ci), effect)?;
                }
            }
        }
    }
    Ok(())
}
```

`episode::step` is pure: events and one branch's newest run in, effects out. Every test of the rules runs it with
no runner at all.

## An adapter, as the watch calls it

```rust
let runs = ci.adapter.runs(&ci.call, "staging", Trigger::Push, 5)?;
let jobs = ci.adapter.jobs(&ci.call, &runs[0])?;
let cause = ci.adapter.cause(&ci.call, &jobs[2])?;
ci.adapter.rerun(&ci.call, &jobs[2])?;
```

## `drover merge`, for a watch's issue

```rust
if ci::awaits_green(&events, fleet, n) {
    evidence_comment(…)?;
} else {
    evidence_and_close(…)?;
}
```

The PR merges and the issue's state is `merged` as for any issue. Only the tracker's close waits.

## The nightly job's check (#2785, slice 5)

```rust
pub fn nightly(…) -> Result<i32> {
    if !f.local_nightly && ci::watched(f) {
        return ci::report(ctx, out, fleet, "nightly");
    }
    …
}
```

`ci::report` prints the watch's rows and exits 0: the watch owns the standing issue, so the `nightly` job files
nothing for such a fleet.

## Tests

`crates/serve/tests/mirror_ci.rs` drives `drover mirror watch` with the fake runner answering the host CLI's argv
from `fixtures/ci/<host>/<scenario>/`. Each host has the same six scenarios: `green`, `red`, `red-then-green`,
`infra`, `dedupe`, `close-on-green`. The rules themselves (`episode::step`) have table tests beside the code.

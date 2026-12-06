# shared-build-cache: the callers, first (#2337)

Three callers. Each sketch is how the code reads after its slice (`issues.md`).

## 1. The run loop holds one working copy

```rust
// pipelines/run.rs
let start = match (plan.alone(), run.cold) {
    (true, _) => Start::Alone,        // a part with `secrets` or `approve`, or no `heavy` part: its own checkout, removed after
    (_, true) => Start::Cold,         // `forge rerun`, or the retry after Infra::Slot
    _ => Start::Warm,
};
let co = match Checkout::make(ctx, r, &home, &run, start)? {
    Made::Wait => return Ok(End::Waits("no free working copy".into())),   // stays queued; no try counted
    Made::Held(co) => co,
};
for part in &plan.parts {
    match place::run(r, &co, timed_out, || command(part, &co))? {
        Outcome::Green(ran) => results::record(ctx, &key(part), &ran)?,
        Outcome::Red(ran) => match co.sign(&part.log).filter(|_| start == Start::Warm) {
            Some(why) => {
                co.release(r, Used::Drop(why.clone()));
                return Ok(End::Infra(Infra::Slot(why)));                  // queued again, cold
            }
            None => reds.push(ran),
        },
        Outcome::Infra(why) => {
            co.release(r, Used::Keep);
            return Ok(End::Infra(why));
        }
    }
}
co.release(r, Used::Keep);
```

- The run takes the slot once. Its steps read what earlier steps left, and no other run can build into it between
  two of them.
- `release(Used::Keep)` is the same call for green and red. A red run's build is as good a start as a green one's:
  cargo and git decide what the next run rebuilds.

## 2. A part's command names no build folder

```rust
// pipelines/place.rs, for a part on the Mini
let env = co.env(cfg);                       // RUSTC_WRAPPER, SCCACHE_DIR, …; for swift_build the two Swift folders
let sh = format!("cd {dir} || exit 1\n{exports}{line} >> \"$1\" 2>&1 < /dev/null", dir = q(&co.dir));

// gatekeeper.rs: the line of one gate in CI
format!("{CHECK} --gate '{id}' --base '{base}' --pr-body {BODY} --results '{results}'")
```

- cargo builds in `co/target`, where it builds in any clone. A gate that reads `target/nextest/ci/junit.xml` or
  writes `target/demo-site` finds its own files and never an older run's.
- On a cold start, and in a release (a plan with a `secrets` or `approve` part; owner, 2026-12-06), `env` sets
  `RUSTC_WRAPPER` to the empty string: cargo then uses no wrapper.
- The step's log says which slot and how warm:

```text
# drover check gates at 1a2b3c4 on mini: ./.gatekeeper/run check
# drover slot 0: warm from issue-2456 at f1e4952
```

## 3. A new lane starts from an idle slot

```rust
// spawn.rs, where clone_warm was
let cloned = pipelines::cache::lend(ctx, r, fleet)                 // the newest idle slot, locked until `lent` drops
    .and_then(|lent| warm::clone_into(r, &lent.build_dirs(), &target, &p.worktree, &["incremental"]).ok());
emit(ctx, working(agent, "build-cloned", cloned_data(&cloned)))?;
```

- `clone_into` clones, then touches every tracked file of the lane's worktree. The lane's first build therefore
  rebuilds the workspace's crates from its own sources and takes only the dependencies from the clone.
- No idle slot, another volume, or a file system without clones: the folder starts empty. Never a full copy, never
  a sibling's folder.
- The lane sees nothing new. Its `CARGO_TARGET_DIR` and scratch folder are as they are.

## What the owner sees

The numbers are examples.

```text
$ drover pipeline show drover 1240
run 1240 check head at 1a2b3c4 success · exit 0
  step gates success exit 0 · slot 0, warm from issue-2456 at f1e4952

$ drover top
pipeline cache 31.2 GB of 80 GB · drover 2 slots 19.4 GB · shed 1 slot 9.8 GB · cooee 1 slot 2.0 GB

$ drover doctor
compiler cache: sccache serves ~/Library/Caches/Mozilla.sccache, [hosts.mini] cache_size names <root>/.cache/sccache: stop it once (`sccache --stop-server`)
```

- A dropped slot is one passive event, `slot-dropped`, with the sign's line. It is no card and no alert: the run
  went on cold.
- `drover forge rerun <fleet> <at>` needs no flag: a rerun is always cold.
- `drover clean --yes` and housekeeping trim slots as they trim the cache today.

## The config lines

```toml
[limits]
check_slots = 3                    # a fleet's warm working copies on a host; `[fleet.<n>] check_slots` overrides
pipeline_cache_max_age_days = 14   # a slot older than this is deleted when idle
pipeline_cache_gb = 80             # as today; the Mini's value for one warm slot per fleet in use

[hosts.mini]
cache_size = "30G"                 # #1641's key: now the compiler cache of CI parts too

[fleet.web]
env = { CARGO_TARGET_DIR = "~/.cache/web/target" }   # refused at load, in `shared_cache` too
```

# shared-build-cache: the measured runs (#2337)

2026-12-06, on the Mini: 12 CPUs, 32 GB, APFS. cargo 1.99.1, sccache 0.20.1, `CARGO_BUILD_JOBS=4` and
`CARGO_PROFILE_DEV_DEBUG=line-tables-only` as every drover lane has. Each run went through a heavy slot beside the
day's lanes and checks: the load average was 15 to 43 for the whole session. One run per row. R0 and R1 are the same
work and differ by 18%, so read a difference under 20% as noise.

GB here is what `du` prints (1024³ bytes).

## The work

drover at `7cc2cf189`. The steps are the cargo commands the `gates` check runs on the Mini today, in the gates'
order, without the gates' own scripts around them:

| Step | Command | The gate it stands for |
|---|---|---|
| clippy-lib | `cargo clippy --workspace --all-features --locked` | `rust/clippy`, first step |
| clippy-tests | `cargo clippy --workspace --tests --all-features --locked -- -A clippy::unwrap_used …` (the gate's six `-A`) | `rust/clippy`, second step |
| bin | `cargo build --locked --bin drover` | `local/append-only`, `local/demo-leak`, `local/ui-audit` (`cargo run --bin drover`) |
| ts-test | `cargo test --locked -p drover-server --features ts --no-run` | `local/ts-types` |
| ui-tests | `cargo test --locked -p drover --no-run --test page --test verify_browser …` (11 test targets) | the `ui` and `ui-webkit` gates |

The four test shards and coverage are not in it: the local check skips them (`README.md`, Seen on the way).

## drover: seconds per step

| Run | Build folder | Checkout | Compiler cache | clippy-lib | clippy-tests | bin | ts-test | ui-tests | Total |
|---|---|---|---|---|---|---|---|---|---|
| R0 | empty | the lane's worktree | off | 29 | 48 | 37 | 48 | 5 | **167** |
| R1 | empty | the lane's worktree | on, empty | 40 | 63 | 49 | 40 | 5 | **197** |
| R2 | empty | a second checkout | on, filled by R1 | 26 | 56 | 29 | 25 | 4 | **140** |
| R3 | a clone of R0's | the second checkout, made after R0 | off | 23 | 63 | 32 | 39 | 7 | **164** |
| R3, again | a new clone of R0's | the same | off | 26 | 51 | 31 | 45 | 11 | **164** |
| R4a | R3's | the same, nothing changed | off | 25 | 41 | 0 | 1 | 0 | **67** |
| R4c | R3's | the same, every source file touched | off | 19 | 31 | 6 | 7 | 3 | **66** |
| R4b | R3's | the same, moved by `git checkout` three merges back (19 files differ, 10 in `crates/core`) | off | 15 | 40 | 21 | 27 | 5 | **108** |
| R4b, forward | R3's | the same, moved back to the head | off | 21 | 52 | 26 | 28 | 6 | **133** |

What the rows say:

- **Dependencies are a small part of drover's build.** A folder with every dependency built (R3) saves 3 s of 167.
  The compiler cache on an empty folder (R2) saves more, 16% against R0, and 29% against R1, which ran
  just before it.
- **Path matters more than dependencies.** R3 and R4c do the same work: every crate of the workspace is rebuilt
  because every source file is newer than the build. At a new path (R3) `bin`, `ts-test` and `ui-tests` take 78 s; at
  the path of the last build (R4c) they take 16 s. rustc reuses its incremental state only at the same path.
- **A working copy that git moves** (R4b) rebuilds what the diff reaches. Nearly every drover PR touches
  `crates/core`, which every other crate needs, so the gain is 20 to 35%, not 90%.
- **clippy is 66 s of every run**, the unchanged one too (R4a). Its two steps pass different arguments, cargo
  records the arguments, and each step rebuilds what the other built.

## drover: disk

| What | GB |
|---|---|
| a build folder after the five steps (R0, R1, R2) | 5.9, 5.9, 5.8 |
| the compiler cache after R1; after R2 | 0.16; 0.23 (245 hits of 299 on R2) |
| the clone, right after `cp -cR` (2 s, 12,625 files) | about 0: free disk moved 0.3 GB, other lanes wrote in the same seconds |
| written by the clone's first build (R3, again) | 5.6 |
| left of the clone after it | 4.2, of which 3.0 are rustc's old incremental sessions, dead at a new path, and 1.2 are dependencies |
| the working copy's build folder after R3, R4a, R4c and both R4b | 9.3, 9.3, 8.8, 9.1, 9.6 |
| a build of every test binary (`cargo build --workspace --tests`), stopped after 3 minutes | 21, and growing |

A copy-on-write clone costs nothing until the build runs, then nearly a whole folder: 1.2 GB of 5.9 stay shared.
`du` counts a clone in full, and for a built clone that is close to the truth.

## The two proofs against one shared folder

**It gives one checkout another's build.** The second checkout had one line edited (a help text) and built the
binary into the folder. Then the lane's worktree, unedited, built the same binary into the same folder:

```text
other checkout:  Compiling drover-core … drover       Finished in 6.73s
lane worktree:   Finished `dev` profile in 0.71s       (0 crates compiled)
lane worktree's binary:  drover spawn --help  →  --dry-run      MARKER2337 from the other checkout
```

cargo decides by file times, and its names for a workspace's crates do not include the checkout's path. The lane's
files were older than the other checkout's build, so cargo took that build as its own. Nothing failed.

**It makes builds take turns.** Two builds of the binary into one folder, the second started 2 s after the first:

```text
first:   Finished in 9.27s
second:  Blocking waiting for file lock on build directory
second:  Finished in 7.30s      (its own work is under 1 s)
```

## An app fleet

A private app repo: 790 locked crates, 4 of its own. `cargo check --workspace --all-targets --locked`, the same
host and settings. Its full build was not run: its build folder is 40 GB (#2337) and the disk had 48 to 78 GB free.

| Run | Build folder | Checkout | Compiler cache | Total | Disk |
|---|---|---|---|---|---|
| S1 | empty | a clone of the repo | on, empty | **139 s** | 2.6 GB, cache 0.24 GB |
| S2 | empty | a second clone | on, filled by S1 | **90 s** | 2.6 GB; 634 hits of 861 |
| S3 | a clone of S1's | the second clone | off | **30 s** | 3.8 GB after it |
| S4 | S3's | the same, every source file touched | off | **13 s** | |
| S5 | S3's | the same, nothing changed | off | **3 s** | |

Here dependencies are most of the build, and the order is the same as for drover: the compiler cache helps (35%),
a built folder helps more (78%), and a working copy that stays in place helps most (91 to 98%).

## Other tools

- `npm --prefix web ci` for drover's page: 1 s from the host's npm cache, 40 MB of `node_modules`. Twice the same.
- Not measured: Swift and Xcode builds (one `xcodebuild` at a time on this host), pnpm on the app fleet, a release
  build.

## The host today

| What | Value |
|---|---|
| lanes' build folders, `<root>/.build/<agent>`, at 16:22 | 15 folders, 3.8 to 6.4 GB for a drover lane, about 60 GB in all |
| a running check's own `target/`, in `check-<fleet>-<run>-…` | drover 2.1 and 8.0 GB, shed 7.6 and 9.6 GB; counted by no budget |
| `<cache>` (the pipeline cache) | 0 GB: the old keys are trimmed, and no gate builds there |
| the compiler cache | 10 GB of its 10 GB cap; 81% hits on Rust; 77,722 of 147,083 calls not cacheable (incremental crates, binaries) |
| free disk during the session | 104 GB at the start, 48 GB at the lowest |
| run 1218, a green check at `056012e` | 52 gates: 28 answered from records ("lane run at 056012e"), 24 run; `cache reads ["host"] writes ["host"]` |

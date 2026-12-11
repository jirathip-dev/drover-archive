/// The verdict.md shape a refusal of `drover verdict` expects, as a filled-in example.
pub fn of(code: &str) -> &'static str {
    match code {
        "NO_REPRO" => NO_REPRO,
        "NO_PROOF" => NO_PROOF,
        "NO_BASELINE" => NO_BASELINE,
        "OUT_OF_SCOPE" => OUT_OF_SCOPE,
        "PAPERWORK" => PAPERWORK,
        "TESTS_CHANGED" => TESTS_CHANGED,
        _ => "",
    }
}

const NO_REPRO: &str = r"A PASS on a `--repro` issue carries one of these blocks.

`Repro: run`: the test command fenced, its failing output on the base plus commit 1 fenced, then its passing output at the head fenced:

    Repro: run
    ```
    cargo test -p drover-serve --test meter meter_total
    ```
    Base plus commit 1:
    ```
    test meter_total ... FAILED
    test result: FAILED. 0 passed; 1 failed
    ```
    Head:
    ```
    test meter_total ... ok
    test result: ok. 1 passed; 0 failed
    ```

`Repro: verify`, only when the PR body has a `## Repro` section and the fleet has a verify role: its reason quoted on a `>` line, word for word:

    Repro: verify
    > The bug shows only on the 390 px board sheet; no cheap test drives it.
";

const NO_PROOF: &str = r"Each blocking finding has a `Proof:` block right under it, `Proof: run` or `Proof: spec`:

    - blocking [ac] crates/core/src/gate.rs:212: a refused verdict logs no event
      Proof: run
      ```
      cargo test -p drover-serve --test proof refused_verdict_logs
      ```
      ```
      test result: FAILED. 0 passed; 1 failed
      ```
    - blocking [ac] roles/brief-rev.md:18: the brief never names the lint
      Proof: spec
      > the rev briefs tell the reviewer to run it before `drover verdict`
      roles/brief-rev.md:18
";

const NO_BASELINE: &str = r"A PASS on a `--perf` issue: the PR's first commit message names its `baseline`, and verdict.md carries a `Perf:` block:

    Perf:
    ```
    hyperfine --warmup 1 --runs 5 'drover status'
    ```
    Before (base): 412 ms ± 9 ms; after (head): 118 ms ± 4 ms: 3.5x faster.
    5 runs each, warm-up discarded, same machine, nothing else heavy running.
";

const OUT_OF_SCOPE: &str = r"A blocker is tagged `[ac]`, `[amendment]`, `[rules]`, `[parity]`, `[for-humans]`, `[trailer]`, `[ci]`, `[dead-control]` or a form category; any other finding is a follow-up line:

    - blocking [ac] crates/core/src/gate.rs:212: the lint exits 0 on a refused verdict
    - follow-up [naming] crates/core/src/gate.rs:240: `fit` could say what it checks
";

const PAPERWORK: &str = r"The PR body's sha anchor, `## For humans` and formatting are `drover turn done`'s gate, never a blocker; formatter layout is never a finding. Drop the line or make it a note:

    - non-blocking: the PR body's evidence names an older head
";

const TESTS_CHANGED: &str = r"A `--refactor` PR keeps its tests: their diff is empty or moves and renames only. A PR that edits them is a FAIL, not a PASS:

    FAIL
    - blocking [ac] crates/serve/tests/meter.rs:40: a `--refactor` PR edits a test's assertion
      Proof: spec
      > Behaviour unchanged: tests only moved or renamed
      crates/serve/tests/meter.rs:40
";

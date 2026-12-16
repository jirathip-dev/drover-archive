# arch-check (#734)

`drover arch-check [--config .drover/arch.toml]` is a fast static check every fleet repo runs in CI. It scans
Rust and TypeScript sources (and any file a `[[ban]]` names) as plain text (no compiler) and prints each violation as `file:line: why`, exiting 1 on
any. A repo with no config has nothing to check (exit 0). Paths are globs from the repo root (`**` any depth, `*`
inside one folder); `target*`, `node_modules` and dot folders no `[[ban]]` path starts with are skipped.

```toml
# A layer's files, the names other code uses it by, and the layers it may use. Rust: any `a::b` path on a line
# (and one `use a::{b, c}` group) under a `mods` name. TypeScript: an `import`/`export … from`/`require` module,
# a relative one resolved to a path and matched against `paths` (with `.ts`, `.tsx`, `/index.ts`).
[[layer]]
name = "core"
paths = ["crates/core/src/**"]
mods = ["drover_core"]
may_use = []
exclude = ["**/*.test.*", "**/__tests__/**"] # files this entry does not check: non-test source only

[[layer]]
name = "server"
paths = ["crates/server/src/**"]
mods = ["drover_server"]
may_use = ["core"]

# A substring that may appear only in its exceptions, in any file its paths match (`.yml`, `.mjs`, `.sql`, …).
# `//` comment lines (in Rust, TypeScript, JavaScript and other `//` languages) are skipped unless `comments = true`.
[[ban]]
pattern = "Command::new"
paths = ["crates/*/src/**"]
except = ["crates/core/src/runner.rs"]
reason = "#713: spawn processes through the Runner"

[[ban]]
pattern = "@ts-expect-error"
paths = ["web/src/**"]
reason = "type it instead"
comments = true

[[ban]]
pattern = "run: exit 1"
paths = [".github/workflows/*.yml"]
reason = "a failing step says why"

# `ignore_case = true` matches the pattern in any case (#806: `Codex` and `CODEX_HOME` as well as `codex`).
[[ban]]
pattern = "codex"
paths = ["crates/*/src/**"]
except = ["crates/core/src/providers/**"]
reason = "core never names a provider"
comments = true
ignore_case = true

# Size limits per glob. A file or function over one fails unless the baseline lists its name,
# so only new offenders fail.
[[size]]
paths = ["crates/*/src/**/*.rs"]
max_file_lines = 2000
max_fn_lines = 150
exclude = ["**/tests/**"]

baseline = ".drover/arch-baseline.txt" # the default
```

`drover arch-check --write-baseline` writes today's offenders to the baseline, one `<file>` or
`<file>:<fn>` name a line (#2943: names only; an old `<name> <lines>` line still reads, its number ignored), and today's layer crossings, one `<file> -> <layer>` a line: a listed crossing passes,
any other fails. Once the baseline lists crossings they may only shrink: `--write-baseline` drops fixed ones and
exits 1 naming each new one instead of adding it. A function runs from its `fn` / `function` / `const f = (…) => {` line to the first
later line at its indent starting with `}`, so the source must be formatted.

#1650, #2943: baselines only shrink. With `--base`, a listed file or function the diff touches (any changed line in
the file; for a function, a changed line inside it) fails unless it is now shorter than at the base (`git show
<base>:<file>`, measured the same way); the baseline file is not edited for that. A listed name no longer over its
limit fails as stale until the same PR deletes it, so the list only shrinks; drover's own baseline is `frozen`. Retired code (a compat shim, a "for one release" alias, a
retired key or route) carries `remove-by: YYYY-MM-DD` on one of its lines, a `///` or `// TODO(#N)`; every checked
file is scanned, and a marker whose date has passed fails until the code is deleted.

## Comments and docs (#735)

```toml
# A comment line added since --base fails (Rust and TypeScript `//`, `/* */`), but `// SAFETY:` right above an
# `unsafe` line, `// TODO(#N)` and one `///` or one-line `/** */` on a `pub`/`export` item. Old lines are never judged.
# #807: "strict" judges every line of every file the same way, with or without --base.
[comments]
policy = "off" # "on": no check; "strict": every line
except = ["assets/types/**"] # generated files

# Every repo path, `path:line`, link and (with cli = true) `drover …` command and flag in these docs must exist.
# With --pr-body, a changed `name:` line in a watched file needs a changed doc line naming it (`name` or `name-with-dashes`),
# or `no doc: <why>` in the PR body.
[docs]
paths = ["docs/**/*.md", "README.md"]
watch = ["crates/core/src/cli.rs", "crates/core/src/config.rs", "crates/api/src/api.rs"]
skip = [".drover/**"] # paths that are each fleet repo's, not this one's
cli = true
```

A path counts when its first folder exists at the repo root (`../` ones from the doc's folder); fenced blocks are
skipped. CI runs `drover arch-check --base HEAD^1 --pr-body <body>` on a pull request (checkout `fetch-depth: 2`,
so `HEAD^1` is the base). The reason for a non-obvious line goes in the PR body, never in a comment. `drover turn
done` runs arch-check in the lane's worktree too (#1362), so a violation refuses the `done` before any review.

## Frozen lists, collected folders and generated files (#890)

A central list every feature appends a line to is where parallel PRs collide: turn it into a folder with one file
per entry, then freeze the list.

```toml
# Top-level keys, before any [table]. With --base, a line a PR adds to a frozen list fails, naming the file, the
# line and the collected folder to use instead; a removed or edited line passes.
frozen = ["src/registry.rs"]
# Files that must match what `generate` writes: the check runs it, fails on any difference and restores the file.
generated = ["assets/types/board.ts"]
generate = "just types"

# A collected folder (`glob` defaults to `*`): a new file there always passes, even under a frozen glob.
[[collect]]
dir = "src/features"
glob = "*.rs"
```

This repo lists every built file `generated` with `generate = "just gen"` (#1147): the TS types, `web/dist`,
`docs/workflow.md` and the brief goldens. When one conflicts in an update round, take either side, run `just gen` and
commit; never merge it by hand.

A frozen or generated file counts as converted: `drover hotspots` leaves it out. So does a `shared` one (#1147):

```toml
# Files many PRs touch by nature (code, not a list): off the hot list and out of the serial rule. Each must fall under
# a `[[size]]` rule, or the check fails; its baseline keeps it from growing. Only an ADR adds a line.
shared = ["src/engine.rs", "tests/**"]
```

The lesson lane turns a repeated layer crossing or banned call into a `[[layer]]` or `[[ban]]` entry.

## Seams (#2346)

Once a scattered concept is pulled into one module, a `[[seam]]` keeps it there: a line matching `pattern` outside
`owner` is reported as `seam <name>: <file>:<line>: use <owner>: <why>`. With `--base` only the lines the diff adds
are judged, so an existing scatter does not turn CI red when a rule lands; without it every match is reported.

```toml
[[seam]]
name = "gh"                            # the concept
pattern = '\bgh (pr|issue|api)\b'      # matched per line
owner = ["crates/core/src/forge/**"]   # globs allowed to match it; empty: no module may
paths = ["crates/*/src/**"]            # optional: the files it judges (default every source file, the `//` languages)
why = "#2346: the forge layer owns gh" # optional, printed with a finding
ignore_case = false                    # optional
shadow = true                          # optional: reported as `shadow seam …`, never failing
```

`pattern` is a regex subset: literals, `.`, `[…]` classes and ranges, `\d \w \s \b`, `\` before punctuation,
`( | )`, `(?: )`, `* + ?`, `^ $`. Anything else, a bad regex, or an `owner` glob that matches no file is a config
error naming the seam, never a silent pass. `//` comment lines are skipped, and `#[cfg(test)]` blocks inside a
source file are not told apart: leave test folders out with `paths`. A new seam starts with `shadow = true`; once
it has run clean on real PRs (no `shadow seam` line a reviewer had to excuse), deleting `shadow` makes it gate.

Another repo's CI runs it with the reusable workflow:

```yaml
jobs:
  arch-check:
    uses: <owner>/drover/.github/workflows/arch-check.yml@staging
```

## Playbooks: `--perf` and `--refactor`

- `queue add N --perf`: impl's first commit (message starting `baseline:`) records the measuring command and its
  numbers; rev's PASS carries a `Perf:` block with before/after by the same command, the improvement and the
  benchmark checklist (repeat runs, noise). Without either, `drover verdict` refuses the PASS `NO_BASELINE`.
- `queue add N --refactor`: behaviour is unchanged, so tests only move or get renamed. A PASS on a PR whose test
  files (`test`/`tests`/`__tests__` folders, `.test.`, `.spec.`, `_test.` names) gain or lose lines other than
  moved ones is refused `TESTS_CHANGED`.

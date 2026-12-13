# Shapes

Sketches for the impl lane: the names and fields are the contract, the bodies are not.

## `sensitive_paths` (core, `security.rs`, new)

```rust
/// A fleet's security-sensitive files as repo-relative globs; empty: its rev briefs carry no security section.
#[derive(Debug, Clone, Default)]
pub struct SensitivePaths(Vec<String>);

impl<'de> Deserialize<'de> for SensitivePaths { /* a list of strings, each through `entry` */ }

/// A glob the list takes: not empty, no leading `/`, no `..` part, no `\`, no control character.
fn entry(g: &str) -> Result<(), String>;

impl SensitivePaths {
    pub fn is_empty(&self) -> bool;
    pub fn globs(&self) -> &[String];
    /// The files of `files` a glob matches, in `files`' order (`config::glob`).
    pub fn hits<'a>(&self, files: &'a [String]) -> Vec<&'a str>;
}
```

```rust
// config.rs, on Fleet, beside ui_paths
/// Globs of security-sensitive files: a PR touching one gets rev's security section.
#[serde(default)]
pub sensitive_paths: crate::security::SensitivePaths,
```

The check runs in the type's `Deserialize`, so a wrong list cannot be built and `Config::parse` (over its size
limit) is not touched. The load error reads `fleet.<n>.sensitive_paths: "<entry>" is a repo-relative glob: no
leading /, no .., no \`.

## Rev's section

```rust
/// Rev's brief section for a PR changing `files`: `roles/brief-security-rev.md` naming the matched files (the first 20, then a count); None when none matches.
pub fn section(paths: &SensitivePaths, files: &[String]) -> Option<String>;
```

`roles/brief-security-rev.md` has one placeholder, `{files}`. Its text is the block in [README.md](README.md).

## The proof rule (`gate.rs`)

```rust
pub const BLOCKING: [&str; 9] = ["ac", "amendment", "rules", "parity", "for-humans", "trailer", "ci", "dead-control", "security"];

/// The kinds whose blocker needs `Proof: run` with a fenced command and a fenced output: no `Proof: spec`, no screenshot.
const RUN_ONLY: [&str; 1] = ["security"];

/// What a Proof block must be.
#[derive(Clone, Copy)]
pub(crate) enum Need {
    Any,
    Run,
}

fn unproven(ls: &[&str], need: Need) -> Option<&'static str>;

/// A finding write-up's Proof block under `Need::Run`: what is wrong with it, None when well formed.
pub(crate) fn run_proof(text: &str) -> Option<&'static str>;
```

| The block under a `blocking [security]` line | `Need::Any` (every other kind) | `Need::Run` |
|---|---|---|
| none | `no Proof block` | `no Proof block` |
| `Proof: run`, fenced command, fenced output | ok | ok |
| `Proof: run`, fenced command, no output | `run proof has no output` | the same |
| `Proof: run` naming a `.png`, `.jpg` or `.webp` | ok | `a [security] proof is a command and its output, not a screenshot` |
| `Proof: spec`, quote and `file:line` | ok | `a [security] blocker needs Proof: run; without one it is a follow-up [security]` |

`no_proof` picks `Need::Run` when the finding's tag is in `RUN_ONLY`. The refusal stays `NO_PROOF`, naming each
finding with its reason, as today. `verdict` (the function over its size limit) is not touched.

## A finding (`security.rs`)

```rust
/// What kind of flaw a finding is; with its file, what makes two findings the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Class {
    Injection,
    AuthBypass,
    SecretLeak,
    PathTraversal,
    UnsafeShell,
    MissingGuard,
    Other,
}

/// A proven finding as the lane hands it in: built only by `read`, so it always has a tracked file and a run proof.
pub struct Finding {
    class: Class,
    path: String,
    text: String,
}

impl Finding {
    /// `NO_PROOF` unless `text` carries a well-formed run proof; an error when `path` is no file on the integration head.
    pub fn read(r: &dyn Runner, f: &Fleet, class: Class, path: &str, file: &Path) -> Result<Finding>;
    /// `security: <class> in <path>`.
    pub fn title(&self) -> String;
}

/// `drover security file <fleet> --class <class> --at <path> --finding <file>`.
#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    cmd: Verb,
}

/// The open issue filed for `finding`'s class and path: the last `security-filed` naming both whose target is not done.
fn open(events: &Log, fleet: &str, finding: &Finding) -> Option<u64>;
```

The finding issue's body, built by the verb:

```markdown
A `security` scan (<fleet>#<scan issue>) proved this on `<integration>` at <sha7>.

<the write-up, as handed in>

1. Your first commit is a failing test made from the proof above.
2. Fix it at the root cause. Check the same flaw in the code beside it.
```

## The job entry (`roles/jobs/security.toml`, new)

```toml
every = "off"
title = "security scan: {fleet} {date}"
body = """
A security scan of `{fleet}`'s `{integration}` branch, worked by a `security` lane (#2164).

1. Read the code: the sensitive files your brief names first, then what they call, then the rest.
2. Follow outside input from where it enters: a CLI argument, a route, a file, issue or PR text, hook input.
3. For each candidate answer: can outside input reach it, can it be exploited, what is the impact. Drop one that
   cannot be reached.
4. Prove each one left with a run in your own worktree: the command and its output. Never the live server,
   another host or a real secret. One you cannot prove is dropped.
5. File each proven one: `drover security file {fleet} --class <class> --at <path> --finding <file>`. It skips a
   finding whose issue is open and refuses one without a run proof.
6. End with `drover done --no-change "<n> confirmed, <m> dropped" {fleet} <this issue>`."""
role = "security"
empty = "nothing confirmed"
```

No new key on `Job`. `{date}` in the title means one scan a day at most: a second run that day is "a title that
exists".

## The event

| Kind | On | Data | Passive |
|---|---|---|---|
| `security-filed` | the scan issue | `{target, class, path, title, lane, undo}` | yes |

It moves no issue, so it has no flow row. `undo` is the tracker's close command for `target`, so the scan issue's
closing comment lists it, as it does for triage's changes. The finding issue's own life starts with the queue's
`add` event (`top`, `repro`).

## Refusals

| Code | Where | When | New |
|---|---|---|---|
| `NO_PROOF` | `drover verdict` | a `[security]` blocker with `Proof: spec`, a screenshot, or a malformed run proof | no, a new reason |
| `NO_PROOF` | `drover security file` | the write-up has no well-formed run proof | no, a new place |
| `ORCHESTRATOR_ONLY` | the hook | `drover security file` from a lane that is no `security` lane | no |
| `PUBLIC_FINDING` | `drover security file` | the fleet's repo is public | yes, if the owner takes the recommendation |

`roles/usage/30-refusals/NO_PROOF.md` gains both reasons; `OUT_OF_SCOPE.md` gains `[security]` in its list.

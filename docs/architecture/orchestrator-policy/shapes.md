# Data shapes (#2572)

## The files

| file | who writes | who reads | cap |
|---|---|---|---|
| `<config dir>/policy.md` | the owner; a `--policy` proposal's apply | `policy::load` | 16 KB |
| `<config dir>/policy.md.bak-<time>` | apply | the owner | |
| `<repo>/.drover/orchestrator.md` at the integration head | a merged PR | `policy::load` | 16 KB |
| `roles/orchestrator/policy.md` | a drover release | `policy::load`, when the owner has no file | |
| `<state>/proposals/<id>.md`, `<id>.base.md` | `config propose --policy` | apply | |

## Types (core)

```rust
/// Whose policy is wanted: every repo's (a global thread), or one fleet's.
pub enum Scope<'a> {
    All,
    Fleet(&'a str),
}

/// One text layer and where it came from, as its heading shows it.
pub struct Layer {
    pub source: Source,
    pub text: String,
}

pub enum Source {
    Default,
    Owner { path: PathBuf },
    Legacy { path: PathBuf },
    Repo { fleet: String, branch: String, sha7: String },
    TooLong { what: String, bytes: usize },
}

/// The layers in print order. It has no accessor but `render`: nothing can ask it a question.
pub struct Policy {
    layers: Vec<Layer>,
}

impl Policy {
    pub fn load(ctx: &Ctx, cfg: &Config, r: &dyn Runner, scope: Scope) -> Policy;
    pub fn render(&self) -> String;
}
```

`render` always ends with `hard_no::block()`. `Scope::All` never yields a `Source::Repo` layer.

```rust
/// One act drover refuses whatever any file says.
pub struct HardNo {
    pub topic: &'static str,
    pub words: &'static str,
    pub codes: &'static [&'static str],
    pub says: &'static str,
}

pub const HARD_NOS: &[HardNo] = &[/* spend, secrets, merge overrides, prod data, main */];

pub fn named(text: &str) -> Option<&'static str>;
pub fn block() -> String;
pub fn line() -> String;
```

`named` is today's `owner_gate::owners`, moved; a `$` still names spend. A unit law: every code in `codes` is a
refusal code the usage doc lists.

```rust
/// What a proposal replaces.
pub enum Target {
    Fleet,
    Policy,
}
```

## Events (changes only)

- `config-propose` gains `"file": "policy"` (absent: fleet.toml, so old rows read as before). `id`, `base`, `sha`,
  `diff`, `thread` are unchanged.
- `config-settled` is unchanged; its thread line starts `policy c12 …` for a policy proposal.
- `needs-decision` from `--thread` on a global thread has `fleet: "all"`. No new field.

## CLI (changes only)

```
drover policy show [FLEET]                                   read-only, any orchestrator or the owner
drover config propose <THREAD> <FILE> --base <SHA> --policy  the file is the whole new policy.md
drover ask <FLEET> … --thread <T>                            FLEET must be T's repo (`all` for a global thread)
```

`--policy` with `--rollout` is `BAD_VALUE`.

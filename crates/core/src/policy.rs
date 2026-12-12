use crate::config::{expand, Config};
use crate::hard_no::REPO_FILE;
use crate::runner::{ok, Runner};
use crate::Ctx;
use anyhow::Result;
use std::path::PathBuf;

/// The most bytes of owner or repo text a brief carries.
pub const MAX_BYTES: usize = 16 * 1024;

const DEFAULT: &str = include_str!("../roles/orchestrator/policy.md");

/// Whose policy is wanted: every repo's (a global thread), or one fleet's.
#[derive(Clone, Copy)]
pub enum Scope<'a> {
    All,
    Fleet(&'a str),
}

impl<'a> Scope<'a> {
    /// A thread's scope from its fleet: `all` is every repo's.
    pub fn of(fleet: &'a str) -> Self {
        if fleet == "all" {
            Scope::All
        } else {
            Scope::Fleet(fleet)
        }
    }
}

enum Source {
    Default,
    Owner(PathBuf),
    Legacy(PathBuf),
    Repo { fleet: String, at: String },
    TooLong { what: String, bytes: usize },
}

struct Layer {
    source: Source,
    text: String,
}

/// The layers in print order. It has no accessor but `render`: nothing can ask it a question.
pub struct Policy {
    layers: Vec<Layer>,
}

/// The owner's policy file, beside fleet.toml.
pub fn path(ctx: &Ctx) -> PathBuf {
    ctx.config.with_file_name("policy.md")
}

/// Why `text` cannot be a policy file, if it cannot: not empty, at most 16 KB.
pub fn invalid(text: &str) -> Option<String> {
    if text.trim().is_empty() {
        return Some("the policy is empty".into());
    }
    (text.len() > MAX_BYTES).then(|| format!("the policy is {} bytes, over the {MAX_BYTES}", text.len()))
}

fn sized(source: Source, what: &str, text: String) -> Layer {
    if text.len() > MAX_BYTES {
        let source = Source::TooLong {
            what: what.into(),
            bytes: text.len(),
        };
        return Layer {
            source,
            text: String::new(),
        };
    }
    Layer { source, text }
}

fn owner(ctx: &Ctx, cfg: &Config) -> Layer {
    let p = path(ctx);
    if let Ok(text) = std::fs::read_to_string(&p) {
        return sized(
            Source::Owner(p.clone()),
            &format!("Owner policy ({})", p.display()),
            text,
        );
    }
    let legacy = cfg.orchestrator.instructions.as_deref().map(expand);
    if let Some((l, text)) = legacy.and_then(|l| Some((l.clone(), std::fs::read_to_string(&l).ok()?))) {
        let what = format!(
            "Owner policy ({}, the legacy `[orchestrator] instructions`)",
            l.display()
        );
        return sized(Source::Legacy(l), &what, text);
    }
    Layer {
        source: Source::Default,
        text: DEFAULT.into(),
    }
}

fn repo(cfg: &Config, r: &dyn Runner, fleet: &str) -> Option<Layer> {
    let f = cfg.fleet.get(fleet)?;
    let local = f.local_path();
    let rev = format!("origin/{}", f.integration);
    let dir = local.to_string_lossy();
    let text = ok(r, "git", &["-C", &dir, "show", &format!("{rev}:{REPO_FILE}")]).ok()?;
    let sha = ok(r, "git", &["-C", &dir, "rev-parse", "--short=7", &rev]).unwrap_or_default();
    let at = format!("{} {}", f.integration, sha.trim()).trim_end().to_string();
    let what = format!("This repo's file ({fleet}: {REPO_FILE} at {at})");
    let source = Source::Repo {
        fleet: fleet.into(),
        at,
    };
    Some(sized(source, &what, text))
}

impl Policy {
    /// The owner policy (else the legacy `instructions` file, else drover's default), then, for one fleet, its repo file at the integration head.
    pub fn load(ctx: &Ctx, cfg: &Config, r: &dyn Runner, scope: Scope) -> Policy {
        let mut layers = vec![owner(ctx, cfg)];
        if let Scope::Fleet(f) = scope {
            layers.extend(repo(cfg, r, f));
        }
        Policy { layers }
    }

    /// Each layer under its heading, then the hard nos.
    pub fn render(&self) -> String {
        let mut s = String::new();
        for l in &self.layers {
            let head = match &l.source {
                Source::Default => "## Owner policy (drover's default: the owner has no policy.md beside fleet.toml)".into(),
                Source::Owner(p) => format!("## Owner policy ({})", p.display()),
                Source::Legacy(p) => format!(
                    "## Owner policy ({}, the legacy `[orchestrator] instructions`; move it to policy.md beside fleet.toml)",
                    p.display()
                ),
                Source::Repo { fleet, at } => format!(
                    "## This repo's file ({fleet}: {REPO_FILE} at {at})\n\nWhere it disagrees with the owner policy, it wins for {fleet} only."
                ),
                Source::TooLong { what, bytes } => {
                    format!("## {what}\n\nNot carried: {bytes} bytes, over the {MAX_BYTES}-byte cap; the owner shortens it.")
                }
            };
            s += &format!("{head}\n\n");
            if !l.text.trim().is_empty() {
                s += &format!("{}\n\n", l.text.trim_end());
            }
        }
        s + &crate::hard_no::block()
    }
}

/// `drover policy`: the orchestrator's policy, read-only.
#[derive(clap::Subcommand)]
pub enum Cmd {
    #[command(
        about = "#2572: the owner policy, FLEET's `.drover/orchestrator.md` at its integration head (none: every repo's), then the hard nos"
    )]
    Show { fleet: Option<String> },
}

impl Cmd {
    /// Run this `policy` command; its text.
    pub fn run(self, ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> Result<String> {
        match self {
            Cmd::Show { fleet } => {
                if let Some(f) = &fleet {
                    cfg.fleet(f)?;
                }
                let scope = fleet.as_deref().map_or(Scope::All, Scope::of);
                Ok(Policy::load(ctx, cfg, r, scope).render())
            }
        }
    }
}

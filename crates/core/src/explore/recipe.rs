use crate::config::Config;
use crate::gate::refuse;
use crate::Ctx;
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::path::PathBuf;

/// The `## Explore` block of a repo's `.drover/verify.md`, checked at parse.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "lowercase")]
pub enum Recipe {
    Web {
        build: Option<String>,
        seed: String,
        start: String,
        url: String,
        #[serde(default)]
        skip: Vec<String>,
    },
    Swift {
        build: Option<String>,
        seed: Option<String>,
        test: String,
    },
}

impl Recipe {
    /// `web` or `swift`.
    pub fn kind(&self) -> &'static str {
        match self {
            Recipe::Web { .. } => "web",
            Recipe::Swift { .. } => "swift",
        }
    }

    fn texts(&self) -> Vec<&str> {
        match self {
            Recipe::Web {
                build,
                seed,
                start,
                url,
                skip,
            } => {
                let mut t = vec![seed.as_str(), start.as_str(), url.as_str()];
                t.extend(build.as_deref());
                t.extend(skip.iter().map(String::as_str));
                t
            }
            Recipe::Swift { build, seed, test } => {
                let mut t = vec![test.as_str()];
                t.extend(build.as_deref());
                t.extend(seed.as_deref());
                t
            }
        }
    }
}

/// The recipe in verify.md's text: `None` when it has no `## Explore` heading; an error when the heading holds no fenced `toml` block or the block does not parse.
pub fn parse(verify_md: &str) -> Result<Option<Recipe>> {
    let mut lines = verify_md.lines().skip_while(|l| l.trim_end() != "## Explore");
    if lines.next().is_none() {
        return Ok(None);
    }
    let mut section = lines.take_while(|l| !l.starts_with("## "));
    if !section.any(|l| l.trim() == "```toml") {
        bail!("## Explore holds no ```toml block");
    }
    let block: Vec<&str> = section.take_while(|l| l.trim() != "```").collect();
    let recipe = toml::from_str(&block.join("\n")).context("## Explore's toml block")?;
    Ok(Some(recipe))
}

/// What an exploration must never reach: the live state and config folders, and the live serve's ports.
#[derive(Debug, Clone, Default)]
pub struct Live {
    pub dirs: Vec<PathBuf>,
    pub ports: Vec<u16>,
}

impl Live {
    /// This host's live folders and the ports its serves listen on.
    pub fn of(ctx: &Ctx, cfg: &Config) -> Live {
        let dirs = [ctx.state.parent(), ctx.config.parent(), Some(ctx.home.as_path())];
        let mut addrs = vec![
            cfg.serve.addr(),
            cfg.serve.hooks_addr(),
            cfg.self_update.staging_addr.clone(),
        ];
        addrs.extend(cfg.serve.device_addr().map(str::to_string));
        let port = |a: &String| a.rsplit_once(':').and_then(|(_, p)| p.parse().ok());
        Live {
            dirs: dirs.into_iter().flatten().map(PathBuf::from).collect(),
            ports: addrs.iter().filter_map(port).collect(),
        }
    }

    fn forms(&self) -> Vec<String> {
        let home = crate::config::home();
        let mut forms = vec![];
        for d in self.dirs.iter().filter(|d| d.as_os_str().len() > 1 && **d != home) {
            forms.push(d.display().to_string());
            if let Ok(rest) = d.strip_prefix(&home) {
                let rest = rest.display();
                forms.extend([
                    format!("~/{rest}"),
                    format!("$HOME/{rest}"),
                    format!("${{HOME}}/{rest}"),
                ]);
            }
        }
        forms
    }
}

/// `EXPLORE_UNSAFE` when the recipe names a live folder, a live serve's port or a non-loopback host, or its `url` is not a path.
pub fn check(recipe: &Recipe, live: &Live) -> Result<()> {
    let why = |w: String| {
        Err(refuse(
            "EXPLORE_UNSAFE",
            format!("the ## Explore recipe {w}: point it at $EXPLORE_STATE and $EXPLORE_PORT on 127.0.0.1"),
        )
        .into())
    };
    if let Recipe::Web { url, .. } = recipe {
        if !url.starts_with('/') {
            return why(format!("url `{url}` is not a path"));
        }
    }
    let texts = recipe.texts();
    let forms = live.forms();
    for t in &texts {
        if let Some(f) = forms.iter().find(|f| t.contains(f.as_str())) {
            return why(format!("names the live folder {f}"));
        }
        let mut numbers = t
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|n| n.parse::<u16>().ok());
        if let Some(p) = numbers.find(|n| live.ports.contains(n)) {
            return why(format!("names port {p}, a live serve's"));
        }
        if let Some(h) = hosts(t).find(|h| !["127.0.0.1", "localhost", "[::1]"].contains(h)) {
            return why(format!("names the host {h}"));
        }
    }
    Ok(())
}

fn hosts(text: &str) -> impl Iterator<Item = &str> {
    text.split("://").skip(1).map(|rest| {
        let end = rest.find(|c: char| c == '/' || c == '"' || c == '\'' || c.is_whitespace());
        let host = rest.get(..end.unwrap_or(rest.len())).unwrap_or(rest);
        let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
        match host.rfind(':').filter(|_| !host.ends_with(']')) {
            Some(i) => host.get(..i).unwrap_or(host),
            None => host,
        }
    })
}

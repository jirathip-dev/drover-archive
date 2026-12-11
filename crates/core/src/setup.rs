use crate::events::{append, Event};
use crate::runner::{ok, Runner};
use crate::{config::Config, gate::refused, hosts::On, term, Ctx};
use anyhow::{Context, Result};
use serde_json::json;

pub const TIMEOUT: u64 = 600;

/// Write fleet `name`'s missing hygiene into its local clone (`[comments]`, `[docs]`, the first baseline); a row for each write.
pub fn hygiene(ctx: &Ctx, cfg: &Config, r: &dyn Runner, name: &str) -> Vec<String> {
    let (Some(f), h) = (cfg.fleet.get(name), cfg.hygiene(name)) else {
        return vec![];
    };
    let dir = f.local_path();
    if !dir.is_dir() {
        return vec![];
    }
    let path = dir.join(".drover/arch.toml");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let Ok(arch) = toml::from_str::<toml::Table>(&text) else {
        return vec![format!("✗ hygiene {name} — {} does not parse → fix it", path.display())];
    };
    let mut add = String::new();
    if h.comments.as_deref() == Some("strict") && !arch.contains_key("comments") {
        add += "\n[comments]\npolicy = \"strict\"\n";
    }
    let gatekeeper = std::fs::read_to_string(dir.join(".gatekeeper/config.toml")).unwrap_or_default();
    let gatekeeper_docs = toml::from_str::<toml::Table>(&gatekeeper).is_ok_and(|t| t.contains_key("docs"));
    if h.docs.as_deref() == Some("on") && !arch.contains_key("docs") && !gatekeeper_docs {
        let files = ok(r, "git", &["-C", &dir.display().to_string(), "ls-files"]).unwrap_or_default();
        let stem = |p: &&str| {
            let n = p.rsplit('/').next().unwrap_or(p);
            ["cli", "config", "api"].contains(&n.split('.').next().unwrap_or(n))
        };
        let watch: Vec<_> = files.lines().filter(stem).map(|p| format!("{p:?}")).collect();
        add += &format!(
            "\n[docs]\npaths = [\"docs/**/*.md\", \"README.md\"]\nwatch = [{}]\n",
            watch.join(", ")
        );
    }
    let mut rows = vec![];
    if !add.is_empty() {
        let wrote = std::fs::create_dir_all(dir.join(".drover")).and_then(|()| std::fs::write(&path, text + &add));
        rows.push(match wrote {
            Ok(()) => format!("✓ hygiene {name} — wrote {} → commit it", path.display()),
            Err(e) => format!("✗ hygiene {name} — {}: {e}", path.display()),
        });
    }
    let base = arch
        .get("baseline")
        .and_then(|b| b.as_str())
        .unwrap_or(".drover/arch-baseline.txt");
    if h.baseline.as_deref() == Some("setup") && path.exists() && !dir.join(base).exists() {
        let q = |p: &str| format!("'{}'", p.replace('\'', "'\\''"));
        let line = format!(
            "cd {} && {} arch-check --write-baseline",
            q(&dir.display().to_string()),
            q(&ctx.exe)
        );
        rows.push(match ok(r, "sh", &["-c", &line]) {
            Ok(_) => format!("✓ hygiene {name} — wrote the {base} baseline → commit it"),
            Err(e) => format!("✗ hygiene {name} — baseline: {e:#}"),
        });
    }
    rows
}

/// Sign shed account `name` (`<provider>/<account>`) in with `account.login`; logs `setup` (no input); its terminal.
pub fn start(ctx: &Ctx, cfg: &Config, r: &dyn Runner, name: &str, via: &str) -> Result<String> {
    let word = |w: &str| !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
    match name.split_once('/').filter(|(p, a)| word(p) && word(a)) {
        Some(acct) => login(ctx, cfg, r, acct, via),
        None => refused(
            "NO_SUCH_SETUP",
            format!("no setup `{name}`: name a shed account, <provider>/<account>"),
        ),
    }
}

fn login(ctx: &Ctx, cfg: &Config, r: &dyn Runner, (provider, account): (&str, &str), via: &str) -> Result<String> {
    let w = r.shed().or_else(|| cfg.shed()).context("no shed runtime")?.wire;
    let p = crate::shed::proto::AccountLogin {
        provider: provider.into(),
        name: account.into(),
        ..Default::default()
    };
    let v = crate::shed::call(r, &w, crate::shed::proto::Method::AccountLogin, json!(p))?;
    let pane = serde_json::from_value::<crate::shed::proto::Login>(v)?.terminal;
    let d = json!({"host": "main", "name": format!("{provider}/{account}"), "pane": pane, "machine": null, "via": via});
    append(&ctx.state, &Event::new(ctx.now, "", None, "setup", d))?;
    Ok(pane)
}

/// The open `setup` event of `pane` (no `setup-closed` after it).
pub fn open<'e>(events: &'e [Event], pane: &str) -> Option<&'e Event> {
    let i = events
        .iter()
        .rposition(|e| e.kind.starts_with("setup") && e.str("pane") == Some(pane))?;
    events.get(i).filter(|e| e.kind == "setup")
}

/// Close setup `e`'s terminal (its scrollback goes with it) and log `setup-closed`.
pub fn close(ctx: &Ctx, r: &dyn Runner, e: &Event, why: &str) -> Result<()> {
    let pane = e.str("pane").unwrap_or_default();
    term::close(ctx, &On::of(r, Some(e)), pane)?;
    let d = json!({"pane": pane, "why": why});
    append(&ctx.state, &Event::new(ctx.now, "", None, "setup-closed", d))
}

/// `check`: close every setup open `TIMEOUT` seconds.
pub fn reap(ctx: &Ctx, r: &dyn Runner, events: &[Event]) -> Result<()> {
    for e in events.iter().filter(|e| e.kind == "setup" && ctx.now >= e.ts + TIMEOUT) {
        if open(events, e.str("pane").unwrap_or_default()).is_some_and(|o| o.ts == e.ts) {
            close(ctx, r, e, "timeout").ok();
        }
    }
    Ok(())
}

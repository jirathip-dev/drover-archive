use crate::devices::{random, sha256, YEAR};
use crate::events::{append, Event};
use crate::gate::refused;
use crate::Ctx;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// What an outside agent's key lets it do.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    #[default]
    Read,
    Act,
}

/// One outside agent's key as kept: its name and the sha256 of its secret, never the secret itself.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Key {
    pub name: String,
    pub hash: String,
    pub scope: Scope,
    pub created: u64,
    pub used: u64,
    pub revoked: Option<u64>,
}

impl Key {
    /// `live`, `revoked` or `expired` (unused for a year).
    pub fn state(&self, now: u64) -> &'static str {
        match self.revoked {
            Some(_) => "revoked",
            None if self.used.max(self.created) + YEAR <= now => "expired",
            None => "live",
        }
    }
}

/// `serve keys add`: a new key's secret, `dmcp_` and 64 hex chars, returned once; `BAD_VALUE`, `KEY_EXISTS`.
pub fn add(ctx: &Ctx, name: &str, scope: Scope) -> Result<String> {
    let ok = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    if name.len() > 24 || !name.starts_with(ok) || !name.chars().all(|c| ok(c) || c == '-') {
        return refused(
            "BAD_VALUE",
            format!("key name {name:?}: a-z, 0-9 and `-`, at most 24, not starting with `-`"),
        );
    }
    let _g = crate::devices::lock();
    let mut all = crate::db::try_list::<Key>(&ctx.state, "callers")?;
    if all.iter().any(|k| k.name == name) {
        return refused(
            "KEY_EXISTS",
            format!("a key named {name} was made before: a name is used once"),
        );
    }
    let secret: String = random(32)?.iter().map(|b| format!("{b:02x}")).collect();
    let secret = format!("dmcp_{secret}");
    let hash = sha256(secret.as_bytes());
    let (name, now) = (name.to_string(), ctx.now);
    all.push(Key {
        name: name.clone(),
        hash,
        scope,
        created: now,
        used: 0,
        revoked: None,
    });
    crate::db::store(&ctx.state, "callers", &all)?;
    let d = json!({"name": name, "scope": scope, "by": "owner"});
    append(&ctx.state, &Event::new(now, "drover", None, "mcp-key-added", d))?;
    Ok(secret)
}

/// `serve keys revoke`: the key stops at once; `NO_SUCH_KEY`; a second revoke is a no-op.
pub fn revoke(ctx: &Ctx, name: &str) -> Result<()> {
    let _g = crate::devices::lock();
    let mut all = crate::db::try_list::<Key>(&ctx.state, "callers")?;
    let Some(k) = all.iter_mut().find(|k| k.name == name) else {
        return refused(
            "NO_SUCH_KEY",
            format!("no key named {name}: `drover serve keys` lists them"),
        );
    };
    if k.revoked.is_some() {
        return Ok(());
    }
    k.revoked = Some(ctx.now);
    crate::db::store(&ctx.state, "callers", &all)?;
    let d = json!({"name": name, "by": "owner"});
    append(&ctx.state, &Event::new(ctx.now, "drover", None, "mcp-key-revoked", d))
}

/// The keys ever made, revoked ones included.
pub fn list(ctx: &Ctx) -> Vec<Key> {
    crate::db::list(&ctx.state, "callers")
}

/// The live key a secret's sha256 names, else why not: `unknown key`, `revoked`, `expired`, `db error: …`; marks it used at most hourly.
pub fn check(ctx: &Ctx, hash: &str) -> Result<Key, String> {
    let _g = crate::devices::lock();
    let mut all = crate::db::try_list::<Key>(&ctx.state, "callers").map_err(|e| format!("db error: {e}"))?;
    let k = all
        .iter_mut()
        .find(|k| crate::devices::same(&k.hash, hash))
        .ok_or("unknown key")?;
    match k.state(ctx.now) {
        "live" => {}
        why => return Err(why.into()),
    }
    let stale = std::mem::replace(&mut k.used, ctx.now) + 3600 <= ctx.now;
    let key = k.clone();
    if stale {
        crate::db::store_now(&ctx.state, "callers", &all).ok();
    }
    Ok(key)
}

/// The log's `by` for key `name`: the one place the prefix is written.
pub fn by(name: &str) -> String {
    format!("mcp-{name}")
}

/// Whether a `by` is an outside agent's.
pub fn is_agent(by: &str) -> bool {
    by.starts_with("mcp-")
}

/// The agent holding thread `t`: the newest line there from the owner or an agent (or a handoff carrying one), when it is an agent's.
pub fn asked<'a>(events: &'a [Event], t: &str) -> Option<&'a str> {
    let from = |e: &'a Event| match e.kind.as_str() {
        "thread-msg" if e.str("thread") == Some(t) => e.str("from"),
        "thread-handoff" if e.str("to") == Some(t) => e.str("asked"),
        _ => None,
    };
    let who = |e: &'a Event| from(e).filter(|f| *f == "owner" || is_agent(f));
    events.iter().rev().find_map(who).filter(|f| is_agent(f))
}

/// `drover serve keys`: list, `add <name> [--act]`, `revoke <name>`.
#[derive(clap::Subcommand)]
pub enum KeysCmd {
    #[command(about = "A new key for agent <name> (read only unless --act); its secret is printed once")]
    Add {
        name: String,
        #[arg(help = "It may act: answer routine asks, ask to queue, file issues, reply in threads")]
        #[arg(long)]
        act: bool,
    },
    #[command(about = "Stop the key at once; its name is never given again")]
    Revoke { name: String },
}

/// `drover serve keys`: the table (never a key or its hash), or the add or revoke.
pub fn cli(ctx: &Ctx, out: &mut dyn std::io::Write, cmd: Option<KeysCmd>) -> Result<()> {
    let word = |s: Scope| if s == Scope::Act { "act" } else { "read" };
    match cmd {
        Some(KeysCmd::Add { name, act }) => {
            let scope = if act { Scope::Act } else { Scope::Read };
            let secret = add(ctx, &name, scope)?;
            writeln!(
                out,
                "{name} ({}): {secret}\nshown once: only its hash is kept",
                word(scope)
            )?;
        }
        Some(KeysCmd::Revoke { name }) => {
            revoke(ctx, &name)?;
            writeln!(out, "{name} revoked: its next call is refused")?;
        }
        None => {
            let day = |t: u64| crate::lesson::ymd(t / 86_400);
            writeln!(out, "{:<24}  SCOPE  MADE        LAST USED   STATE", "NAME")?;
            for k in list(ctx) {
                let used = if k.used == 0 { "never".into() } else { day(k.used) };
                let (made, scope, state) = (day(k.created), word(k.scope), k.state(ctx.now));
                writeln!(out, "{:<24}  {scope:<5}  {made}  {used:<10}  {state}", k.name)?;
            }
        }
    }
    Ok(())
}

/// An orchestrator's `queue add` from a thread an agent holds is the agent's (an owner ask).
pub fn stamp(ctx: &Ctx, d: &mut serde_json::Value) {
    use crate::events::Json;
    let thread = crate::config::env("DROVER_THREAD").filter(|_| d.at("op") == "add");
    let events = thread.as_ref().and_then(|_| crate::events::working(&ctx.state).ok());
    if let Some(a) = thread.zip(events.as_ref()).and_then(|(t, ev)| asked(ev, &t)) {
        d.put("by", json!(a));
    }
}

/// The hook's `held`: for an orchestrator in thread `t` whose call names drover, the agent holding `t`.
pub fn held(ctx: &Ctx, (orchestrator, t): (bool, &str), input: &serde_json::Value) -> Option<String> {
    if !orchestrator || t.is_empty() || !crate::hook::names_drover(input) {
        return None;
    }
    asked(&crate::events::working(&ctx.state).ok()?, t).map(String::from)
}

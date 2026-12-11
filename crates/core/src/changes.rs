use crate::config::Config;
use crate::runner::Runner;
use crate::shed::proto::{Account, Change, Link};
use crate::shed::{Streamed, Wire};
use crate::Ctx;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

/// The main host's shed accounts and links as its `changes` stream left them, and when the stream last spoke (0: it dropped).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Known {
    pub accounts: Vec<Account>,
    pub links: BTreeMap<String, Link>,
    pub at: u64,
}

fn file(ctx: &Ctx) -> PathBuf {
    ctx.state.with_file_name("shed-changes.json")
}

/// What the service's follower last heard, while its stream is live (it spoke within `link_stale_secs`); none when no follower holds it.
pub fn known(ctx: &Ctx) -> Option<Known> {
    let k: Known = serde_json::from_str(&std::fs::read_to_string(file(ctx)).ok()?).ok()?;
    (k.at > 0 && ctx.now.saturating_sub(k.at) <= ctx.limits().link_stale_secs).then_some(k)
}

/// Each machine host's offline state: shed's link to it while the stream is live and holds one, else whether `remote`'s survey heard nothing.
pub fn offline<'a, T>(ctx: &Ctx, cfg: &'a Config, remote: &'a BTreeMap<String, Option<T>>) -> Vec<(&'a str, bool)> {
    let links = known(ctx).map(|k| k.links).unwrap_or_default();
    let machine = |name: &String| cfg.hosts.get(name).and_then(|h| h.machine.as_ref());
    let down = |m: &String| links.get(m).map(|l| l.state == crate::shed::proto::LinkState::Down);
    (remote.iter())
        .filter_map(|(name, a)| Some((name.as_str(), down(machine(name)?).unwrap_or(a.is_none()))))
        .collect()
}

fn save(ctx: &Ctx, k: &Known) -> Result<()> {
    let tmp = file(ctx).with_extension("tmp");
    if let Some(d) = tmp.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(&tmp, serde_json::to_vec(k)?)?;
    Ok(std::fs::rename(tmp, file(ctx))?)
}

fn apply(r: &dyn Runner, w: &Wire, k: &mut Known, c: Change, now: u64) {
    match c {
        Change::AccountAdded { provider, name, state } | Change::AccountState { provider, name, state } => {
            if let Ok(all) = crate::shed::accounts(r, w) {
                k.accounts = all;
            }
            let at = k.accounts.iter().position(|a| a.provider == provider && a.name == name);
            match at.and_then(|i| k.accounts.get_mut(i)) {
                Some(a) => a.state = state,
                None => k.accounts.push(Account {
                    provider,
                    name,
                    state,
                    ..Account::default()
                }),
            }
        }
        Change::AccountRemoved { provider, name } => {
            k.accounts.retain(|a| a.provider != provider || a.name != name);
        }
        Change::LinkAdded { machine, state } | Change::LinkState { machine, state } => {
            let l = k.links.entry(machine).or_default();
            (l.state, l.since) = (state, now);
        }
        Change::LinkRemoved { machine } => {
            k.links.remove(&machine);
        }
        Change::SecretSet { .. } | Change::SecretRemoved { .. } => {}
    }
}

/// One subscription to `w`'s `changes`: subscribed first, then `account.ls` and `machine.links` read once, then each change applied and kept for `known` as it comes, `seen` after each; until the stream ends, when the kept state is marked dropped.
pub fn follow(ctx: &Ctx, r: &dyn Runner, w: &Wire, clock: fn() -> u64, seen: &mut dyn FnMut(&Known)) -> Result<()> {
    let stream = crate::shed::changes(w, Duration::from_secs(ctx.limits().link_beat_secs))?;
    let mut k = Known {
        accounts: crate::shed::accounts(r, w)?,
        links: crate::shed::links(r, w)?,
        at: clock(),
    };
    save(ctx, &k)?;
    seen(&k);
    for item in stream {
        if let Streamed::Item(c) = item {
            apply(r, w, &mut k, c, clock());
        }
        k.at = clock();
        save(ctx, &k)?;
        seen(&k);
    }
    k.at = 0;
    save(ctx, &k)
}

/// The service's follower of the main host's shed `changes`: subscribed again after a drop, 1 s then doubling to `link_retry_max_secs`; it never returns.
pub fn run(ctx: &Ctx, r: &dyn Runner, clock: fn() -> u64) {
    let mut wait = 1;
    loop {
        let c = Ctx {
            now: clock(),
            ..ctx.clone()
        };
        let mut most = wait;
        if let Ok(cfg) = Config::load(&c.config) {
            most = cfg.limits.link_retry_max_secs;
            if let Some(s) = r.shed().or_else(|| cfg.shed()) {
                let mut heard = false;
                follow(&c, r, &s.wire, clock, &mut |_| heard = true).ok();
                wait = if heard { 1 } else { wait };
            }
        }
        crate::clock::sleep(Duration::from_secs(wait));
        wait = (wait * 2).min(most.max(1));
    }
}

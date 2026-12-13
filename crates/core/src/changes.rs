use crate::config::Config;
use crate::runner::Runner;
use crate::shed::proto::{Account, Change};
use crate::shed::{Streamed, Wire};
use crate::Ctx;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

/// The main host's shed accounts as its `changes` stream left them, and when the stream last spoke (0: it dropped).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Known {
    pub accounts: Vec<Account>,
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

fn save(ctx: &Ctx, k: &Known) -> Result<()> {
    let tmp = file(ctx).with_extension("tmp");
    if let Some(d) = tmp.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(&tmp, serde_json::to_vec(k)?)?;
    Ok(std::fs::rename(tmp, file(ctx))?)
}

fn apply(r: &dyn Runner, w: &Wire, k: &mut Known, c: Change) {
    match c {
        Change::AccountAdded { .. } | Change::AccountState { .. } => {
            if let Ok(all) = crate::shed::accounts(r, w) {
                k.accounts = all;
            }
        }
        Change::AccountRemoved { provider, name } => {
            k.accounts.retain(|a| a.provider != provider || a.name != name);
        }
        _ => {}
    }
}

/// One subscription to `w`'s `changes`: subscribed first, then `account.ls` read once, then each change applied and kept for `known` as it comes, `seen` after each; until the stream ends, when the kept state is marked dropped.
pub fn follow(ctx: &Ctx, r: &dyn Runner, w: &Wire, clock: fn() -> u64, seen: &mut dyn FnMut(&Known)) -> Result<()> {
    let stream = crate::shed::changes(w, Duration::from_secs(ctx.limits().link_beat_secs))?;
    let mut k = Known {
        accounts: crate::shed::accounts(r, w)?,
        at: clock(),
    };
    save(ctx, &k)?;
    seen(&k);
    for item in stream {
        if let Streamed::Item(c) = item {
            apply(r, w, &mut k, c);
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

use crate::config::Config;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use std::collections::BTreeMap;
use std::io::Write;

pub(crate) fn prune_all(
    (ctx, cfg, r): (&Ctx, &Config, &dyn Runner),
    out: &mut dyn Write,
    only: Option<&str>,
    how: (bool, bool),
) -> Result<()> {
    let fleets: Vec<&String> = cfg.fleet.keys().filter(|f| only.is_none_or(|o| o == *f)).collect();
    let runs: Vec<(Vec<u8>, Result<()>)> = std::thread::scope(|s| {
        let runs: Vec<_> = (fleets.iter())
            .map(|f| {
                s.spawn(move || {
                    let mut buf = vec![];
                    let res = super::prune(ctx, cfg, r, &mut buf, f, how);
                    (buf, res)
                })
            })
            .collect();
        let lost = || (vec![], Err(anyhow::anyhow!("its thread panicked")));
        runs.into_iter().map(|j| j.join().unwrap_or_else(|_| lost())).collect()
    });
    for (f, (buf, res)) in fleets.iter().zip(runs) {
        out.write_all(&buf)?;
        if let Err(e) = res {
            writeln!(out, "{f}: wip prune failed: {e:#}")?;
        }
    }
    Ok(())
}

pub(super) struct Walks {
    key: String,
    seen: BTreeMap<String, (u64, bool)>,
    now: BTreeMap<String, (u64, bool)>,
}

impl Walks {
    pub(super) fn load(ctx: &Ctx, fleet: &str) -> Walks {
        let key = format!("wip-walk:{fleet}");
        let seen = crate::db::get(&ctx.state, &key).map(|v| v.1).unwrap_or_default();
        Walks {
            key,
            seen,
            now: BTreeMap::new(),
        }
    }

    pub(super) fn of(
        &mut self,
        git: &dyn Fn(&[&str]) -> Result<String>,
        tip: &str,
        integ: &str,
    ) -> Result<(u64, bool)> {
        let v = match self.seen.get(tip) {
            Some(&v) => v,
            None => (
                git(&["rev-list", "--objects", "--disk-usage", tip, "--not", integ])?
                    .trim()
                    .parse()?,
                git(&["log", "--name-only", "--format=", tip, "--not", integ])?
                    .lines()
                    .any(super::build),
            ),
        };
        self.now.insert(tip.into(), v);
        Ok(v)
    }

    pub(super) fn save(&self, ctx: &Ctx) -> Result<()> {
        crate::db::put(&ctx.state, &self.key, ctx.now, &self.now)
    }
}

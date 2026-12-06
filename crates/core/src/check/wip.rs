use crate::config::Config;
use crate::events::{fold, working};
use crate::runner::{ok, Runner};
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
                    let res = prune(ctx, cfg, r, &mut buf, f, how);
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

/// `wip prune`: origin's (a `local` forge's: its bare repo's) `wip/*` branches of `fleet`'s repo, each with the size it adds over the integration branch, its issue's state and whether it carries build output, after the counts per issue. Unless `dry`, deleted on origin (a branch delete: never a history rewrite or force-push): those of a merged or closed issue but its newest per role, and that one too if it carries build output. An open issue's are kept.
pub fn prune(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    (dry, listed): (bool, bool),
) -> Result<()> {
    let (f, states) = (cfg.fleet(fleet)?, fold(&working(&ctx.state)?));
    let forge = f.forge_dir();
    let dir = forge.clone().unwrap_or_else(|| f.local_path());
    let dir = dir.to_string_lossy().into_owned();
    let git = |a: &[&str]| ok(r, "git", &[&["-C", &dir][..], a].concat());
    let (integ, wips, strip) = if forge.is_some() {
        (f.integration.clone(), "refs/heads/wip/", 2)
    } else {
        crate::clone::fetch(ctx, r, &f.local_path(), &["-q", "--prune", "origin", crate::clone::ALL])?;
        (format!("origin/{}", f.integration), "refs/remotes/origin/wip/", 3)
    };
    let refs = git(&[
        "for-each-ref",
        &format!("--format=%(refname:lstrip={strip}) %(objectname)"),
        wips,
    ])?;
    let (refs, mut walks): (Vec<(&str, &str)>, _) = (
        refs.lines().filter_map(|l| l.split_once(' ')).collect(),
        Walks::load(ctx, fleet),
    );
    let of = |b: &str| {
        let mut w = b.split_once(&format!("{fleet}-"))?.1.split('-');
        let role = w.next()?.to_string();
        Some((w.next()?.parse::<u64>().ok()?, role))
    };
    let stamp = |b: &str| {
        let w: Vec<&str> = b.split('-').collect();
        let digits = |s: &str, n| s.len() == n && s.bytes().all(|c| c.is_ascii_digit());
        w.windows(2)
            .find(|p| matches!(p, [a, b] if digits(a, 8) && digits(b, 6)))
            .map(|p| p.join("-"))
    };
    let mut newest: BTreeMap<(u64, String), (Option<String>, &str)> = BTreeMap::new();
    for &(b, _) in &refs {
        if let Some(k) = of(b) {
            let e = newest.entry(k).or_insert((None, b));
            if (stamp(b), b) >= (e.0.clone(), e.1) {
                *e = (stamp(b), b);
            }
        }
    }
    let mut rows = vec![];
    let mut counts: BTreeMap<Option<u64>, (usize, usize)> = BTreeMap::new();
    for &(b, tip) in &refs {
        let (size, has) = walks.of(&git, tip, &integ)?;
        let k = of(b);
        let n = k.as_ref().map(|k| k.0);
        let st = n.and_then(|n| states.get(&(fleet.to_string(), n)));
        let last = k.and_then(|k| newest.get(&k)).is_some_and(|e| e.1 == b);
        let go = (has || !last) && st.is_some_and(crate::events::IssueState::done);
        if go && !dry && forge.is_some() {
            git(&["update-ref", "-d", &format!("refs/heads/{b}"), tip])?;
        } else if go && !dry {
            git(&["push", "origin", "--delete", b])?;
        }
        let c = counts.entry(n).or_default();
        (c.0, c.1) = (c.0 + 1, c.1 + usize::from(go));
        rows.push((b, size, n, st, has, go));
    }
    walks.save(ctx)?;
    let gone = if dry { "would delete" } else { "deleted" };
    let (wips, dels) = counts.values().fold((0, 0), |a, c| (a.0 + c.0, a.1 + c.1));
    if !listed {
        writeln!(out, "{fleet}: {wips} wip branches, {dels} {gone}, {} kept", wips - dels)?;
    }
    for (n, (all, del)) in counts.iter().filter(|c| listed || c.1 .1 > 0) {
        let st = n
            .and_then(|n| states.get(&(fleet.to_string(), n)))
            .map_or("?", |s| &s.state);
        let issue = n.map_or("no issue".into(), |n| format!("#{n} {st}"));
        writeln!(out, "{issue}: {all} wip, {del} {gone}, {} kept", all - del)?;
    }
    for (b, size, n, st, has, go) in rows.into_iter().filter(|r| listed || r.5) {
        let what = if go { gone } else { "kept" };
        let issue = n.map_or("no issue".into(), |n| format!("#{n} {}", st.map_or("?", |s| &s.state)));
        let has = if has { " · build output" } else { "" };
        writeln!(out, "{b} · {} MB · {issue}{has} · {what}", size >> 20)?;
    }
    Ok(())
}

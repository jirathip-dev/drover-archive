use crate::config::{Config, Fleet};
use crate::events::{emit, fold, working, Event};
use crate::runner::{ok, Runner};
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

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

/// `wip prune`: origin's (a `local` forge's: its bare repo's) `wip/*` branches of `fleet`'s repo, each with the size it adds over the integration branch, its issue's state and whether it carries build output, after the counts per issue. Unless `dry`, those of a merged or closed issue are bundled per issue to `~/backups/branches/<fleet>/<n>.bundle`, then deleted on origin (a branch delete: never a history rewrite or force-push). An open issue's are kept.
pub fn prune(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    (dry, listed): (bool, bool),
) -> Result<()> {
    let (f, states) = (cfg.fleet(fleet)?, fold(&working(&ctx.state)?));
    let o = Origin::of(ctx, f, r, &[crate::clone::ALL])?;
    let git = |a: &[&str]| o.git(a);
    let (refs, mut walks) = (o.refs(&["wip/"])?, Walks::load(ctx, fleet));
    let mut rows = vec![];
    let mut counts: BTreeMap<Option<u64>, (usize, usize)> = BTreeMap::new();
    let mut gone_by: BTreeMap<u64, Vec<(&str, &str)>> = BTreeMap::new();
    for (b, tip) in &refs {
        let (size, has) = walks.of(&git, tip, &o.integ)?;
        let n = issue_of(fleet, b);
        let st = n.and_then(|n| states.get(&(fleet.to_string(), n)));
        let go = st.is_some_and(crate::events::IssueState::done);
        if let Some(n) = n.filter(|_| go) {
            gone_by.entry(n).or_default().push((b, tip));
        }
        let c = counts.entry(n).or_default();
        (c.0, c.1) = (c.0 + 1, c.1 + usize::from(go));
        rows.push((b, size, n, st, has, go));
    }
    walks.save(ctx)?;
    if !dry {
        for (n, refs) in &gone_by {
            o.drop_issue(ctx, (fleet, *n), refs)?;
        }
    }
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

struct Origin<'a> {
    r: &'a dyn Runner,
    dir: String,
    forge: bool,
    integ: String,
}

impl Origin<'_> {
    fn of<'a>(ctx: &Ctx, f: &Fleet, r: &'a dyn Runner, fetch: &[&str]) -> Result<Origin<'a>> {
        let forge = f.forge_dir();
        let dir = forge.clone().unwrap_or_else(|| f.local_path());
        let integ = if forge.is_some() {
            f.integration.clone()
        } else {
            crate::clone::fetch(ctx, r, &dir, &[&["-q", "--prune", "origin"][..], fetch].concat())?;
            format!("origin/{}", f.integration)
        };
        let dir = dir.to_string_lossy().into_owned();
        Ok(Origin {
            r,
            dir,
            forge: forge.is_some(),
            integ,
        })
    }

    fn git(&self, a: &[&str]) -> Result<String> {
        ok(self.r, "git", &[&["-C", &self.dir][..], a].concat())
    }

    fn full(&self, b: &str) -> String {
        let root = if self.forge {
            "refs/heads/"
        } else {
            "refs/remotes/origin/"
        };
        format!("{root}{b}")
    }

    fn refs(&self, names: &[&str]) -> Result<Vec<(String, String)>> {
        let strip = if self.forge { 2 } else { 3 };
        let fmt = format!("--format=%(refname:lstrip={strip}) %(objectname)");
        let full: Vec<String> = names.iter().map(|b| self.full(b)).collect();
        let full: Vec<&str> = full.iter().map(String::as_str).collect();
        let out = self.git(&[&["for-each-ref", &fmt][..], &full].concat())?;
        let refs = out.lines().filter_map(|l| l.split_once(' '));
        Ok(refs.map(|(b, t)| (b.to_string(), t.to_string())).collect())
    }

    fn delete(&self, refs: &[(&str, &str)]) -> Result<()> {
        if self.forge {
            for (b, tip) in refs {
                self.git(&["update-ref", "-d", &self.full(b), tip])?;
            }
            return Ok(());
        }
        let names: Vec<&str> = refs.iter().map(|x| x.0).collect();
        self.git(&[&["push", "-q", "origin", "--delete"][..], &names].concat())
            .map(drop)
    }

    fn bundle(&self, ctx: &Ctx, (fleet, n): (&str, u64), refs: &[(&str, &str)]) -> Result<PathBuf> {
        let dir = ctx.home.join("backups/branches").join(fleet);
        std::fs::create_dir_all(&dir)?;
        let mut p = dir.join(format!("{n}.bundle"));
        if p.exists() {
            p = dir.join(format!("{n}-{}.bundle", ctx.now));
        }
        let full: Vec<String> = refs.iter().map(|x| self.full(x.0)).collect();
        let full: Vec<&str> = full.iter().map(String::as_str).collect();
        self.git(&[&["bundle", "create", "-q", &p.to_string_lossy()][..], &full].concat())?;
        Ok(p)
    }

    fn drop_issue(&self, ctx: &Ctx, (fleet, n): (&str, u64), refs: &[(&str, &str)]) -> Result<PathBuf> {
        let p = self.bundle(ctx, (fleet, n), refs)?;
        self.delete(refs)?;
        Ok(p)
    }
}

fn issue_of(fleet: &str, b: &str) -> Option<u64> {
    let rest = b.strip_prefix("wip/")?;
    let n = (rest.strip_prefix(&format!("{fleet}-")))
        .and_then(|r| Some(r.split_once('-')?.1))
        .or_else(|| rest.strip_prefix("issue-"))?;
    n.split('-').next()?.parse().ok()
}

pub(crate) fn sweep(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
) -> Result<()> {
    match swept(ctx, cfg, r, (fleet, n)) {
        Ok(Some((refs, p))) => writeln!(out, "deleted {refs} branches of #{n}, bundled in {}", p.display())?,
        Ok(None) => {}
        Err(e) => {
            writeln!(out, "branches of #{n} kept: {e:#}")?;
            let d = json!({"error": format!("{e:#}")});
            let ev = Event::new(ctx.now, fleet, Some(n), "branch-delete-failed", d).passive();
            emit(&ctx.state, cfg, ev)?;
        }
    }
    Ok(())
}

fn swept(ctx: &Ctx, cfg: &Config, r: &dyn Runner, (fleet, n): (&str, u64)) -> Result<Option<(usize, PathBuf)>> {
    let f = cfg.fleet(fleet)?;
    let st = fold(&working(&ctx.state)?).remove(&(fleet.to_string(), n));
    let branch = crate::gate::branch_of(st.as_ref(), n);
    let own = !["main", "master", "staging", &f.integration].contains(&branch.as_str());
    let spec = format!("+refs/heads/{branch}*:refs/remotes/origin/{branch}*");
    let wips = "+refs/heads/wip/*:refs/remotes/origin/wip/*";
    let o = Origin::of(ctx, f, r, &[&spec, wips])?;
    let mut refs = o.refs(&["wip/"])?;
    refs.retain(|(b, _)| issue_of(fleet, b) == Some(n));
    if own {
        refs.extend(o.refs(&[&branch])?);
    }
    if refs.is_empty() {
        return Ok(None);
    }
    let refs: Vec<(&str, &str)> = refs.iter().map(|(b, t)| (b.as_str(), t.as_str())).collect();
    Ok(Some((refs.len(), o.drop_issue(ctx, (fleet, n), &refs)?)))
}

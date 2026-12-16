use super::fp::{fingerprint, route};
use super::run::RunResult;
use super::store::{Filing, Store, TraceRecord};
use super::turn::READ;
use crate::config::Config;
use crate::events::{append, Event, Log};
use crate::pipelines::runs::{self, Run};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::{Context, Result};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

const RETIRE_SECS: u64 = 30 * 86_400;
const STEPS_MAX: usize = 40;
const RED_CLOSED: &str = "explore-red-closed";

#[derive(Default)]
struct Tally {
    new: usize,
    red: usize,
    green: usize,
    reopened: usize,
    regressed: usize,
    filed: usize,
    waiting: usize,
}

struct Night<'a> {
    ctx: &'a Ctx,
    cfg: &'a Config,
    r: &'a dyn Runner,
    events: &'a Log,
    fleet: &'a str,
    run: u64,
    sha: &'a str,
    store: Store,
}

fn fp8(fp: &str) -> &str {
    fp.get(..8).unwrap_or(fp)
}

/// The issue filed for trace `fp`: the newest `job-filed` of `fleet` whose title ends in `(<fp8>)`.
pub fn issue_of(events: &[Event], fleet: &str, fp: &str) -> Option<u64> {
    let tail = format!("({})", fp8(fp));
    let filed =
        |e: &&Event| e.kind == "job-filed" && e.fleet == fleet && e.str("title").is_some_and(|t| t.ends_with(&tail));
    events.iter().rfind(filed).and_then(|e| e.issue)
}

fn closed_by_owner(by: Option<&str>) -> bool {
    by.is_some_and(|b| b.starts_with("owner") || b == "external")
}

impl Night<'_> {
    fn state(&self, n: u64) -> Option<&str> {
        let st = self.events.states.get(&(self.fleet.to_string(), n));
        st.map(|s| s.state.as_str())
    }

    fn red(&self, out: &mut dyn Write, rec: &mut TraceRecord, t: &mut Tally) -> Result<()> {
        t.red += 1;
        rec.last_red = Some((self.run, self.sha.to_string()));
        rec.green_since = None;
        let Some(n) = (matches!(rec.filing, Filing::Filed))
            .then(|| issue_of(self.events, self.fleet, &rec.fp))
            .flatten()
        else {
            return self.store.put(rec, None);
        };
        match self.state(n) {
            Some("merged") => {
                rec.filing = Filing::Waiting { regression_of: Some(n) };
                t.regressed += 1;
            }
            Some("closed") => {
                let by = crate::gate::closed_by(self.events, self.fleet, n);
                if rec.reopened || closed_by_owner(by) {
                    let why = if rec.reopened {
                        "explore reopened it once already".to_string()
                    } else {
                        format!("closed by {}", by.unwrap_or_default())
                    };
                    writeln!(
                        out,
                        "{}#{n} stays closed ({why}): {} is red again",
                        self.fleet,
                        fp8(&rec.fp)
                    )?;
                    let d = json!({"issue": n, "fp": rec.fp, "run": self.run, "why": why});
                    let e = Event::new(self.ctx.now, self.fleet, Some(n), RED_CLOSED, d);
                    append(&self.ctx.state, &e.passive())?;
                } else {
                    rec.reopened = true;
                    self.store.put(rec, None)?;
                    let d = json!({"by": "explore", "fp": rec.fp, "run": self.run});
                    crate::issue::reopen(self.ctx, self.cfg, self.r, out, (self.fleet, n), d)?;
                    t.reopened += 1;
                }
            }
            _ => {}
        }
        self.store.put(rec, None)
    }

    fn retire(&self) -> Result<()> {
        let closed = |rec: &TraceRecord| {
            issue_of(self.events, self.fleet, &rec.fp)
                .is_some_and(|n| matches!(self.state(n), Some("merged" | "closed")))
        };
        let mut kept = vec![];
        for rec in self.store.list()? {
            let old = rec
                .green_since
                .is_some_and(|g| self.ctx.now.saturating_sub(g) >= RETIRE_SECS);
            if old && closed(&rec) {
                self.store.remove(&rec.fp)?;
            } else {
                kept.push(rec);
            }
        }
        let max = usize::try_from(self.ctx.limits().explore.explore_traces_max).unwrap_or(usize::MAX);
        let mut green: Vec<&TraceRecord> = kept.iter().filter(|r| r.green_since.is_some()).collect();
        green.sort_by_key(|r| (r.green_since, r.first_run));
        for rec in green.iter().take(kept.len().saturating_sub(max)) {
            self.store.remove(&rec.fp)?;
        }
        Ok(())
    }

    fn item(&self, rec: &TraceRecord, regression_of: Option<u64>) -> serde_json::Value {
        let v = &rec.violation;
        let at = format!("{} at {}", v.property, route(&v.route));
        let title = match regression_of {
            Some(n) => format!("explore: regression of #{n}: {at} ({})", fp8(&rec.fp)),
            None => format!("explore: {at} ({})", fp8(&rec.fp)),
        };
        let (run, sha) = rec.last_red.clone().unwrap_or((rec.first_run, rec.first_sha.clone()));
        let mut lines = vec![format!("`{}` broke at `{}`: {}", v.property, route(&v.route), v.detail)];
        lines.push(format!("Seen red in explore run {run} at {sha:.7}."));
        if let Some(n) = regression_of {
            lines.push(format!("#{n} fixed it and merged; it is red again."));
        }
        lines.push(String::new());
        lines.push("Steps from a fresh start:".into());
        let steps = v.actions.iter().enumerate().map(|(i, a)| format!("{}. {a}", i + 1));
        lines.extend(steps.take(STEPS_MAX));
        if let Some(more) = v.actions.len().checked_sub(STEPS_MAX).filter(|m| *m > 0) {
            lines.push(format!(
                "… {more} more: `drover explore {} show {}`",
                self.fleet,
                fp8(&rec.fp)
            ));
        }
        lines.push(String::new());
        lines.push(format!(
            "Replay: `drover explore {} replay {}` at your head exits 1 while red, 0 once fixed.",
            self.fleet,
            fp8(&rec.fp)
        ));
        json!({"item": title, "report": lines.join("\n")})
    }
}

fn kept(ctx: &Ctx, run: u64) -> Result<PathBuf> {
    let steps = runs::steps(ctx, run)?;
    let s = steps.iter().find(|s| s.name == super::PLAN);
    let s = s.with_context(|| format!("explore run {run} has no {} step", super::PLAN))?;
    Ok(Path::new(&s.kept_dir).join("explore"))
}

/// Read fleet `fleet`'s ended explore run once: store its new traces, stamp the known ones red or green, reopen or log a closed issue's red trace, then print at most `explore_items_max` waiting traces as job items; exit 1 when it printed one.
pub fn read(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, (fleet, run): (&str, &Run)) -> Result<i32> {
    let events = crate::events::working(&ctx.state)?;
    let dir = kept(ctx, run.id)?;
    let file = dir.join("result.json");
    let res: RunResult =
        serde_json::from_str(&std::fs::read_to_string(&file).with_context(|| format!("read {}", file.display()))?)
            .with_context(|| format!("read {}", file.display()))?;
    let n = Night {
        ctx,
        cfg,
        r,
        events: &events,
        fleet,
        run: run.id,
        sha: &res.sha,
        store: super::store::Store::of(ctx, fleet),
    };
    let mut t = Tally::default();
    let known: BTreeMap<String, TraceRecord> = n.store.list()?.into_iter().map(|t| (t.fp.clone(), t)).collect();
    let found: BTreeMap<String, &super::run::Violation> = res.found.iter().map(|v| (fingerprint(v), v)).collect();
    for (fp, v) in found.iter().filter(|(fp, _)| !known.contains_key(*fp)) {
        let rec = TraceRecord {
            fp: fp.clone(),
            violation: (*v).clone(),
            first_run: run.id,
            first_sha: res.sha.clone(),
            last_red: Some((run.id, res.sha.clone())),
            green_since: None,
            filing: Filing::Waiting { regression_of: None },
            reopened: false,
        };
        let bin = dir.join("traces").join(format!("{fp}.bin"));
        n.store
            .put(&rec, Some(&bin).filter(|b| b.is_file()).map(PathBuf::as_path))?;
        t.new += 1;
    }
    let red: BTreeSet<&str> = (res.replayed.iter().filter(|x| x.red).map(|x| x.fp.as_str()))
        .chain(found.keys().map(String::as_str))
        .collect();
    let green: BTreeSet<&str> = res.replayed.iter().filter(|x| !x.red).map(|x| x.fp.as_str()).collect();
    for mut rec in known.into_values() {
        if red.contains(rec.fp.as_str()) {
            n.red(out, &mut rec, &mut t)?;
        } else if green.contains(rec.fp.as_str()) {
            t.green += 1;
            if matches!(rec.filing, Filing::Waiting { .. }) {
                n.store.remove(&rec.fp)?;
                continue;
            }
            rec.green_since.get_or_insert(ctx.now);
            n.store.put(&rec, None)?;
        }
    }
    n.retire()?;
    let max = usize::try_from(ctx.limits().explore.explore_items_max).unwrap_or(usize::MAX);
    let mut items = vec![];
    for mut rec in n.store.list()? {
        let Filing::Waiting { regression_of } = rec.filing else {
            continue;
        };
        if items.len() >= max {
            t.waiting += 1;
            continue;
        }
        items.push(n.item(&rec, regression_of));
        rec.filing = Filing::Filed;
        n.store.put(&rec, None)?;
        t.filed += 1;
    }
    let d = json!({"run": run.id, "sha": res.sha, "new": t.new, "red": t.red, "green": t.green, "reopened": t.reopened, "regressed": t.regressed, "filed": t.filed, "waiting": t.waiting});
    append(&ctx.state, &Event::new(ctx.now, fleet, None, READ, d).passive())?;
    writeln!(
        out,
        "read explore run {} at {:.7}: {} replayed ({} red), {} new, {} reopened, {} regressed, {} filed, {} waiting",
        run.id,
        res.sha,
        res.replayed.len(),
        res.replayed.iter().filter(|x| x.red).count(),
        t.new,
        t.reopened,
        t.regressed,
        t.filed,
        t.waiting
    )?;
    for it in &items {
        writeln!(out, "{it}")?;
    }
    Ok(i32::from(!items.is_empty()))
}

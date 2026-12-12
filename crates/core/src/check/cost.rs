use crate::config::Config;
use crate::events::Event;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

const KIND: &str = "self-cost";
const BUSY: &str = "drive-busy";
pub(super) const PUSHED: [&str; 2] = [KIND, BUSY];
const JOB: &str = "self-cost";
const WINDOW: u64 = 600;

struct Cost<'a> {
    fleet: &'a str,
    passes: u64,
    kicks: u64,
    top: Vec<(u64, usize, String)>,
}

impl Cost<'_> {
    fn line(&self) -> String {
        let top: Vec<String> = (self.top.iter())
            .map(|(n, k, why)| format!("#{n} ×{k} ({why})"))
            .collect();
        let top = if top.is_empty() {
            String::new()
        } else {
            format!("; top kicked: {}", top.join(", "))
        };
        format!(
            "{}: {} drive passes, {} kicks in 10 min{top}",
            self.fleet, self.passes, self.kicks
        )
    }
}

fn cost<'a>(fleet: &'a str, events: &[Event]) -> Cost<'a> {
    let (mut passes, mut kicks, mut by) = (0, 0, BTreeMap::<u64, BTreeMap<&str, usize>>::new());
    for e in events.iter().filter(|e| e.fleet == fleet) {
        if e.kind == "drive-pass" {
            passes += 1;
        } else if let Some(n) = e.issue.filter(|_| e.kind == "kick") {
            kicks += 1;
            *by.entry(n).or_default().entry(e.str("why").unwrap_or("?")).or_default() += 1;
        }
    }
    let mut top: Vec<(u64, usize, String)> = (by.into_iter())
        .map(|(n, whys)| {
            let why = whys.iter().max_by_key(|w| *w.1).map_or("?", |w| *w.0);
            (n, whys.values().sum(), why.to_string())
        })
        .collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    top.truncate(3);
    Cost {
        fleet,
        passes,
        kicks,
        top,
    }
}

#[derive(Serialize, Deserialize)]
struct Own {
    ts: u64,
    cpu: f64,
    #[serde(default)]
    procs: BTreeMap<String, f64>,
}

fn own_file(ctx: &Ctx) -> PathBuf {
    ctx.state.with_file_name("own-cpu.jsonl")
}

fn kept(ctx: &Ctx) -> Vec<Own> {
    let text = std::fs::read_to_string(own_file(ctx)).unwrap_or_default();
    text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// The fast step: this host's minute sample, drover's own CPU in it kept `WINDOW` in `<state dir>/own-cpu.jsonl` for the watchdog.
pub fn sample(ctx: &Ctx, r: &dyn Runner) -> Result<()> {
    let hs = crate::host::sample_kept(ctx, r);
    if hs.own_procs.is_empty() {
        return Ok(());
    }
    let mut rows: Vec<Own> = kept(ctx).into_iter().filter(|o| o.ts + WINDOW >= ctx.now).collect();
    rows.push(Own {
        ts: ctx.now,
        cpu: hs.own_procs.values().sum::<f64>().round(),
        procs: (hs.own_procs.iter()).map(|(k, v)| (k.clone(), v.round())).collect(),
    });
    let text: String = (rows.iter().filter_map(|o| serde_json::to_string(o).ok()))
        .map(|l| l + "\n")
        .collect();
    crate::config::write_atomic(&own_file(ctx), &text)
}

fn cpu(ctx: &Ctx, from: u64) -> (Option<f64>, BTreeMap<String, f64>) {
    let rows = kept(ctx);
    let rows: Vec<_> = rows.iter().filter(|r| r.ts >= from && r.ts <= ctx.now).collect();
    let n = f64::from(u32::try_from(rows.len()).unwrap_or(u32::MAX));
    let mut each = BTreeMap::<String, f64>::new();
    for (k, v) in rows.iter().flat_map(|r| &r.procs) {
        *each.entry(k.clone()).or_default() += v / n;
    }
    let avg = (n > 0.0).then(|| rows.iter().map(|r| r.cpu).sum::<f64>() / n);
    (avg, each)
}

pub(super) fn over<'a>(ctx: &Ctx, cfg: &'a Config) -> Result<Vec<(&'a str, &'static str, Option<String>)>> {
    let from = ctx.now.saturating_sub(WINDOW);
    let events = crate::events::since(&ctx.state, &["drive-pass", "kick"], from)?;
    let all: Vec<Cost> = cfg.fleet.keys().map(|f| cost(f, &events)).collect();
    let max = cfg.limits.drive_passes_per_10m;
    let mut out: Vec<(&str, &str, Option<String>)> = (all.iter())
        .map(|c| {
            let why = (c.passes > max || c.kicks > max).then(|| format!("{} (limit {max})", c.line()));
            (c.fleet, BUSY, why)
        })
        .collect();
    let limit = cfg.limits.self_cpu_pct;
    let why = cpu(ctx, from).0.filter(|a| *a > limit).map(|a| {
        let active = (all.iter().filter(|c| c.passes + c.kicks > 0)).max_by_key(|c| c.passes + c.kicks);
        let active = active.map_or(String::new(), |c| format!("; most active {}", c.line()));
        format!("drover's own processes averaged {a:.0}% of one core over 10 min (limit {limit}%){active}")
    });
    out.push(("drover", KIND, why));
    Ok(out)
}

fn pass_line(e: &Event) -> String {
    let n = |k: &str| e.data.get(k).and_then(serde_json::Value::as_f64);
    let num = |k: &str| n(k).map_or("?".into(), |v| v.to_string());
    let acts = e.val("actions").as_array().map_or(0, Vec::len);
    format!(
        "- {}: {} s CPU, peak {} MB, {} s wall, slowest step {} ({} s), {acts} actions",
        e.fleet,
        num("cpu_secs"),
        num("peak_mb"),
        num("secs"),
        e.str("step").unwrap_or("?"),
        num("step_secs"),
    )
}

pub(super) fn watchdog(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) -> Result<()> {
    let from = ctx.now.saturating_sub(WINDOW);
    let (Some(avg), each) = cpu(ctx, from) else {
        return Ok(());
    };
    let limit = cfg.limits.self_cpu_pct;
    let Some((fleet, _)) = cfg.fleet.iter().find(|f| crate::update::ours(f.1)) else {
        return Ok(());
    };
    let events = crate::events::working(&ctx.state)?;
    let start = (events.iter().rev())
        .find(|e| e.fleet == "drover" && e.issue.is_none() && [KIND, "self-cost-ok"].contains(&e.kind.as_str()))
        .filter(|e| e.kind == KIND)
        .map(|e| e.ts);
    let Some(start) = start.filter(|_| avg > limit) else {
        return Ok(());
    };
    let mine = |e: &&Event| e.kind == "job-filed" && e.fleet == *fleet && e.str("job") == Some(JOB);
    if events.iter().filter(mine).any(|e| e.ts >= start) || crate::jobs::open(&events, fleet, JOB, None).is_some() {
        return Ok(());
    }
    let pass = crate::events::since(&ctx.state, &["drive-pass", "kick"], from)?;
    let mut procs: Vec<_> = each.iter().collect();
    procs.sort_by(|a, b| b.1.total_cmp(a.1));
    let procs: String = procs.iter().map(|(k, v)| format!("- {k}: {v:.0}%\n")).collect();
    let mut slow: Vec<&Event> = pass.iter().filter(|e| e.kind == "drive-pass").collect();
    let key = |e: &&Event| {
        e.data
            .get("cpu_secs")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0)
    };
    slow.sort_by(|a, b| key(b).total_cmp(&key(a)));
    let slow: String = slow.iter().take(5).map(|e| pass_line(e) + "\n").collect();
    let ran: String = (cfg.fleet.keys().map(|f| cost(f, &pass)))
        .filter(|c| c.passes > 0)
        .map(|c| format!("- {}\n", c.line()))
        .collect();
    let title = format!("watchdog: drover averaged {avg:.0}% of one core over 10 min (budget {limit}%)");
    let body = format!(
        "drover's own processes averaged {avg:.0}% of one core over the last 10 min (budget `self_cpu_pct` = {limit}%).\n\n## Per process (average % of one core)\n\n{procs}\n## Slowest drive passes\n\n{slow}\n## Fleets that ran\n\n{ran}"
    );
    let url = crate::hygiene::file(ctx, r, cfg, fleet, (&title, &body))?;
    let n: u64 = (url.trim().rsplit('/').next().and_then(|n| n.parse().ok())).context("gh issue create: no number")?;
    writeln!(out, "filed {fleet}#{n}: {title}")?;
    let d = json!({"job": JOB, "role": "impl", "title": title});
    crate::events::append(&ctx.state, &Event::new(ctx.now, fleet, Some(n), "job-filed", d))?;
    let op = crate::queue::op("add", &[n], true, None, None, None);
    writeln!(out, "{}", crate::queue_change(ctx, cfg, fleet, op, None)?)?;
    Ok(())
}

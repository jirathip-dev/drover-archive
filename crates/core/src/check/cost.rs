use crate::config::Config;
use crate::events::Event;
use crate::Ctx;
use anyhow::Result;
use std::collections::BTreeMap;

pub(super) const KIND: &str = "self-cost";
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

pub(super) fn over<'a>(ctx: &Ctx, cfg: &'a Config) -> Result<Vec<(&'a str, Option<String>)>> {
    let from = ctx.now.saturating_sub(WINDOW);
    let events = crate::events::since(&ctx.state, &["drive-pass", "kick"], from)?;
    let all: Vec<Cost> = cfg.fleet.keys().map(|f| cost(f, &events)).collect();
    let max = cfg.limits.drive_passes_per_10m;
    let mut out: Vec<(&str, Option<String>)> = (all.iter())
        .map(|c| {
            let why = (c.passes > max || c.kicks > max).then(|| format!("{} (limit {max})", c.line()));
            (c.fleet, why)
        })
        .collect();
    let rows = crate::hosts::history(ctx);
    let cpu: Vec<f64> = (rows.iter().filter(|r| r.ts >= from && r.ts <= ctx.now))
        .filter_map(|r| r.own_cpu)
        .collect();
    let n = f64::from(u32::try_from(cpu.len()).unwrap_or(u32::MAX));
    let avg = (n > 0.0).then(|| cpu.iter().sum::<f64>() / n);
    let limit = cfg.limits.self_cpu_pct;
    let why = avg.filter(|a| *a > limit).map(|a| {
        let busiest = (all.iter().filter(|c| c.passes + c.kicks > 0)).max_by_key(|c| c.passes + c.kicks);
        let busiest = busiest.map_or(String::new(), |c| format!("; busiest {}", c.line()));
        format!("drover's own processes averaged {a:.0}% of the host's CPU over 10 min (limit {limit}%){busiest}")
    });
    out.push(("drover", why));
    Ok(out)
}

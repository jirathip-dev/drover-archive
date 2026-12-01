use crate::config::Config;
use crate::events::Event;
use crate::Ctx;
use anyhow::{bail, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;

const DAY: u64 = 86_400;
const NONE: &str = "unattributed";

struct Acc {
    secs: BTreeMap<(u64, String, String), u64>,
    lo: u64,
    hi: u64,
}

impl Acc {
    fn add(&mut self, fleet: &str, key: &str, (from, to): (u64, u64)) {
        let (mut a, b) = (from.max(self.lo), to.min(self.hi));
        while a < b {
            let end = ((a / DAY + 1) * DAY).min(b);
            *self.secs.entry((a / DAY, fleet.into(), key.into())).or_default() += end - a;
            a = end;
        }
    }
}

/// One role's lane hours on a day: generating, in shell commands (heavy-slot waits among them) and idle after its turn.
#[derive(Serialize, Default, Debug, PartialEq)]
pub struct Lane {
    pub generating: f64,
    pub shell: f64,
    pub heavy_wait: f64,
    pub idle_done: f64,
}

/// One day: the headline (agent-hours generating), per fleet, per role, and each wait kind by its logged cause, in hours.
#[derive(Serialize, Debug)]
pub struct Day {
    pub day: String,
    pub generating: f64,
    pub fleets: BTreeMap<String, f64>,
    pub roles: BTreeMap<String, Lane>,
    pub waits: BTreeMap<String, BTreeMap<String, f64>>,
}

fn hours(s: u64) -> f64 {
    (f64::from(u32::try_from(s).unwrap_or(u32::MAX)) / 36.0).round() / 100.0
}

fn lanes(acc: &mut Acc, ev: &[&Event]) {
    let role: HashMap<&str, &str> = (ev.iter())
        .filter(|e| e.kind == "spawn")
        .filter_map(|e| Some((e.str("agent")?, e.str("role")?)))
        .collect();
    let mut stamps: BTreeMap<(&str, &str), Vec<&Event>> = BTreeMap::new();
    let ends = ["lane-state", "spawn", "lane-closed", "lane-killed"];
    for e in ev.iter().filter(|e| ends.contains(&e.kind.as_str())) {
        let Some(agent) = e.str("agent") else { continue };
        stamps.entry((e.fleet.as_str(), agent)).or_default().push(e);
    }
    let busy = |e: &Event| matches!(e.str("state"), Some("working" | "running"));
    for ((fleet, agent), st) in stamps {
        let r = role.get(agent).copied().unwrap_or("unknown");
        let mut stretch: Vec<(u64, u64, bool)> = vec![];
        for (i, e) in st.iter().enumerate() {
            let end = st.get(i + 1).map_or(acc.hi, |n| n.ts);
            if busy(e) {
                stretch.push((e.ts, end, e.str("state") == Some("running")));
                continue;
            }
            split(acc, (fleet, r), &stretch, e.data.get("shell").and_then(Value::as_u64));
            stretch.clear();
            if matches!(e.str("state"), Some("done" | "idle")) {
                acc.add(fleet, &format!("lane:{r}:idle_done"), (e.ts, end));
            }
        }
        split(acc, (fleet, r), &stretch, None);
    }
    for e in ev.iter().filter(|e| e.kind == "heavy-waited") {
        let r = e.str("lane").and_then(|l| l.split(':').nth(2)).unwrap_or("unknown");
        let secs = e.data.get("secs").and_then(Value::as_u64).unwrap_or_default();
        acc.add(&e.fleet, &format!("lane:{r}:heavy_wait"), (e.ts, e.ts + secs));
    }
}

fn split(acc: &mut Acc, (fleet, role): (&str, &str), stretch: &[(u64, u64, bool)], shell: Option<u64>) {
    let total: u64 = stretch.iter().map(|s| s.1.saturating_sub(s.0)).sum();
    let (gen, sh) = (format!("lane:{role}:generating"), format!("lane:{role}:shell"));
    for &(a, b, running) in stretch {
        let part = match shell {
            Some(s) => (b.saturating_sub(a)) * s.min(total) / total.max(1),
            None if running => b.saturating_sub(a),
            None => 0,
        };
        acc.add(fleet, &sh, (a, a + part));
        acc.add(fleet, &gen, (a + part, b));
    }
}

#[derive(Default)]
struct Wait {
    open: Option<(u64, String)>,
    cause: Option<String>,
}

impl Wait {
    fn start(&mut self, at: u64) {
        if self.open.is_none() {
            self.open = Some((at, self.cause.clone().unwrap_or_else(|| NONE.into())));
        }
    }
    fn cause(&mut self, acc: &mut Acc, (fleet, kind): (&str, &str), at: u64, code: Option<&str>) {
        self.cause = code.map(String::from);
        if self.open.is_some() {
            self.stop(acc, (fleet, kind), at);
            self.start(at);
        }
    }
    fn stop(&mut self, acc: &mut Acc, (fleet, kind): (&str, &str), at: u64) {
        if let Some((from, cause)) = self.open.take() {
            acc.add(fleet, &format!("wait:{kind}:{cause}"), (from, at));
        }
    }
}

fn waits(acc: &mut Acc, ev: &[&Event]) {
    let mut issues: BTreeMap<(&str, u64), Vec<&Event>> = BTreeMap::new();
    for e in ev {
        let listed = (e.kind == "queue").then(|| e.val("issues").as_array()).flatten();
        for n in listed.into_iter().flatten().filter_map(Value::as_u64) {
            issues.entry((e.fleet.as_str(), n)).or_default().push(e);
        }
        if let Some(n) = e.issue {
            issues.entry((e.fleet.as_str(), n)).or_default().push(e);
        }
    }
    for ((fleet, _), evs) in issues {
        let (mut queued, mut review, mut ci) = (Wait::default(), Wait::default(), Wait::default());
        for e in evs {
            let row = e.str("row").unwrap_or_default();
            match e.kind.as_str() {
                "queue" if e.str("op") == Some("add") => queued.start(e.ts),
                "queue" if e.str("op") == Some("rm") => queued.stop(acc, (fleet, "queued"), e.ts),
                "wait-cause" if e.str("step") == Some("start") => {
                    queued.cause(acc, (fleet, "queued"), e.ts, e.str("code"));
                }
                "wait-cause" if e.str("step") == Some("review") => {
                    review.cause(acc, (fleet, "review"), e.ts, e.str("code"));
                }
                "turn-end" if e.str("state") == Some("done") => review.start(e.ts),
                "row-entered" if row == "issue/ready/ci-running" || row == "issue/ready/ci-not-started" => {
                    ci.stop(acc, (fleet, "ci"), e.ts);
                    ci.cause = row.rsplit('/').next().map(String::from);
                    ci.start(e.ts);
                }
                "row-entered" => ci.stop(acc, (fleet, "ci"), e.ts),
                "spawn" => {
                    queued.stop(acc, (fleet, "queued"), e.ts);
                    review.stop(acc, (fleet, "review"), e.ts);
                }
                "merged" | "closed" => {
                    queued.stop(acc, (fleet, "queued"), e.ts);
                    review.stop(acc, (fleet, "review"), e.ts);
                    ci.stop(acc, (fleet, "ci"), e.ts);
                }
                _ => {}
            }
        }
        let end = acc.hi;
        queued.stop(acc, (fleet, "queued"), end);
        review.stop(acc, (fleet, "review"), end);
        ci.stop(acc, (fleet, "ci"), end);
    }
}

/// #2071: drive's step `step` of `fleet` #`issue` ended `outcome` with `code`: a `wait-cause` when a start's or review's cause changed.
pub fn cause(
    ctx: &Ctx,
    ev: &[Event],
    (fleet, issue, step): (&str, Option<u64>, &str),
    (code, outcome): (Option<&str>, &str),
) -> Result<()> {
    let held = code.filter(|_| outcome == "waiting");
    let Some(n) = issue.filter(|_| outcome != "pending" && matches!(step, "start" | "review")) else {
        return Ok(());
    };
    let mine = |e: &&Event| e.is("wait-cause", fleet, n) && e.str("step") == Some(step);
    if ev.iter().rfind(mine).and_then(|e| e.str("code")) == held {
        return Ok(());
    }
    let d = json!({"step": step, "code": held});
    crate::events::append(
        &ctx.state,
        &Event::new(ctx.now, fleet, Some(n), "wait-cause", d).passive(),
    )
}

/// #2071: the daily series over the `days` up to `now` from the event log `ev`, for `fleet` or all fleets.
pub fn series(ev: &[Event], fleet: Option<&str>, days: u64, now: u64) -> Vec<Day> {
    let first = (now / DAY + 1).saturating_sub(days);
    let mut acc = Acc {
        secs: BTreeMap::new(),
        lo: first * DAY,
        hi: now,
    };
    let ev: Vec<&Event> = ev.iter().filter(|e| fleet.is_none_or(|f| e.fleet == f)).collect();
    lanes(&mut acc, &ev);
    waits(&mut acc, &ev);
    let mut out: BTreeMap<u64, Day> = (first..=now / DAY)
        .map(|d| {
            let day = Day {
                day: crate::lesson::ymd(d),
                generating: 0.0,
                fleets: BTreeMap::new(),
                roles: BTreeMap::new(),
                waits: BTreeMap::new(),
            };
            (d, day)
        })
        .collect();
    let mut sum: BTreeMap<(u64, String), u64> = BTreeMap::new();
    for ((d, f, key), s) in &acc.secs {
        let mut it = key.splitn(3, ':');
        if (it.next(), it.nth(1)) == (Some("lane"), Some("generating")) {
            *sum.entry((*d, format!("fleet:{f}:generating"))).or_default() += s;
        }
        *sum.entry((*d, key.clone())).or_default() += s;
    }
    for ((d, k), s) in sum {
        let Some(day) = out.get_mut(&d) else { continue };
        let mut it = k.splitn(3, ':');
        match (it.next(), it.next(), it.next()) {
            (Some("lane"), Some(r), Some(kind)) => {
                let l = day.roles.entry(r.into()).or_default();
                let slot = match kind {
                    "generating" => &mut l.generating,
                    "shell" => &mut l.shell,
                    "heavy_wait" => &mut l.heavy_wait,
                    _ => &mut l.idle_done,
                };
                *slot = hours(s);
                if kind == "generating" {
                    day.generating += hours(s);
                }
            }
            (Some("wait"), Some(w), Some(cause)) => {
                day.waits.entry(w.into()).or_default().insert(cause.into(), hours(s));
            }
            (Some("fleet"), Some(f), _) => {
                day.fleets.insert(f.into(), hours(s));
            }
            _ => {}
        }
    }
    for day in out.values_mut() {
        day.generating = (day.generating * 100.0).round() / 100.0;
        if fleet.is_some() {
            day.fleets.clear();
        }
    }
    out.into_values().collect()
}

fn line(d: &Day) -> Vec<String> {
    let list = |m: &BTreeMap<String, f64>| -> String {
        let v: Vec<String> = m.iter().map(|(k, h)| format!("{k} {h}")).collect();
        v.join(", ")
    };
    let waits: Vec<String> = (d.waits.iter())
        .map(|(w, m)| format!("{w} {:.2} ({})", m.values().sum::<f64>(), list(m)))
        .collect();
    let waits = if waits.is_empty() {
        "none".into()
    } else {
        waits.join(" · ")
    };
    let mut out = vec![format!("{}: generating {}h · waits: {waits}", d.day, d.generating)];
    for (r, l) in &d.roles {
        out.push(format!(
            "  {r}: generating {} · shell {} (heavy-slot wait {}) · idle after done {}",
            l.generating, l.shell, l.heavy_wait, l.idle_done
        ));
    }
    if !d.fleets.is_empty() {
        out.push(format!("  fleets: {}", list(&d.fleets)));
    }
    out
}

/// `drover stats time [<fleet>]`: agent-hours generating per day, the waits under it.
pub fn stats(
    ctx: &Ctx,
    cfg: &Config,
    out: &mut dyn Write,
    fleet: Option<&str>,
    (days, as_json): (u64, bool),
) -> Result<()> {
    if let Some(f) = fleet {
        cfg.fleet(f)?;
    }
    if days == 0 {
        bail!("--days 0: give 1 or more");
    }
    let ev = crate::events::history(&ctx.state)?;
    let rows = series(&ev, fleet, days, ctx.now);
    if as_json {
        let j = json!({"fleet": fleet.unwrap_or("all"), "days": rows});
        return Ok(writeln!(out, "{}", serde_json::to_string_pretty(&j)?)?);
    }
    writeln!(out, "{} agent time, hours a day (UTC)", fleet.unwrap_or("all fleets"))?;
    for d in &rows {
        for l in line(d) {
            writeln!(out, "{l}")?;
        }
    }
    Ok(())
}

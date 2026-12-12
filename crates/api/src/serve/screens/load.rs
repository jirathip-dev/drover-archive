use super::parts::{iso, section, since, ticking, tile};
use crate::api::{Load, LoadAnswer, LoadCpu, LoadHeld, LoadHost, LoadSample, LoadSlot};
use crate::events::{age, Event};
use crate::heavy::Ticket;
use crate::serve::kit::{label, plain, sheet, titled, toned, Kind};
use crate::serve::{lock, working, Config, Ctx, Server};
use crate::shed::proto::{MachineStats, Proc};
use blocks as k;
use k::{Shown, Tile, Tone};
use std::collections::BTreeMap;

const HOUR: u64 = 3600;
const TOP: u32 = 40;
const STALE: u64 = 120;
const CAPS: [&str; 4] = ["IN_FLIGHT_CAP", "SERIAL_BUSY", "LOGIN_NEEDED", "RESPAWN_LOOP"];

#[derive(Default)]
pub(in crate::serve) struct Read {
    pub(super) left: usize,
    at: u64,
    line: Vec<(String, Ticket)>,
    stats: BTreeMap<String, Option<MachineStats>>,
    parents: BTreeMap<i32, (i32, bool)>,
}

fn num(n: u64) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

fn gb(mb: u64) -> f64 {
    num(mb) / 1024.0
}

fn name(cmd: &str) -> &str {
    let exe = cmd.split_whitespace().next().unwrap_or_default();
    exe.rsplit('/').next().unwrap_or(exe)
}

fn parents(r: &dyn crate::runner::Runner) -> BTreeMap<i32, (i32, bool)> {
    let out = crate::runner::ok(r, "ps", &["-axo", "pid=,ppid=,args="]).unwrap_or_default();
    let row = |l: &str| {
        let mut w = l.split_whitespace();
        let (me, up) = (w.next()?.parse().ok()?, w.next()?.parse().ok()?);
        let hold = w.next().is_some_and(|c| name(c) == "drover") && w.next() == Some("hold");
        Some((me, (up, hold)))
    };
    out.lines().filter_map(row).collect()
}

fn agent_of(ev: &[Event], holder: &str) -> Option<String> {
    let mut w = holder.splitn(3, ':');
    let (fleet, n, role) = (w.next()?, w.next()?.parse::<u64>().ok()?, w.next()?);
    let spawn = |e: &&Event| e.kind == "spawn" && e.fleet == fleet && e.issue == Some(n) && e.str("role") == Some(role);
    ev.iter().rfind(spawn)?.str("agent").map(String::from)
}

fn slot(ev: &[Event], (_, t): &(String, Ticket), place: Option<usize>, cap: u64, now: u64) -> LoadSlot {
    let kind = if t.lane.starts_with("ci:") {
        "ci-gate"
    } else {
        "lane-build"
    };
    LoadSlot {
        holder: t.lane.clone(),
        kind: kind.into(),
        cmd: t.cmd.clone(),
        since: t.since,
        place,
        agent: agent_of(ev, &t.lane),
        late: place.is_none() && now.saturating_sub(t.since) > cap,
        opens: None,
    }
}

fn owners(
    s: &MachineStats,
    ps: &BTreeMap<i32, (i32, bool)>,
    fleets: &BTreeMap<String, String>,
    drover: f64,
) -> Vec<LoadCpu> {
    let ours = |p: &Proc| name(&p.command) == "drover";
    let hold = |q: &Proc| ours(q) && q.command.split_whitespace().nth(1) == Some("hold");
    let read = |pid: i32| {
        let top = s.top_cpu.iter().find(|q| q.pid == pid).map(|q| (q.ppid, hold(q)));
        ps.get(&pid).copied().or(top)
    };
    let in_ci = |p: &Proc| {
        let mut at = p.ppid;
        for _ in 0..64 {
            match read(at) {
                Some((_, true)) => return true,
                Some((up, false)) if up > 1 && up != at => at = up,
                _ => return false,
            }
        }
        false
    };
    let mut by: BTreeMap<String, LoadCpu> = BTreeMap::new();
    let mut add = |owner: String, cpu: f64, proc: Option<String>| {
        let o = by.entry(owner.clone()).or_insert_with(|| LoadCpu {
            owner,
            ..LoadCpu::default()
        });
        o.cpu += cpu;
        o.procs.extend(proc);
    };
    add("drover".into(), drover, None);
    let mine = |p: &Proc| ours(p) || name(&p.command) == "cp" && s.top_cpu.iter().any(|q| q.pid == p.ppid && ours(q));
    for p in s.top_cpu.iter().filter(|p| !mine(p) && p.cpu_pct > 0) {
        let lane = p.terminal.as_ref().and_then(|t| fleets.get(t));
        match lane {
            Some(f) => add(format!("lanes · {f}"), num(p.cpu_pct), None),
            None if in_ci(p) => add("ci".into(), num(p.cpu_pct), None),
            None => add(
                "other".into(),
                num(p.cpu_pct),
                Some(format!("{} {}%", name(&p.command), p.cpu_pct)),
            ),
        }
    }
    let mut out: Vec<LoadCpu> = by.into_values().filter(|o| o.cpu > 0.0).collect();
    out.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
    out
}

fn history(s: &MachineStats, since: u64) -> Vec<LoadSample> {
    let row = |x: &crate::shed::proto::Sample| LoadSample {
        at: x.at,
        load: x.load_per_cpu * num(x.cpus),
        cpu_busy: (x.load_per_cpu * 100.0).clamp(0.0, 100.0),
        mem_free_gb: gb(x.mem_free_mb),
        disk_free_gb: gb(x.disk_free_mb),
    };
    s.history.iter().filter(|x| x.at >= since).map(row).collect()
}

pub(in crate::serve) fn answer(hosts: &[LoadHost], held: &[LoadHeld], can_start: usize, now: u64) -> LoadAnswer {
    let say = |code: &str, line: String, tone: &str| LoadAnswer {
        code: code.into(),
        line,
        tone: tone.into(),
    };
    let on = || hosts.iter().filter(|h| h.on);
    if let Some(h) = on().find(|h| h.disk_free_gb.is_some_and(|d| d < h.disk_floor_gb)) {
        return say(
            "disk",
            format!("Disk under {} GB free on {}", h.disk_floor_gb, h.name),
            "bad",
        );
    }
    if let Some((h, why)) = on().find_map(|h| Some((h, h.busy.as_ref()?))) {
        return say("busy", format!("Host busy: {}: {why}", h.name), "bad");
    }
    let known: Vec<&LoadHost> = on().filter(|h| h.heavy_used.is_some()).collect();
    let used: usize = known.iter().filter_map(|h| h.heavy_used).sum();
    let max: usize = known.iter().map(|h| h.heavy_max).sum();
    let waiting: Vec<&LoadSlot> = known.iter().flat_map(|h| h.waiters.as_slice()).collect();
    if max > 0 && used >= max && !waiting.is_empty() {
        let oldest = waiting.iter().map(|w| w.since).min().unwrap_or(now);
        let line = format!(
            "Heavy slots full: {used} of {max}, {} waiting, oldest {}",
            waiting.len(),
            age(now.saturating_sub(oldest))
        );
        return say("slots", line, "bad");
    }
    let mut groups: BTreeMap<&str, Vec<&LoadHeld>> = BTreeMap::new();
    for h in held.iter().filter(|h| CAPS.contains(&h.code.as_str())) {
        groups.entry(&h.code).or_default().push(h);
    }
    if let Some((code, g)) = groups.iter().max_by_key(|g| g.1.len()) {
        let why = g.first().map_or("", |h| h.why.as_str());
        return say("held", format!("Starts held: {code} × {}: {why}", g.len()), "warn");
    }
    let n = if can_start == 1 { "issue" } else { "issues" };
    say("none", format!("Nothing is limiting: {can_start} {n} can start"), "ok")
}

fn ci_run(ctx: &Ctx, cfg: &Config, s: &LoadSlot) -> Option<String> {
    let repo = s.holder.strip_prefix("ci:").filter(|_| s.kind == "ci-gate")?;
    let f = (cfg.fleet.values()).find(|f| f.repo_name() == repo || f.name == repo)?;
    let all = crate::pipelines::runs::list(ctx, &f.name, None).ok()?;
    let run = (all.iter().find(|r| r.state == "running")).or_else(|| all.iter().find(|r| !r.finished()))?;
    Some(super::gate_path(&f.name, run.id))
}

fn slots(ev: &[Event], line: &[(String, Ticket)], cap: u64, now: u64) -> (Vec<LoadSlot>, Vec<LoadSlot>) {
    let running = line.iter().filter(|(_, t)| t.running);
    let holders = running.map(|t| slot(ev, t, None, cap, now)).collect();
    let waiting = crate::heavy::waiting(line).into_iter().enumerate();
    let waiters = waiting.map(|(i, t)| slot(ev, t, Some(i + 1), cap, now)).collect();
    (holders, waiters)
}

fn remote(s: &crate::hosts::Seen) -> crate::host::Host {
    let level = |p: u8| {
        ["normal", "warn", "critical"]
            .get(usize::from(p))
            .map(|w| (*w).to_string())
    };
    crate::host::Host {
        cpu_idle: s.idle,
        free_mem_gb: s.mem,
        swapout: s.swap,
        pressure: s.pressure.and_then(level),
        ..crate::host::Host::default()
    }
}

fn held_starts(ev: &[Event], cfg: &Config, ctx: &Ctx) -> Vec<LoadHeld> {
    let st = crate::events::fold(ev);
    let queued = |s: &crate::events::IssueState| s.lane.is_none() && s.state == "queued";
    (crate::waiting::guarded(ev, cfg).into_iter().filter(queued))
        .filter_map(|s| {
            let (code, why) = crate::queue::held_start(ev, &st, cfg, &s.fleet, (s.issue, ctx))?;
            Some(LoadHeld {
                fleet: s.fleet,
                issue: s.issue,
                code,
                why,
                since: s.last_ts,
            })
        })
        .collect()
}

impl Server<'_> {
    pub(in crate::serve) fn read_load(&self, ctx: &Ctx, cfg: &Config, left: usize) -> Read {
        let r = &self.r;
        let since = ctx.now.saturating_sub(HOUR);
        let stats = (crate::hosts::cards(cfg, r).into_iter())
            .map(|(n, h)| {
                let m = h.and_then(|h| h.machine.as_deref());
                (n, crate::shed::history(r, m, since, TOP).ok())
            })
            .collect();
        Read {
            left,
            at: ctx.now,
            line: crate::heavy::line(&ctx.state.with_file_name("heavy")),
            stats,
            parents: parents(r),
        }
    }

    pub(in crate::serve) fn load(&self, ctx: &Ctx) -> Load {
        let (Ok(cfg), Ok(ev)) = (Config::kept(ctx), working(&ctx.state)) else {
            return Load::default();
        };
        let read = lock(&self.hosts_read);
        let now = ctx.now;
        let (seen, hs) = (crate::hosts::cached(ctx), self.sample());
        let fleets: BTreeMap<String, String> = (ev.iter().filter(|e| e.kind == "spawn"))
            .filter_map(|e| Some((e.str("agent")?.to_string(), e.fleet.clone())))
            .collect();
        let hosts = (crate::hosts::cards(&cfg, &self.r).into_iter())
            .map(|(name, h)| {
                let machine = h.and_then(|h| h.machine.as_deref());
                let lim = cfg.limits_on(machine);
                let stats = read.stats.get(&name).cloned().flatten();
                let mut host = crate::host::Host::default();
                let mut out = LoadHost {
                    on: h.is_none_or(|h| h.enabled),
                    heavy_max: h.and_then(|h| h.heavy_max).unwrap_or(3),
                    cpu_floor: lim.min_cpu_idle,
                    mem_floor_gb: lim.min_free_mem_gb,
                    disk_floor_gb: lim.min_free_gb,
                    history: stats
                        .as_ref()
                        .map(|s| history(s, now.saturating_sub(HOUR)))
                        .unwrap_or_default(),
                    ..LoadHost::default()
                };
                if machine.is_none() {
                    host = hs.clone();
                    let cap = crate::gate_clock::cap_minutes(&lim) * 60;
                    (out.holders, out.waiters) = slots(&ev, &read.line, cap, now);
                    for x in out.holders.iter_mut().chain(out.waiters.iter_mut()) {
                        x.opens = ci_run(ctx, &cfg, x);
                    }
                    out.heavy_used = Some(out.holders.len());
                    out.disk_free_gb = stats.as_ref().map(|s| gb(s.now.disk_free_mb)).filter(|d| *d > 0.0);
                    let drover = hs.own_procs.values().sum();
                    out.cpu = stats
                        .as_ref()
                        .map_or_else(Vec::new, |s| owners(s, &read.parents, &fleets, drover));
                } else if let Some(s) = seen.get(&name) {
                    host = remote(s);
                    out.disk_free_gb = s.disk;
                }
                out.cpu_idle = host.cpu_idle;
                out.mem_free_gb = host.free_mem_gb;
                out.busy = crate::host::admit(&host, &lim).err().filter(|_| out.on);
                out.name = name;
                out
            })
            .collect::<Vec<_>>();
        let held = held_starts(&ev, &cfg, ctx);
        let queued: usize = cfg.fleet.keys().map(|f| crate::queue::startable(&ev, f).len()).sum();
        let can_start = queued.saturating_sub(held.len());
        Load {
            at: read.at,
            answer: answer(&hosts, &held, can_start, now),
            hosts,
            held,
            can_start,
        }
    }

    pub(in crate::serve) fn load_blocks(&self, ctx: &Ctx) -> Vec<k::Block> {
        draw(&self.load(ctx), ctx.now)
    }
}

fn tone(v: Option<f64>, floor: f64) -> Option<Tone> {
    match v? {
        x if x < floor => Some(Tone::Bad),
        x if x < floor * 1.25 => Some(Tone::Warn),
        _ => None,
    }
}

fn spark(h: &[LoadSample], f: fn(&LoadSample) -> f64) -> Option<Vec<serde_json::Number>> {
    let v: Vec<serde_json::Number> = h.iter().filter_map(|x| serde_json::Number::from_f64(f(x))).collect();
    (v.len() > 1).then_some(v)
}

fn figure(l: &str, v: Option<f64>, unit: &str, t: Option<Tone>, s: Option<Vec<serde_json::Number>>) -> Tile {
    let shown = v.map_or("—".into(), |v| format!("{v:.1}{unit}").replace(".0%", "%"));
    Tile {
        tone: t,
        spark: s,
        ..tile(l, shown)
    }
}

fn host_tiles(h: &LoadHost) -> Vec<k::Block> {
    let last = h.history.last();
    let slots = h
        .heavy_used
        .map_or(format!("? / {}", h.heavy_max), |u| format!("{u} / {}", h.heavy_max));
    let full = h.heavy_used.is_some_and(|u| u >= h.heavy_max).then_some(Tone::Bad);
    let items = vec![
        tile("host", h.name.as_str()),
        figure("load", last.map(|s| s.load), "", None, spark(&h.history, |s| s.load)),
        figure(
            "CPU idle",
            h.cpu_idle,
            "%",
            tone(h.cpu_idle, h.cpu_floor),
            spark(&h.history, |s| s.cpu_busy),
        ),
        figure(
            "memory free",
            h.mem_free_gb,
            " GB",
            tone(h.mem_free_gb, h.mem_floor_gb),
            spark(&h.history, |s| s.mem_free_gb),
        ),
        Tile {
            tone: full,
            ..tile("heavy slots", if h.on { slots } else { "off".into() })
        },
        figure(
            "disk free",
            h.disk_free_gb,
            " GB",
            tone(h.disk_free_gb, h.disk_floor_gb),
            spark(&h.history, |s| s.disk_free_gb),
        ),
    ];
    let mut out = vec![k::Stat::new().id(format!("s-{}", h.name)).items(items).block()];
    if h.history.len() < 2 {
        let why = format!("No history: shed kept no samples for {} this hour", h.name);
        let c = k::Named::new(
            format!("{} · last hour", h.name),
            k::ChartKind::Line,
            Vec::<String>::new(),
            vec![],
        );
        out.push(c.id(format!("hist-{}", h.name)).empty(why).block());
    }
    out
}

fn kind_word(k: &str) -> &'static str {
    match k {
        "ci-gate" => "CI gate",
        _ => "lane build",
    }
}

fn who(s: &LoadSlot) -> String {
    let mut w = s.holder.splitn(3, ':');
    match (w.next(), w.next(), w.next()) {
        (Some("ci"), Some(repo), _) => repo.into(),
        (Some(f), Some(n), Some(_)) => format!("{f}#{n}"),
        _ => s.holder.clone(),
    }
}

fn slot_row(id: &str, s: &LoadSlot, host: &str) -> k::Block {
    let title = s.place.map_or_else(|| who(s), |p| format!("{p}. {}", who(s)));
    let cmd = format!("{} · {host}", super::parts::cut(&s.cmd, super::parts::LINE));
    let (badge, sub) = if s.late {
        (
            label(format!("{} · over time", kind_word(&s.kind)), Tone::Bad),
            toned(format!("{cmd} · past its time limit"), Tone::Bad),
        )
    } else {
        let t = if s.place.is_some() { Tone::Idle } else { Tone::Working };
        (label(kind_word(&s.kind), t), plain(cmd))
    };
    let mut row = titled(id, title).subtitle(sub).badge(badge).value(since(s.since));
    let to = s
        .opens
        .clone()
        .or_else(|| s.agent.as_ref().map(|a| format!("/screens/lanes/{a}")));
    if let Some(to) = to {
        row = row.accessory(k::Accessory::Chevron).tap(sheet(to));
    }
    row.block()
}

fn listed(id: &str, header: String, footer: &str, rows: Vec<k::Block>, empty: &str) -> k::Block {
    let rows = if rows.is_empty() {
        vec![titled(format!("{id}-none"), empty).block()]
    } else {
        rows
    };
    let list = k::List::new(rows).id(format!("{id}-list")).block();
    k::Section::new(vec![list]).id(id).header(header).footer(footer).block()
}

fn count(word: &str, n: usize) -> String {
    if n == 0 {
        word.into()
    } else {
        format!("{word} ({n})")
    }
}

fn held_rows(held: &[LoadHeld], now: u64) -> Vec<k::Block> {
    let mut groups: BTreeMap<&str, Vec<&LoadHeld>> = BTreeMap::new();
    for h in held {
        groups.entry(&h.code).or_default().push(h);
    }
    let mut rows = vec![];
    for (code, g) in groups {
        let why = g.first().map_or("", |h| h.why.as_str());
        let top = titled(format!("c-{code}"), code)
            .subtitle(plain(super::parts::cut(why, 2 * super::parts::LINE)))
            .badge(label(g.len().to_string(), Tone::Warn));
        rows.push(top.block());
        for h in g {
            let r = titled(format!("s-{}-{}", h.fleet, h.issue), format!("{}#{}", h.fleet, h.issue))
                .indent(1)
                .value(age(now.saturating_sub(h.since)))
                .accessory(k::Accessory::Chevron)
                .tap(sheet(format!("/screens/issue?repo={}&issue={}", h.fleet, h.issue)));
            rows.push(r.block());
        }
    }
    rows
}

fn cpu_section(h: &LoadHost) -> k::Block {
    let busy: f64 = h.cpu.iter().map(|c| c.cpu).sum();
    let pct = |c: f64| if busy > 0.0 { 100.0 * c / busy } else { 0.0 };
    let byte = |p: f64| (0..=100u8).rev().find(|v| f64::from(*v) <= p.round()).unwrap_or(0);
    let bar = |c: &LoadCpu| k::Bar {
        label: if c.owner == "ci" {
            "CI and pipelines".into()
        } else {
            c.owner.clone()
        },
        value: byte(pct(c.cpu)),
        tone: Some(match c.owner.as_str() {
            "ci" => Tone::Working,
            "drover" => Tone::Mute,
            "other" => Tone::Warn,
            _ => Tone::Info,
        }),
        sub: Some(format!("{:.0}% · {:.0}% of a core", pct(c.cpu), c.cpu)),
    };
    let bars: Vec<k::Bar> = h.cpu.iter().map(bar).collect();
    let mut blocks = vec![k::Steps::new().id("cpu-bars").bars(bars).block()];
    let other = h.cpu.iter().filter(|c| c.owner == "other").flat_map(|c| &c.procs);
    let rows: Vec<k::Block> = (other.enumerate().take(5))
        .map(|(i, p)| {
            let sub = toned("no live lane", Tone::Warn);
            titled(format!("other-{i}"), p).subtitle(sub).block()
        })
        .collect();
    if !rows.is_empty() {
        blocks.push(k::List::new(rows).id("cpu-other").block());
    }
    let s = k::Section::new(blocks).id("cpu");
    s.header(format!("CPU by owner · {} · share of busy CPU", h.name))
        .footer("From serve's last host read. A process no live lane owns is listed by name.")
        .block()
}

fn now_section(l: &Load, now: u64) -> k::Block {
    let mut blocks = vec![];
    if now.saturating_sub(l.at) > STALE {
        let late = ticking(l.at, "Read {} ago");
        let card = k::Card::new()
            .id("stale")
            .tone(Tone::Warn)
            .title(format!("Read at {}", iso(l.at)));
        let card = card.meta(Shown::Time(late)).badge(label("stale", Tone::Warn));
        blocks.push(
            card.subtitle("serve's host read is late; the numbers below may be old.")
                .block(),
        );
    }
    let a = &l.answer;
    let t = crate::serve::kit::word::<Tone>(&a.tone);
    let badge = if a.code == "none" { "clear" } else { "limit now" };
    let card = k::Card::new()
        .id("answer")
        .tone(t.clone())
        .title(a.line.as_str())
        .badge(label(badge, t));
    blocks.push(card.meta(Shown::Time(ticking(l.at, "read {} ago"))).block());
    section("now", "now", blocks)
}

fn slot_rows(l: &Load, id: &str, of: fn(&LoadHost) -> &[LoadSlot]) -> Vec<k::Block> {
    (l.hosts.iter().filter(|h| h.heavy_used.is_some()))
        .flat_map(|h| {
            of(h)
                .iter()
                .enumerate()
                .map(move |(i, s)| slot_row(&format!("{id}{i}"), s, &h.name))
        })
        .collect()
}

pub(in crate::serve) fn draw(l: &Load, now: u64) -> Vec<k::Block> {
    if l.at == 0 {
        let card = k::Card::new().id("answer").title("Reading the host…");
        return vec![section("now", "now", vec![card.block()])];
    }
    let tiles: Vec<k::Block> = l.hosts.iter().flat_map(host_tiles).collect();
    let tiles = k::Section::new(tiles)
        .id("tiles")
        .header("hosts now · line: the last hour")
        .footer("Amber and red at admission's thresholds. Each line is the last hour of shed's machine.stats.");
    let holders = slot_rows(l, "hd", |h| h.holders.as_slice());
    let waiters = slot_rows(l, "w", |h| h.waiters.as_slice());
    let (nh, nw) = (holders.len(), waiters.len());
    let mut out = vec![
        now_section(l, now),
        tiles.block(),
        listed(
            "holders",
            count("holding a slot", nh),
            "A row opens its lane.",
            holders,
            "No slot is in use.",
        ),
        listed(
            "waiters",
            count("waiting for a slot", nw),
            "In line order: done checks go first (#2384).",
            waiters,
            "No one is waiting.",
        ),
        listed(
            "starts",
            count("starts held", l.held.len()),
            "The same lines drover waiting prints.",
            held_rows(&l.held, now),
            "No start is held.",
        ),
    ];
    out.extend(l.hosts.iter().find(|h| !h.cpu.is_empty()).map(cpu_section));
    out
}

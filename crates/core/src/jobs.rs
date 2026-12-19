use crate::access::{civil_month_day, civil_year};
use crate::config::{Config, Fleet};
use crate::events::{append, emit, plain, working, Event, Json};
use crate::runner::{argv, ok, Runner};
use crate::Ctx;
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Write;

include!(concat!(env!("OUT_DIR"), "/jobs_files.rs"));

const HOUR: u64 = 3600;
const DAY: u64 = 86_400;

fn every<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<u64, D::Error> {
    let v = toml::Value::deserialize(d)?;
    let bad = || {
        serde::de::Error::custom(format!(
            "every = {v}: a duration like \"12h\" or \"7d\", or 0 or \"off\""
        ))
    };
    let s = match &v {
        toml::Value::Integer(0) => return Ok(0),
        toml::Value::String(s) if s == "off" || s == "0" => return Ok(0),
        toml::Value::String(s) => s,
        _ => return Err(bad()),
    };
    every_secs(s).ok_or_else(bad)
}

pub(crate) fn every_secs(s: &str) -> Option<u64> {
    let (n, unit) = (s.strip_suffix('h').map(|n| (n, HOUR))).or_else(|| s.strip_suffix('d').map(|n| (n, DAY)))?;
    let n = n.parse::<u64>().ok().filter(|n| *n > 0)?;
    n.checked_mul(unit)
}

/// Where a job's issue goes in the queue.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Place {
    #[default]
    Top,
    End,
}

/// A job after its layers are merged and checked at load: what `run` trusts.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    #[serde(default, deserialize_with = "every")]
    pub every: u64,
    pub check: Option<String>,
    pub title: String,
    pub body: String,
    pub role: String,
    #[serde(default)]
    pub queue: Place,
    pub empty: Option<String>,
    pub vars: Option<String>,
    #[serde(default)]
    pub repro: bool,
}

const BUILTIN_VARS: [&str; 9] = [
    "fleet",
    "integration",
    "head",
    "item",
    "date",
    "monday",
    "month",
    "report",
    "drover",
];

fn parts(pattern: &str) -> Option<(&str, Vec<(&str, &str)>)> {
    let mut it = pattern.split('{');
    let first = it.next().unwrap_or_default();
    let rest = it.map(|p| p.split_once('}')).collect::<Option<Vec<_>>>()?;
    Some((first, rest))
}

fn bind(pattern: &str, line: &str) -> Option<Vec<(String, String)>> {
    let (first, rest) = parts(pattern)?;
    let mut line = line.trim().strip_prefix(first)?;
    let mut bound = vec![];
    for (name, lit) in rest {
        let (value, after) = if lit.is_empty() {
            (line, "")
        } else {
            line.split_once(lit)?
        };
        if value.is_empty() {
            return None;
        }
        bound.push((format!("{{{name}}}"), value.to_string()));
        line = after;
    }
    line.is_empty().then_some(bound)
}

/// Fleet `fleet`'s jobs: each built-in entry, then each of `layers` over it key by key; a bad key or a title with an unknown placeholder is a load error.
pub fn entries(fleet: &str, layers: &[&BTreeMap<String, toml::Table>]) -> Result<BTreeMap<String, Job>> {
    let mut all: BTreeMap<String, toml::Table> = BTreeMap::new();
    for (file, text) in BUILTIN {
        let t = toml::from_str(text).with_context(|| format!("roles/jobs/{file}"))?;
        all.insert(file.trim_end_matches(".toml").into(), t);
    }
    for (name, t) in layers.iter().flat_map(|l| l.iter()) {
        all.entry(name.clone()).or_default().extend(t.clone());
    }
    let job = |(name, t): (String, toml::Table)| {
        let at = format!("fleet.{fleet}.job.{name}");
        let job: Job = toml::Value::Table(t).try_into().with_context(|| at.clone())?;
        let role = &job.role;
        if role.is_empty() || !role.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            bail!("{at}: role \"{role}\" is letters, digits and `-`");
        }
        let names = match &job.vars {
            None => vec![],
            Some(v) => {
                let (_, rest) = parts(v).with_context(|| format!("{at}: vars \"{v}\" has a `{{` with no `}}`"))?;
                let names: Vec<String> = rest.iter().map(|(n, _)| format!("{{{n}}}")).collect();
                let bad = |n: &&str| {
                    n.is_empty()
                        || BUILTIN_VARS.contains(n)
                        || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                };
                if let Some((n, _)) = rest.iter().find(|(n, _)| bad(n)) {
                    bail!("{at}: vars \"{v}\" names {{{n}}}: a var is letters, digits and `_`, and no built-in placeholder");
                }
                names
            }
        };
        let mut known = vec![
            ("{fleet}", fleet),
            ("{integration}", "x"),
            ("{head}", "x"),
            ("{item}", "x"),
        ];
        known.extend(names.iter().map(|n| (n.as_str(), "x")));
        if fill(&job.title, &known, 0).contains('{') {
            bail!("{at}: title \"{}\" has a placeholder other than {{fleet}} {{integration}} {{head}} {{item}} {{date}} {{monday}} {{month}} {}", job.title, names.join(" "));
        }
        if job.title.contains("{item}") && job.check.is_none() {
            bail!(
                "{at}: title \"{}\" names {{item}}: its items are its check's JSON lines, and it has no check",
                job.title
            );
        }
        Ok((name, job))
    };
    all.into_iter().map(job).collect()
}

fn ymd(day: u64) -> String {
    let (m, d) = civil_month_day(day);
    format!("{}-{m:02}-{d:02}", civil_year(day))
}

fn fill(text: &str, vars: &[(&str, &str)], now: u64) -> String {
    let day = now / DAY;
    let (m, _) = civil_month_day(day);
    let month = format!("{}-{m:02}", civil_year(day));
    let dates = [
        ("{date}", ymd(day)),
        ("{monday}", ymd(day.saturating_sub((day + 3) % 7))),
        ("{month}", month),
    ];
    let s = dates.iter().fold(text.to_string(), |s, (k, v)| s.replace(k, v));
    vars.iter().fold(s, |s, (k, v)| s.replace(k, v))
}

/// When `tick` last ran fleet `fleet`'s job `name` (its stamp).
pub fn last(ctx: &Ctx, name: &str, fleet: &str) -> Option<u64> {
    let at = ctx.state.with_file_name(format!("{name}-{fleet}.at"));
    std::fs::read_to_string(at).ok()?.trim().parse().ok()
}

fn filed<'a>(events: &'a [Event], fleet: &str, n: u64) -> Option<&'a Event> {
    crate::events::last_of(events, "job-filed", (fleet, n))
}

/// The job that filed issue `n`, from its `job-filed`.
pub fn of<'a>(events: &'a [Event], fleet: &str, n: u64) -> Option<&'a str> {
    filed(events, fleet, n)?.str("job")
}

/// The role a job's issue `n` is worked by.
pub fn role<'a>(events: &'a [Event], fleet: &str, n: u64) -> Option<&'a str> {
    filed(events, fleet, n)?.str("role")
}

/// The line a job's lane that ends with nothing pushed closes issue `n` with; None: not such a job.
pub fn empty<'a>(cfg: &'a Config, events: &[Event], fleet: &str, n: u64) -> Option<&'a str> {
    cfg.fleet.get(fleet)?.jobs.get(of(events, fleet, n)?)?.empty.as_deref()
}

pub(crate) fn closable<'a>(
    ctx: &Ctx,
    cfg: &'a Config,
    r: &dyn Runner,
    events: &[Event],
    (fleet, n): (&str, u64),
) -> Result<Option<&'a str>> {
    let Some(line) = empty(cfg, events, fleet, n) else {
        return Ok(None);
    };
    let branch = crate::gate::branch_of(crate::gate::issue_state(ctx, fleet, n)?.as_ref(), n);
    let pr = crate::gh::pr(ctx, r, cfg.fleet(fleet)?, (fleet, n), &branch, ctx.now)?;
    Ok((pr.at("state") != "OPEN").then_some(line))
}

/// The one prompt a job's lane gets when its turn ends with no push and no `done`.
pub fn prompt(cfg: &Config, events: &[Event], (fleet, n): (&str, u64)) -> String {
    let line = empty(cfg, events, fleet, n).unwrap_or_default();
    format!("{line}? end with `drover done --no-change \"{line}\" {fleet} {n}`")
}

/// Close a job's issue `n` with `line` and the undo of each change its lane logged on it.
pub fn close(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    line: &str,
) -> Result<()> {
    let events = working(&ctx.state)?;
    let undo = |e: &Event| Some(format!("\n- {} · undo: `{}`", plain(e), e.str("undo")?));
    let list: String = (events.iter().filter(|e| e.fleet == fleet && e.issue == Some(n)))
        .filter_map(undo)
        .collect();
    let why = format!("{line}{list}");
    cfg.fleet(fleet)?.tracker(ctx, r).close(n, None, Some(&why))?;
    let e = Event::new(ctx.now, fleet, Some(n), "closed", json!({"why": why}));
    emit(&ctx.state, cfg, e)?;
    Ok(writeln!(out, "closed {fleet}#{n}: {line}")?)
}

/// A job lane's `done --no-change <line>` before any push: its issue closes with that line.
pub fn done(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    line: &str,
) -> Result<()> {
    let pushed = crate::gate::issue_state(ctx, fleet, n)?.is_some_and(|s| s.rounds > 0);
    if pushed || empty(cfg, &working(&ctx.state)?, fleet, n).is_none() {
        return Ok(());
    }
    close(ctx, cfg, r, out, (fleet, n), line)
}

pub(crate) fn open(
    events: &std::sync::Arc<crate::events::Log>,
    fleet: &str,
    name: &str,
    title: Option<&str>,
) -> Option<u64> {
    let mine = |e: &&Event| {
        e.kind == "job-filed"
            && e.fleet == fleet
            && e.str("job") == Some(name)
            && title.is_none_or(|t| e.str("title") == Some(t))
    };
    (events.iter().filter(mine).filter_map(|e| e.issue))
        .rfind(|n| events.states.get(&(fleet.to_string(), *n)).is_none_or(|s| !s.done()))
}

/// What started a run: `tick` on the schedule, or by hand (`drover job`, the board, with the paired device in `by`).
#[derive(Clone, Copy)]
pub enum Trigger<'a> {
    Tick,
    Hand { by: Option<&'a str> },
}

/// A run's outcome.
pub enum Ran {
    Nothing(String),
    Filed { issue: u64, confirmed: bool },
}

fn checkout(ctx: &Ctx, r: &dyn Runner, f: &Fleet, fleet: &str) -> Result<String> {
    let local = f.local_path().to_string_lossy().into_owned();
    let old = ctx.state.with_file_name(format!("deps-{fleet}"));
    if old.exists() {
        let old = old.to_string_lossy();
        let rm = argv(&["-C", &local, "worktree", "remove", "--force", &old]);
        r.run("git", &rm).ok();
    }
    let dir = ctx.state.with_file_name(format!("job-{fleet}"));
    let (d, head) = (dir.to_string_lossy().into_owned(), format!("origin/{}", f.integration));
    let spec = crate::clone::refspec(&f.integration);
    ok(r, "git", &["-C", &local, "fetch", "-q", "origin", &spec])?;
    if dir.exists() {
        ok(r, "git", &["-C", &d, "checkout", "-q", "--force", "--detach", &head])?;
    } else {
        let add = ["-C", &local, "worktree", "add", "-q", "--detach", &d, &head];
        ok(r, "git", &add)?;
    }
    Ok(d)
}

#[derive(Deserialize)]
struct Item {
    item: String,
    report: String,
}

/// Run fleet `fleet`'s job `name`: its check (a pass by `tick`, or by hand on a job without `empty`, is nothing to do), at most one open issue and never a title that exists, then file, queue and start it; a title with `{item}` files one issue per item its check prints, never while that title's issue is open.
pub fn run(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, name): (&str, &str),
    how: Trigger,
) -> Result<Ran> {
    let f = cfg.fleet(fleet)?;
    let job =
        (f.jobs.get(name)).with_context(|| format!("{fleet} has no job {name}: `drover job {fleet}` lists them"))?;
    let mut vars = vec![
        ("{fleet}", fleet),
        ("{integration}", f.integration.as_str()),
        ("{drover}", ctx.exe.as_str()),
    ];
    let (mut report, mut head, mut items, mut bound) = (String::new(), String::new(), Vec::new(), Vec::new());
    if let Some(cmd) = &job.check {
        let d = checkout(ctx, r, f, fleet)?;
        if job.title.contains("{head}") {
            head = ok(r, "git", &["-C", &d, "rev-parse", "--short=7", "HEAD"])?
                .trim()
                .to_string();
        }
        let sh = format!("cd \"$0\" && {}", fill(cmd, &vars, ctx.now));
        let min = crate::gate_clock::cap_minutes(&cfg.limits);
        let limit = std::time::Duration::from_secs(min.saturating_mul(60));
        let o = r.run_for("sh", &argv(&["-c", &sh, &d]), "", limit)?;
        if o.code == 124 {
            bail!(
                "its check ran past [limits] gate_check_max_minutes ({min} min): {}",
                o.stderr.trim()
            );
        }
        let text = format!("{}{}", o.stdout, o.stderr).replace(&d, ".");
        let skip = text.lines().count().saturating_sub(200);
        report = text.lines().skip(skip).collect::<Vec<_>>().join("\n");
        items = (o.stdout.lines())
            .filter_map(|l| serde_json::from_str::<Item>(l).ok())
            .collect();
        if o.code == 0 && (matches!(how, Trigger::Tick) || job.empty.is_none()) {
            let why = match how {
                Trigger::Tick => "its check passed",
                Trigger::Hand { .. } => report
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("its check passed"),
            };
            return Ok(Ran::Nothing(why.into()));
        }
        if let Some(v) = &job.vars {
            let tail = text.lines().skip(text.lines().count().saturating_sub(5));
            bound = (text.lines().find_map(|l| bind(v, l))).with_context(|| {
                format!(
                    "its check (exit {}) printed no line like {v:?}: {}",
                    o.code,
                    tail.collect::<Vec<_>>().join("\n")
                )
            })?;
        }
    }
    vars.push(("{head}", &head));
    vars.extend(bound.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    let events = working(&ctx.state)?;
    if !job.title.contains("{item}") {
        if let Some(n) = open(&events, fleet, name, None) {
            return Ok(Ran::Nothing(format!("its issue #{n} is open")));
        }
        let title = fill(&job.title, &vars, ctx.now);
        if let Some(n) = crate::gh::titled(ctx, cfg, r, fleet, &title)? {
            return Ok(Ran::Nothing(format!("#{n} has the title {title:?}")));
        }
        vars.push(("{report}", &report));
        let body = fill(&job.body, &vars, ctx.now);
        return file(ctx, cfg, r, out, (fleet, name, job), how, (&title, &body));
    }
    let why = if items.is_empty() {
        "its check listed no item"
    } else {
        "each item's issue is open"
    };
    let mut ran = Ran::Nothing(why.into());
    for it in &items {
        let mut v = vars.clone();
        v.push(("{item}", &it.item));
        let title = fill(&job.title, &v, ctx.now);
        if open(&events, fleet, name, Some(&title)).is_some() {
            continue;
        }
        v.push(("{report}", &it.report));
        let body = fill(&job.body, &v, ctx.now);
        ran = match (ran, file(ctx, cfg, r, out, (fleet, name, job), how, (&title, &body))?) {
            (Ran::Filed { confirmed: a, .. }, Ran::Filed { issue, confirmed }) => Ran::Filed {
                issue,
                confirmed: a && confirmed,
            },
            (_, now) => now,
        };
    }
    Ok(ran)
}

fn file(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, name, job): (&str, &str, &Job),
    how: Trigger,
    (title, body): (&str, &str),
) -> Result<Ran> {
    cfg.fleet(fleet)?;
    let url = crate::hygiene::file(ctx, r, cfg, fleet, (title, body))?;
    let n: u64 = (url.trim().rsplit('/').next().and_then(|n| n.parse().ok())).context("gh issue create: no number")?;
    writeln!(out, "filed {fleet}#{n}: {title}")?;
    let by = match how {
        Trigger::Hand { by } => by,
        Trigger::Tick => None,
    };
    let mark = ["architect", "design"].contains(&job.role.as_str());
    let mut d = json!({"job": name, "title": title});
    let mut op = crate::queue::op("add", &[n], job.queue == Place::Top, None, None, None);
    if job.repro {
        op.put("repro", json!(true));
    }
    if mark {
        op.put(&job.role, json!(true));
    } else {
        d.put("role", json!(job.role));
    }
    if let Some(by) = by {
        d.put("by", json!(by));
        op.put("by", json!(by));
    }
    append(&ctx.state, &Event::new(ctx.now, fleet, Some(n), "job-filed", d))?;
    let spawn = job.queue == Place::Top && !mark;
    let confirmed = start(ctx, cfg, r, out, (fleet, n, &job.role), (op, by, spawn))?;
    Ok(Ran::Filed { issue: n, confirmed })
}

pub(crate) fn start(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n, role): (&str, u64, &str),
    (op, by, spawn): (serde_json::Value, Option<&str>, bool),
) -> Result<bool> {
    writeln!(out, "{}", crate::queue_change(ctx, cfg, fleet, op, by.map(|_| "web"))?)?;
    if !spawn {
        return Ok(true);
    }
    match crate::spawn::spawn(ctx, cfg, r, out, (fleet, n, role), &crate::spawn::Opts::default()) {
        Err(e) if e.downcast_ref::<crate::gate::Refusal>().is_some() => {
            writeln!(out, "{fleet}#{n} stays queued; drive starts it as {role}: {e}")?;
            Ok(true)
        }
        res => res,
    }
}

/// `tick`'s one step for every job: each due job of each fleet not paused runs; a failure logs `job-failed`.
pub fn tick(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) -> Result<()> {
    let events = working(&ctx.state)?;
    for (fleet, f) in cfg.fleet.iter().filter(|f| !f.1.paused) {
        if crate::recovery::batch(&events, fleet).is_some() {
            continue;
        }
        for (name, job) in &f.jobs {
            if job.every == 0 || !crate::timer::due(ctx, &format!("{name}-{fleet}"), job.every)? {
                continue;
            }
            match run(ctx, cfg, r, out, (fleet, name), Trigger::Tick) {
                Ok(Ran::Nothing(why)) => writeln!(out, "{fleet} {name}: {why}")?,
                Ok(Ran::Filed { .. }) => {}
                Err(e) => {
                    writeln!(out, "{fleet} {name}: {e:#}")?;
                    let d = json!({"job": name, "why": format!("{e:#}")});
                    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, None, "job-failed", d))?;
                }
            }
        }
    }
    Ok(())
}

/// A job's `every` as `drover job` shows it: `1d`, `12h`.
pub fn span(secs: u64) -> String {
    if secs.is_multiple_of(DAY) {
        format!("{}d", secs / DAY)
    } else {
        format!("{}h", secs / HOUR)
    }
}

/// A job as `drover job <fleet>` lists it: `every` in seconds (0: off), its last and next run, its open issue.
#[derive(serde::Serialize)]
pub struct Listed {
    pub name: String,
    pub every: u64,
    pub last: Option<u64>,
    pub next: u64,
    pub open: Option<u64>,
}

/// Fleet `fleet`'s jobs, as `drover job <fleet>` lists them.
pub fn listed(ctx: &Ctx, cfg: &Config, fleet: &str) -> Result<Vec<Listed>> {
    let (f, events) = (cfg.fleet(fleet)?, working(&ctx.state)?);
    Ok((f.jobs.iter())
        .map(|(name, job)| {
            let last = last(ctx, name, fleet);
            Listed {
                name: name.clone(),
                every: job.every,
                last,
                next: last.map_or(ctx.now, |t| t + job.every),
                open: open(&events, fleet, name, None),
            }
        })
        .collect())
}

/// Run fleet `fleet`'s job `name` by hand from the board (`by` its device): the line `drover job <fleet> <name>` prints first, logged `job-run` with `via`.
pub fn by_hand(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (fleet, name): (&str, &str),
    (by, via): (&str, &str),
) -> Result<String> {
    let mut out = vec![];
    let said = match run(ctx, cfg, r, &mut out, (fleet, name), Trigger::Hand { by: Some(by) })? {
        Ran::Nothing(why) => format!("{fleet} {name}: {why}"),
        Ran::Filed { confirmed, .. } => format!(
            "{}{}",
            String::from_utf8_lossy(&out).lines().next().unwrap_or_default(),
            if confirmed { "" } else { " (lane prompt not confirmed)" }
        ),
    };
    let d = json!({"job": name, "by": by, "via": via, "said": said});
    append(&ctx.state, &Event::new(ctx.now, fleet, None, "job-run", d).passive())?;
    Ok(said)
}

/// `drover job <fleet> [name]`.
#[derive(clap::Args)]
pub struct Args {
    pub fleet: String,
    #[arg(
        help = "The job to run now (by hand: a job with `empty` ignores its check's verdict, one without still respects it; at most one open issue still holds)"
    )]
    pub name: Option<String>,
}

/// Run `drover job`: the fleet's jobs, or one run by hand; exit 4 when the lane's prompt was not confirmed.
pub fn cli(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: &Args) -> Result<i32> {
    let fleet = a.fleet.as_str();
    let Some(name) = &a.name else {
        for j in listed(ctx, cfg, fleet)? {
            let at = |t: Option<u64>| t.map_or_else(|| "never".into(), |t| ymd(t / DAY));
            let mut s = match j.every {
                0 => "off".into(),
                e => format!("every {}   last {}   next {}", span(e), at(j.last), at(Some(j.next))),
            };
            if let Some(n) = j.open {
                s += &format!("   open #{n}");
            }
            writeln!(out, "{:<10} {s}", j.name)?;
        }
        return Ok(0);
    };
    match run(ctx, cfg, r, out, (fleet, name), Trigger::Hand { by: None })? {
        Ran::Nothing(why) => writeln!(out, "{fleet} {name}: {why}")?,
        Ran::Filed { confirmed: false, .. } => return Ok(4),
        Ran::Filed { .. } => {}
    }
    Ok(0)
}

use crate::runner::Runner;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Seek, Write};
use std::path::Path;

/// Clamps the running shell and all it starts to macOS background `QoS` (efficiency cores, throttled I/O), else `nice 10` and idle I/O.
pub const BACKGROUND: &str = "if [ -x /usr/sbin/taskpolicy ]; then /usr/sbin/taskpolicy -b -p $$; else renice -n 10 -p $$ >/dev/null; ionice -c3 -p $$ 2>/dev/null; true; fi";

/// A lane's heavy kinds (`[fleet.<n>.heavy]`: kind → command patterns) under its host's slot limits.
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct Heavy {
    pub kinds: BTreeMap<String, Vec<String>>,
    pub max: usize,
    pub kind_max: BTreeMap<String, usize>,
    pub wait_minutes: u64,
    #[serde(default)]
    pub first: bool,
}

pub(crate) const CARGO: &str =
    "cargo build*,cargo check*,cargo clippy*,cargo test*,cargo nextest*,cargo run*,cargo xtask*";

#[derive(Default)]
struct Part {
    plain: Vec<String>,
    group: Vec<Part>,
}

impl Part {
    fn args(&self) -> Vec<&str> {
        let mut w: Vec<&str> = (self.plain.iter())
            .map(String::as_str)
            .filter(|w| !w.is_empty())
            .collect();
        let at = w.iter().position(|w| !w.contains('=') || w.starts_with('-'));
        w.split_off(at.unwrap_or(w.len()))
    }

    fn plain(&self) -> String {
        self.args().join(" ")
    }

    fn flat(&self) -> Vec<&Part> {
        match self.group.as_slice() {
            [] => vec![self],
            g => g.iter().collect(),
        }
    }
}

#[derive(Default)]
struct Line {
    parts: Vec<Part>,
    part: Part,
    w: String,
    m: String,
    word: bool,
    to: bool,
    open: Option<usize>,
}

impl Line {
    fn end_word(&mut self) {
        if !self.word {
            return;
        }
        self.word = false;
        let m = std::mem::take(&mut self.m);
        self.w.clear();
        if !std::mem::take(&mut self.to) {
            self.part.plain.push(m);
        }
    }

    fn end_part(&mut self) {
        self.end_word();
        self.to = false;
        let p = std::mem::take(&mut self.part);
        self.parts.push(p);
    }

    fn push(&mut self, c: char, plain: bool) {
        self.word = true;
        self.w.push(c);
        if plain {
            self.m.push(c);
        }
    }

    fn can_open(&self) -> bool {
        !self.word && self.open.is_none() && self.part.plain.is_empty() && self.part.group.is_empty()
    }

    fn close_group(&mut self) {
        self.end_part();
        let group = self.parts.split_off(self.open.take().unwrap_or_default());
        self.part.group = group;
    }

    fn redirect(&mut self, n: Option<char>) -> usize {
        if self.word && !self.to && self.w.chars().all(|c| c.is_ascii_digit()) {
            self.word = false;
            self.m.clear();
            self.w.clear();
        } else {
            self.end_word();
        }
        self.to = true;
        usize::from(n.is_some_and(|e| matches!(e, '>' | '&' | '|')))
    }

    fn parse(cmd: &str) -> Line {
        let c: Vec<char> = cmd.chars().collect();
        let at = |i: usize| c.get(i).copied();
        let mut l = Line::default();
        let mut docs: Vec<String> = Vec::new();
        let mut i = 0;
        while let Some(ch) = at(i) {
            let n = at(i + 1);
            i += 1;
            match ch {
                '\\' => {
                    l.push(ch, false);
                    if let Some(e) = n {
                        l.push(e, true);
                        i += 1;
                    }
                }
                '\'' | '"' => {
                    l.push(ch, false);
                    while let Some(q) = at(i) {
                        i += 1;
                        l.push(q, false);
                        if q == ch {
                            break;
                        }
                        if ch == '"' && q == '\\' {
                            l.push(at(i).unwrap_or_default(), false);
                            i += 1;
                        }
                    }
                }
                '#' if !l.word => {
                    while at(i).is_some_and(|c| c != '\n') {
                        i += 1;
                    }
                }
                '(' if l.can_open() => l.open = Some(l.parts.len()),
                ')' if l.open.is_some() => l.close_group(),
                '<' if n == Some('<') && at(i + 1) != Some('<') => {
                    i += 1;
                    i += usize::from(at(i) == Some('-'));
                    while at(i).is_some_and(|c| c == ' ' || c == '\t') {
                        i += 1;
                    }
                    let mut d = String::new();
                    while let Some(q) = at(i).filter(|q| !q.is_whitespace() && !";|&<>()".contains(*q)) {
                        if !"'\"\\".contains(q) {
                            d.push(q);
                        }
                        i += 1;
                    }
                    docs.push(d);
                }
                '<' => {}
                '>' => i += l.redirect(n),
                '&' if n == Some('>') => {
                    l.end_word();
                    i += 1;
                    i += usize::from(at(i) == Some('>'));
                    l.to = true;
                }
                '&' | '|' if n == Some(ch) => {
                    i += 1;
                    l.end_part();
                }
                '(' | ')' | '&' | ';' => l.end_part(),
                '|' => {
                    i += usize::from(n == Some('&'));
                    l.end_part();
                }
                '\n' => {
                    l.end_part();
                    for d in docs.drain(..) {
                        i = skip_doc(&c, i, &d);
                    }
                }
                c if c.is_whitespace() => l.end_word(),
                c => l.push(c, true),
            }
        }
        l.end_part();
        l
    }
}

fn skip_doc(c: &[char], mut i: usize, d: &str) -> usize {
    while i < c.len() {
        let row: String = c.iter().skip(i).take_while(|&&c| c != '\n').collect();
        i += row.chars().count() + 1;
        if row.trim() == d {
            break;
        }
    }
    i
}

/// Whether shell pattern `p` (`*` any text) matches `s`.
pub fn hits(p: &str, s: &str) -> bool {
    crate::config::glob(p.replace('*', "**").as_bytes(), s.as_bytes())
}

fn matches(ps: &[String], p: &Part) -> bool {
    p.flat().iter().any(|p| ps.iter().any(|q| hits(q, &p.plain())))
}

pub(crate) const WAIT_MINUTES: u64 = 30;

/// Set to the slot folder in a held slot's command: a `drover heavy` on that folder under it runs at once in that slot.
pub const SLOT: &str = "DROVER_HEAVY_SLOT";

fn queued(p: &Part) -> bool {
    let drover = |w: &str| Path::new(w).file_name().is_some_and(|f| f == "drover");
    matches!(p.args().as_slice(), [exe, "heavy" | "hold", ..] if drover(exe))
}

impl Heavy {
    /// Fleet `f`'s kinds under host `h`'s slot limits.
    pub fn of(f: &crate::config::Fleet, h: Option<&crate::config::HostCfg>) -> Heavy {
        Heavy {
            kinds: f.heavy_kinds(),
            max: h.and_then(|h| h.heavy_max).unwrap_or(3),
            kind_max: h.map(|h| h.heavy_kind_max.clone()).unwrap_or_default(),
            wait_minutes: h.and_then(|h| h.heavy_wait_minutes).unwrap_or(WAIT_MINUTES),
            first: false,
        }
    }

    /// Fleet `f`'s heavy kinds under host `host`'s slot limits (None or unknown: the main host's).
    pub fn at(cfg: &crate::config::Config, f: &crate::config::Fleet, host: Option<&str>) -> Heavy {
        let main = || cfg.hosts.values().find(|h| h.machine.is_none());
        Self::of(f, host.and_then(|n| cfg.hosts.get(n)).or_else(main))
    }

    /// `run` as a check's `sh -c` argv in `wt` at background priority, in a slot of the kind it matches.
    pub fn check(&self, exe: &str, run: &str, wt: &str) -> Vec<String> {
        let line = self
            .kind(run)
            .map_or_else(|| run.to_string(), |kind| self.wrap(exe, kind, run));
        let sh = format!("renice -n 19 -p $$ >/dev/null 2>&1; cd \"$0\" && {line}");
        crate::runner::argv(&["-c", &sh, wt])
    }

    /// The first kind with a pattern matching one of `cmd`'s commands (leading `VAR=value` words, quoted text, comments and here-doc bodies skipped).
    pub fn kind(&self, cmd: &str) -> Option<&str> {
        let line = Line::parse(cmd);
        if line.parts.iter().flat_map(Part::flat).any(queued) {
            return None;
        }
        self.kinds
            .iter()
            .find(|(_, ps)| line.parts.iter().any(|p| matches(ps, p)))
            .map(|(k, _)| k.as_str())
    }

    /// `cmd` as a shell line under `exe heavy` in a `kind` slot.
    pub fn wrap(&self, exe: &str, kind: &str, cmd: &str) -> String {
        let mut a = [
            exe,
            "heavy",
            kind,
            "--max",
            &self.max.to_string(),
            "--wait",
            &self.wait_minutes.to_string(),
        ]
        .map(String::from)
        .to_vec();
        if let Some(m) = self.kind_max.get(kind) {
            a.extend(["--kind-max".into(), m.to_string()]);
        }
        if self.first {
            a.push("--first".into());
        }
        a.extend(["--".into(), cmd.into()]);
        let q = |w: &String| format!("'{}'", w.replace('\'', r"'\''"));
        a.iter().map(q).collect::<Vec<_>>().join(" ")
    }
}

/// `drover heavy`: a lane's heavy command and its host slot limits.
#[derive(clap::Args)]
pub struct Args {
    kind: String,
    #[arg(long)]
    max: usize,
    #[arg(long)]
    kind_max: Option<usize>,
    #[arg(long)]
    wait: u64,
    #[arg(long)]
    first: bool,
    #[arg(last = true)]
    cmd: String,
}

impl Args {
    /// Run it as `who` in slot folder `dir`'s line; `got` gets the ticket as it runs.
    pub fn run(
        self,
        r: &dyn Runner,
        dir: &Path,
        who: String,
        got: impl FnOnce(&Ticket),
        late: impl FnOnce(&Ticket, &str) -> Option<i32>,
    ) -> Result<i32> {
        if crate::config::env(SLOT).is_some_and(|s| Path::new(&s) == dir) {
            return r.attached("bash", &["-c".into(), self.cmd]);
        }
        let mut me = Ticket::new(who, self.kind, self.cmd, self.kind_max);
        me.first = self.first;
        let exec = |me: &Ticket| {
            got(me);
            r.attached("bash", &["-c".into(), me.cmd.clone()])
        };
        run_with(dir, me, (self.max, self.wait), &|| None, late, exec, r.limits())
    }
}

/// One command in a host's line, as its file in the slot folder records it (for `drover top`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Ticket {
    pub lane: String,
    pub kind: String,
    pub cmd: String,
    /// When it joined the line.
    pub since: u64,
    pub running: bool,
    pub kind_max: Option<usize>,
    #[serde(default)]
    pub max: Option<usize>,
    /// A done check's: admitted ahead of every waiting command without it.
    #[serde(default)]
    pub first: bool,
}

impl Ticket {
    /// Holder `lane`'s `kind` command, in line from now.
    pub fn new(lane: String, kind: String, cmd: String, kind_max: Option<usize>) -> Self {
        let since = crate::now();
        Ticket {
            lane,
            kind,
            cmd,
            since,
            running: false,
            kind_max,
            max: None,
            first: false,
        }
    }
}

/// Every live command in the slot folder `dir`, in line order; a dead holder's file (its lock gone) is removed.
pub fn line(dir: &Path) -> Vec<(String, Ticket)> {
    let mut all: Vec<(String, Ticket)> = (std::fs::read_dir(dir).into_iter().flatten().flatten())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".json"))
        .filter_map(|e| {
            let f = File::open(e.path()).ok()?;
            if f.try_lock().is_ok() {
                std::fs::remove_file(e.path()).ok();
                return None;
            }
            let t = serde_json::from_reader(&f).ok()?;
            Some((e.file_name().to_string_lossy().into_owned(), t))
        })
        .collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all
}

fn names(dir: &Path) -> Vec<String> {
    let mut all: Vec<String> = (std::fs::read_dir(dir).into_iter().flatten().flatten())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".json"))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    all.sort();
    all
}

fn unchanged(dir: &Path, me: &str, seen: &[String]) -> bool {
    let held = |n: &&String| File::open(dir.join(n)).is_ok_and(|f| f.try_lock().is_err());
    names(dir) == seen && seen.iter().take_while(|n| *n != me).all(|n| held(&n))
}

/// The waiting commands of `all` in admission order: done checks (`first`) ahead of the rest.
pub fn waiting(all: &[(String, Ticket)]) -> Vec<&(String, Ticket)> {
    let mut w: Vec<_> = all.iter().filter(|(_, t)| !t.running).collect();
    w.sort_by_key(|(_, t)| !t.first);
    w
}

/// A waiting command's place in its host's line, in admission order, and the holders running.
pub struct Place {
    pub nth: usize,
    pub of: usize,
    pub holders: Vec<String>,
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let th = match (self.nth % 100, self.nth % 10) {
            (11..=13, _) => "th",
            (_, 1) => "st",
            (_, 2) => "nd",
            (_, 3) => "rd",
            _ => "th",
        };
        let held = if self.holders.is_empty() {
            "none".into()
        } else {
            self.holders.join(", ")
        };
        write!(f, "{}{th} of {}, held by {held}", self.nth, self.of)
    }
}

/// Where ticket file `me` waits in slot folder `dir`'s line; None once it runs or left.
pub fn place(dir: &Path, me: &str) -> Option<Place> {
    let all = line(dir);
    let w = waiting(&all);
    let at = w.iter().position(|(n, _)| n == me)?;
    let holders = all
        .iter()
        .filter(|(_, t)| t.running)
        .map(|(_, t)| t.lane.clone())
        .collect();
    Some(Place {
        nth: at + 1,
        of: w.len(),
        holders,
    })
}

fn admitted(dir: &Path, me: &str, max: usize) -> bool {
    let all = line(dir);
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, t) in all.iter().filter(|(_, t)| t.running) {
        *kinds.entry(&t.kind).or_default() += 1;
    }
    let mut used: usize = kinds.values().sum();
    for (n, t) in waiting(&all) {
        let k = kinds.entry(&t.kind).or_default();
        if used < t.max.unwrap_or(max) && t.kind_max.is_none_or(|m| *k < m) {
            if n == me {
                return true;
            }
            used += 1;
            *k += 1;
        }
    }
    false
}

/// Wait in `dir`'s line as `me` until a slot is free and `busy` names no reason, run its command, free the slot on exit; past `wait_minutes` `late` gets the reason and its `Some(code)` ends the wait without running.
pub fn run(
    r: &dyn crate::runner::Runner,
    dir: &Path,
    me: Ticket,
    max: usize,
    wait_minutes: u64,
    busy: &dyn Fn() -> Option<String>,
    late: impl FnOnce(&Ticket, &str) -> Option<i32>,
) -> Result<i32> {
    let exec = |me: &Ticket| r.attached("bash", &["-c".into(), me.cmd.clone()]);
    run_with(dir, me, (max, wait_minutes), busy, late, exec, r.limits())
}

fn waited(mark: char, name: &str) {
    if let Some(f) = crate::config::env(crate::gate_clock::WAITS) {
        let line = format!("{mark} {} {name}\n", crate::now());
        let file = std::fs::OpenOptions::new().create(true).append(true).open(f);
        file.and_then(|mut f| f.write_all(line.as_bytes())).ok();
    }
}

fn save(f: &mut File, t: &Ticket) -> Result<()> {
    f.set_len(0)?;
    f.rewind()?;
    Ok(f.write_all(&serde_json::to_vec(t)?)?)
}

fn join(dir: &Path, me: &Ticket) -> Result<(File, String, File)> {
    std::fs::create_dir_all(dir)?;
    let guard = File::create(dir.join(".lock"))?;
    guard.lock()?;
    let nanos = crate::clock::nanos();
    let name = format!("{nanos:020}-{}.json", crate::runner::pid());
    let mut mine = File::create_new(dir.join(&name))?;
    mine.lock()?;
    save(&mut mine, me)?;
    guard.unlock()?;
    Ok((guard, name, mine))
}

fn run_with(
    dir: &Path,
    mut me: Ticket,
    (max, wait_minutes): (usize, u64),
    busy: &dyn Fn() -> Option<String>,
    late: impl FnOnce(&Ticket, &str) -> Option<i32>,
    exec: impl FnOnce(&Ticket) -> Result<i32>,
    limits: &crate::config::Limits,
) -> Result<i32> {
    me.max = Some(max);
    let (guard, name, mut mine) = join(dir, &me)?;
    waited('w', &name);
    let path = dir.join(&name);
    let slot_wait = std::time::Duration::from_millis(limits.heavy_poll_millis);
    let mut idle = std::time::Duration::from_millis(limits.poll_millis).min(slot_wait);
    let mut late = Some(late);
    let deadline = me.since + wait_minutes * 60;
    let mut seen: Option<Vec<String>> = None;
    loop {
        if (seen.as_ref()).is_some_and(|s| crate::now() < deadline && unchanged(dir, &name, s)) {
            idle = (idle * 2).min(slot_wait);
            crate::clock::sleep(idle);
            continue;
        }
        let listed = names(dir);
        guard.lock()?;
        let free = admitted(dir, &name, max);
        guard.unlock()?;
        let why = if free {
            busy()
        } else {
            Some(format!("every heavy slot is taken ({max} on this host)"))
        };
        let timed_out = crate::now() >= deadline;
        guard.lock()?;
        let go = why.is_none() && admitted(dir, &name, max);
        if !go && timed_out {
            if let Some(code) = late.take().and_then(|f| f(&me, why.as_deref().unwrap_or_default())) {
                guard.unlock()?;
                std::fs::remove_file(&path).ok();
                waited('r', &name);
                return Ok(code);
            }
        }
        if go || timed_out {
            me.running = true;
            save(&mut mine, &me)?;
            guard.unlock()?;
            waited('r', &name);
            if !go {
                me.cmd = format!("{BACKGROUND}; {}", me.cmd);
            }
            break;
        }
        guard.unlock()?;
        seen = (!free).then_some(listed);
        let pause = if free && why.is_some() {
            std::time::Duration::from_secs(limits.hold_sample_secs)
        } else {
            idle = (idle * 2).min(slot_wait);
            idle
        };
        crate::clock::sleep(pause);
    }
    let held = dir.display().to_string().replace('\'', r"'\''");
    me.cmd = format!("export {SLOT}='{held}'; {}", me.cmd);
    let code = exec(&me);
    std::fs::remove_file(&path).ok();
    code
}

/// `drover hold`: run `cmd` as holder `ci:<repo>` once the main host passes spawn admission and a heavy slot is free; 75 past `wait` minutes.
pub fn hold(ctx: &crate::Ctx, r: &dyn crate::runner::Runner, wait: u64, cmd: &[String]) -> Result<i32> {
    let (prog, args) = cmd.split_first().context("hold: no command")?;
    let cfg = crate::config::Config::load(&ctx.config)?;
    let host = crate::hosts::cards(&cfg, r).into_iter().next().and_then(|c| c.1);
    let repo = crate::config::env("GITHUB_REPOSITORY")
        .and_then(|g| g.rsplit('/').next().map(String::from))
        .or_else(|| {
            Some(
                std::env::current_dir()
                    .ok()?
                    .file_name()?
                    .to_string_lossy()
                    .into_owned(),
            )
        })
        .unwrap_or_default();
    let line = crate::hosts::quote(prog, args);
    let kind_max = host.and_then(|h| h.heavy_kind_max.get("ci").copied());
    let me = Ticket::new(format!("ci:{repo}"), "ci".into(), line, kind_max);
    let max = host.and_then(|h| h.heavy_max).unwrap_or(3);
    let on = crate::hosts::On::new(r, None);
    let busy = || {
        crate::hosts::gate(ctx, &cfg, &on)
            .1
            .map(|(code, why)| format!("{code}: {why}"))
    };
    let dir = ctx.state.with_file_name("heavy");
    let late = |_: &Ticket, why: &str| {
        crate::stderr!("drover hold: waited {wait} min, not run: {why}");
        Some(75)
    };
    let exec = |me: &Ticket| {
        let limits = r.limits();
        let w = crate::gate_clock::Watch::new(limits, &crate::gate_clock::local_load, None);
        let args = ["-c".into(), me.cmd.clone()];
        let code = r.attached_until("bash", &args, crate::gate_clock::backstop(limits, 0), &|| w.stop())?;
        if code == 124 && w.stopped() {
            crate::stderr!("drover hold: {}", w.why());
        }
        Ok(code)
    };
    run_with(&dir, me, (max, wait), &busy, late, exec, r.limits())
}

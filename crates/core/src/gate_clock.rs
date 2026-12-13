use crate::config::Limits;
use crate::runner::{argv, Runner};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The variable naming the file a check's `drover heavy` records its slot waits in: `w <since> <ticket>` on joining the line, `h <at> <ticket> <why>` while it is held back, `r <at> <ticket>` once it runs or gives up.
pub const WAITS: &str = "DROVER_SLOT_WAITS";

const LOAD: &str = "sysctl -n vm.loadavg hw.ncpu 2>/dev/null || { cut -d' ' -f1 /proc/loadavg; nproc; }";

/// `gate_check_max_minutes` (0: 3 × `gate_check_minutes`), never under `gate_check_minutes`.
pub fn cap_minutes(l: &Limits) -> u64 {
    let cap = match l.gate_check_max_minutes {
        0 => l.gate_check_minutes.saturating_mul(3),
        m => m,
    };
    cap.max(l.gate_check_minutes)
}

/// `[limits]`' gate kill keys (#2531): a gatekeeper gate's kill limit is `max(budget × factor, min_secs)` grown with the load, up to `max_secs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct GateKill {
    #[serde(rename = "gate_kill_factor")]
    pub factor: u64,
    #[serde(rename = "gate_kill_min_secs")]
    pub min_secs: u64,
    #[serde(rename = "gate_kill_max_secs")]
    pub max_secs: u64,
}

impl Default for GateKill {
    fn default() -> Self {
        GateKill {
            factor: 3,
            min_secs: 30,
            max_secs: 1800,
        }
    }
}

impl GateKill {
    pub(crate) fn cap_secs(&self, l: &Limits) -> u64 {
        match self.max_secs {
            0 => cap_minutes(l).saturating_mul(60),
            s => s,
        }
    }
}

/// The longest a clocked check may take end to end: the cap running plus `wait_minutes` in a heavy slot's line.
pub fn backstop(l: &Limits, wait_minutes: u64) -> Duration {
    Duration::from_secs(cap_minutes(l).saturating_add(wait_minutes).saturating_mul(60))
}

pub(crate) fn lease_secs(cfg: &crate::config::Config) -> u64 {
    let main = cfg.hosts.values().find(|h| h.machine.is_none());
    let wait = main.and_then(|h| h.heavy_wait_minutes);
    backstop(&cfg.limits, wait.unwrap_or(crate::heavy::WAIT_MINUTES)).as_secs()
}

fn secs(n: u64) -> f64 {
    Duration::from_secs(n).as_secs_f64()
}

/// A gate check's running clock (#1797): slot waits stop it, its limit is `gate_check_minutes` × the sampled load per core (never under 1×), up to the cap.
#[derive(Debug, Clone)]
pub struct Clock {
    base: f64,
    cap: f64,
    start: u64,
    load: f64,
    cores: f64,
    samples: f64,
    grace: f64,
}

impl Clock {
    /// A clock under `l` started at `start` (Unix seconds).
    pub fn new(l: &Limits, start: u64) -> Clock {
        Clock {
            base: secs(l.gate_check_minutes.saturating_mul(60)),
            cap: secs(cap_minutes(l).saturating_mul(60)),
            start,
            load: 0.0,
            cores: 0.0,
            samples: 0.0,
            grace: 0.0,
        }
    }

    /// A gatekeeper gate's kill clock (#2531): `max(budget × gate_kill_factor, gate_kill_min_secs)` grown with the load, up to `gate_kill_max_secs` (0: the gate check cap).
    pub fn gate(l: &Limits, k: &GateKill, budget: u64, start: u64) -> Clock {
        Clock {
            base: secs(budget.saturating_mul(k.factor).max(k.min_secs)),
            cap: secs(k.cap_secs(l)),
            ..Clock::new(l, start)
        }
    }

    /// The same clock with `extra` seconds more before `over`, counted whatever the load.
    #[must_use]
    pub fn after(self, extra: u64) -> Clock {
        Clock {
            grace: secs(extra),
            ..self
        }
    }

    pub(crate) fn per_core(&self) -> Option<f64> {
        self.mean().map(|(l, c)| l / c)
    }

    /// The limit is the cap.
    pub fn capped(&self) -> bool {
        self.limit() >= self.cap
    }

    /// One look at the host: its load average over `cores` CPUs.
    pub fn sample(&mut self, load: f64, cores: f64) {
        if load.is_finite() && load >= 0.0 && cores >= 1.0 {
            self.load += load;
            self.cores += cores;
            self.samples += 1.0;
        }
    }

    fn mean(&self) -> Option<(f64, f64)> {
        (self.samples > 0.0).then(|| (self.load / self.samples, self.cores / self.samples))
    }

    /// The running limit in seconds at the load sampled so far.
    pub fn limit(&self) -> f64 {
        let per_core = self.mean().map_or(1.0, |(l, c)| (l / c).max(1.0));
        (self.base * per_core).min(self.cap)
    }

    /// Seconds running and seconds waiting for a slot by `now`, from the slot wait records `waits`.
    pub fn times(&self, now: u64, waits: &str) -> (f64, f64) {
        let (ran, waited) = split(self.start, now, waits);
        (secs(ran), secs(waited))
    }

    /// The check has run past its limit by `now`.
    pub fn over(&self, now: u64, waits: &str) -> bool {
        self.times(now, waits).0 >= self.limit() + self.grace
    }

    /// The refusal's words: which limit applied and the wait not counted.
    pub fn why(&self, now: u64, waits: &str) -> String {
        let (ran, waited) = self.times(now, waits);
        let load = self.mean().map_or("unknown".into(), |(l, c)| format!("{l:.1}/{c:.0}"));
        format!(
            "timed out after {:.0} min running (limit {:.0} min at load {load}; {:.0} min waiting for a slot not counted)",
            ran / 60.0,
            self.limit() / 60.0,
            waited / 60.0
        )
    }
}

fn split(start: u64, now: u64, waits: &str) -> (u64, u64) {
    let (mut open, mut waited) = (None, 0u64);
    for l in waits.lines() {
        let mut w = l.split_whitespace();
        let (Some(k), Some(t)) = (w.next(), w.next().and_then(|t| t.parse::<u64>().ok())) else {
            continue;
        };
        let t = t.clamp(start, now.max(start));
        match k {
            "w" if open.is_none() => open = Some(t),
            "r" => waited += open.take().map_or(0, |o| t.saturating_sub(o)),
            _ => {}
        }
    }
    let elapsed = now.saturating_sub(start);
    let waited = (waited + open.map_or(0, |o| now.saturating_sub(o))).min(elapsed);
    (elapsed - waited, waited)
}

fn split_now(start: u64, waits: &Path) -> (u64, u64) {
    split(start, crate::now(), &std::fs::read_to_string(waits).unwrap_or_default())
}

/// A run started at `start` has run `budget` seconds by now, its slot waits recorded in `waits` not counted.
pub fn spent(start: u64, budget: u64, waits: &Path) -> bool {
    split_now(start, waits).0 >= budget
}

/// Why the command whose slot waits `waits` records still waits for a heavy slot, once its line holds it back.
pub fn holding(waits: &Path) -> Option<String> {
    let mut why = None;
    for l in std::fs::read_to_string(waits).unwrap_or_default().lines() {
        match l.splitn(4, ' ').collect::<Vec<_>>().as_slice() {
            ["w" | "r", ..] => why = None,
            ["h", _, _, w] => why = Some((*w).to_string()),
            _ => {}
        }
    }
    why
}

/// The seconds a run started at `start` has waited for a heavy slot by now, from its slot wait records `waits`.
pub fn waited(start: u64, waits: &Path) -> u64 {
    split_now(start, waits).1
}

pub(crate) fn local_load() -> Option<(f64, f64)> {
    let cores = std::thread::available_parallelism().ok()?.get();
    Some((drover_sys::load_avg()?, f64::from(u32::try_from(cores).ok()?)))
}

pub(crate) fn load_on<R: Runner + ?Sized>(r: &R) -> Option<(f64, f64)> {
    let o = r.run("sh", &argv(&["-c", LOAD])).ok().filter(|o| o.code == 0)?;
    let mut lines = o.stdout.lines();
    let load = lines.next()?.split_whitespace().find_map(|w| w.parse().ok())?;
    Some((load, lines.next()?.trim().parse().ok()?))
}

/// A clock under watch: `stop` samples the load every `hold_sample_secs` and answers whether the check ran past its limit.
pub struct Watch<'a> {
    clock: RefCell<Clock>,
    sampled: Cell<Option<u64>>,
    stopped: Cell<bool>,
    every: u64,
    load: &'a dyn Fn() -> Option<(f64, f64)>,
    waits: Option<PathBuf>,
}

impl<'a> Watch<'a> {
    /// A clock starting now under `l`, sampling `load`, reading slot waits from `waits`.
    pub fn new(l: &Limits, load: &'a dyn Fn() -> Option<(f64, f64)>, waits: Option<PathBuf>) -> Self {
        Watch::on(Clock::new(l, crate::now()), l.hold_sample_secs, load, waits)
    }

    /// `clock` under watch, sampling `load` every `every` seconds.
    pub fn on(clock: Clock, every: u64, load: &'a dyn Fn() -> Option<(f64, f64)>, waits: Option<PathBuf>) -> Self {
        Watch {
            clock: RefCell::new(clock),
            sampled: Cell::new(None),
            stopped: Cell::new(false),
            every,
            load,
            waits,
        }
    }

    /// The clock as sampled so far.
    pub fn clock(&self) -> Clock {
        self.clock.borrow().clone()
    }

    fn waits(&self) -> String {
        (self.waits.as_ref())
            .and_then(|w| std::fs::read_to_string(w).ok())
            .unwrap_or_default()
    }

    /// Whether the check ran past its limit now.
    pub fn stop(&self) -> bool {
        let now = crate::now();
        if self.sampled.get().is_none_or(|t| now >= t + self.every) {
            self.sampled.set(Some(now));
            if let Some((l, c)) = (self.load)() {
                self.clock.borrow_mut().sample(l, c);
            }
        }
        let clock = self.clock.borrow();
        let over = clock.over(now, "") && clock.over(now, &self.waits());
        self.stopped.set(over);
        over
    }

    /// `stop` ended the check.
    pub fn stopped(&self) -> bool {
        self.stopped.get()
    }

    /// The refusal's words now.
    pub fn why(&self) -> String {
        self.clock.borrow().why(crate::now(), &self.waits())
    }
}

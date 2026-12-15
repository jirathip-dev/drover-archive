use crate::runner::{Out, Runner};
use anyhow::Result;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(super) fn guard<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

type Probed = std::sync::Arc<std::sync::Mutex<BTreeMap<String, Out>>>;

thread_local! {
    static PROBED: Probed = Probed::default();
}

pub(super) struct Laps(
    std::time::Instant,
    std::time::Instant,
    Vec<(&'static str, std::time::Duration)>,
    Option<(f64, f64)>,
);

fn usage() -> Option<(f64, f64)> {
    let u = drover_sys::rusage()?;
    let n = |x: i64| Some(f64::from(u32::try_from(x).ok()?));
    let cpu = n(u[0])? + n(u[2])? + (n(u[1])? + n(u[3])?) / 1e6;
    let kb = if cfg!(target_os = "macos") { u[4] / 1024 } else { u[4] };
    Some((cpu, n(kb)? / 1024.0))
}

impl Laps {
    pub(super) fn new() -> Self {
        PROBED.with(|m| guard(m).clear());
        Self(crate::clock::instant(), crate::clock::instant(), Vec::new(), usage())
    }
    pub(super) fn lap(&mut self, step: &'static str) {
        self.2.push((step, self.1.elapsed()));
        self.1 = crate::clock::instant();
    }
    pub(super) fn ms(&self) -> (u64, Value) {
        let ms = |d: std::time::Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
        let mut each = BTreeMap::<&str, u64>::new();
        for (k, t) in &self.2 {
            let e = each.entry(k).or_default();
            *e = e.saturating_add(ms(*t));
        }
        (ms(self.0.elapsed()), json!(each))
    }
    pub(super) fn with(&self, mut d: Value) -> Value {
        let r1 = |d: std::time::Duration| (d.as_secs_f64() * 10.0).round() / 10.0;
        let mut each = BTreeMap::<&str, std::time::Duration>::new();
        for (k, t) in &self.2 {
            *each.entry(k).or_default() += *t;
        }
        let slow = each
            .iter()
            .max_by_key(|s| s.1)
            .map(|(k, t)| (*k, *t))
            .unwrap_or_default();
        let steps: serde_json::Map<_, _> = each.iter().map(|(k, t)| ((*k).to_string(), json!(r1(*t)))).collect();
        let more = [
            ("secs", json!(r1(self.0.elapsed()))),
            ("step", json!(slow.0)),
            ("step_secs", json!(r1(slow.1))),
        ];
        let used = self.3.zip(usage()).map(|((c0, _), (c1, mb))| {
            [
                ("cpu_secs", json!(((c1 - c0) * 10.0).round() / 10.0)),
                ("peak_mb", json!(mb.round())),
            ]
        });
        if let Some(o) = d.as_object_mut() {
            o.extend(
                more.into_iter()
                    .chain(used.into_iter().flatten())
                    .map(|(k, v)| (k.to_string(), v)),
            );
            o.insert("steps".into(), steps.into());
        }
        d
    }
}

pub(super) struct Memo<'a>(&'a dyn Runner, Probed);

impl<'a> Memo<'a> {
    pub(super) fn here(r: &'a dyn Runner) -> Self {
        Self(r, PROBED.with(std::sync::Arc::clone))
    }
    fn once(&self, k: String, call: impl FnOnce() -> Result<Out>) -> Result<Out> {
        if let Some(o) = guard(&self.1).get(&k) {
            return Ok(o.clone());
        }
        let o = call()?;
        guard(&self.1).insert(k, o.clone());
        Ok(o)
    }
}

impl Runner for Memo<'_> {
    fn run(&self, prog: &str, args: &[String]) -> Result<Out> {
        self.once(crate::snapshot::key(prog, args), || self.0.run(prog, args))
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> Result<Out> {
        self.once(crate::snapshot::key_in(prog, args, input), || {
            self.0.run_in(prog, args, input)
        })
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, limit: std::time::Duration) -> Result<Out> {
        let k = crate::snapshot::key_in(prog, args, input);
        self.once(k, || self.0.run_for(prog, args, input, limit))
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
    fn cpu_ticks(&self) -> Option<(u64, u64)> {
        self.0.cpu_ticks()
    }
    fn load(&self) -> Option<(f64, f64)> {
        self.0.load()
    }
    fn shed(&self) -> Option<crate::shed::Shed> {
        self.0.shed()
    }
    fn limits(&self) -> &crate::config::Limits {
        self.0.limits()
    }
}

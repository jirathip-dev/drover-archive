use crate::config::Config;
use crate::events::{append, Event};
use crate::Ctx;
use anyhow::Result;
use serde_json::json;

/// How the process ends when a pass passes its deadline, set by the binary; unset, the pass returns `Late` instead.
pub static PAST_DEADLINE: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// A pass or kick ran past its `pass_max_secs`: the CLI exits 124 on it.
#[derive(Debug)]
pub struct Late(pub u64);

impl std::fmt::Display for Late {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the pass ran past its {} s deadline (pass_max_secs)", self.0)
    }
}

impl std::error::Error for Late {}

pub(super) struct Deadline {
    _end: std::sync::mpsc::Sender<()>,
    hit: std::sync::Arc<std::sync::atomic::AtomicBool>,
    secs: u64,
}

impl Deadline {
    pub(super) fn over<T>(&self, res: Result<T>) -> Result<T> {
        if self.hit.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Late(self.secs).into());
        }
        res
    }
}

pub(super) fn deadline(ctx: &Ctx, cfg: &Config, fleet: &str, kick: Option<u64>) -> Deadline {
    let (end, rx) = std::sync::mpsc::channel::<()>();
    let (state, fleet, secs) = (ctx.state.clone(), fleet.to_string(), cfg.limits.pass_max_secs);
    let hit = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = hit.clone();
    if crate::sim::now().is_some() {
        return Deadline { _end: end, hit, secs };
    }
    crate::clock::end_in(std::time::Duration::from_secs(secs));
    std::thread::spawn(move || {
        let late = rx.recv_timeout(std::time::Duration::from_secs(secs));
        if late != Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            return;
        }
        let mark = state.with_file_name(format!("drive-{fleet}.lock.step"));
        let step = if let Some(n) = kick {
            format!("kick #{n}")
        } else {
            let last = mark.with_file_name(format!("drive-{fleet}.last"));
            std::fs::write(last, crate::now().to_string()).ok();
            std::fs::read_to_string(&mark).unwrap_or_default().trim().to_string()
        };
        let d = json!({"secs": secs, "step": step, "ended": true});
        append(&state, &Event::new(crate::now(), &fleet, kick, "pass-slow", d)).ok();
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(end) = PAST_DEADLINE.get() {
            end();
        }
    });
    Deadline { _end: end, hit, secs }
}

#[cfg(test)]
mod tests {
    use crate::config::Config;
    use crate::sim::{set, Hooks};
    use crate::Ctx;

    #[test]
    fn a_simulated_pass_arms_no_wall_clock_deadline() {
        let dir = std::env::temp_dir().join(format!("drover-deadline-sim-{}", crate::runner::pid()));
        let ctx = Ctx {
            config: dir.join("fleet.toml"),
            state: dir.join("events.jsonl"),
            worktrees: dir.join("w"),
            exe: "drover".into(),
            now: 1,
            home: dir.clone(),
        };
        set(Some(Hooks {
            now: Box::new(|| 1),
            pid: 1,
            point: Box::new(|_| Ok(())),
            sleep: None,
        }));
        let end = super::deadline(&ctx, &Config::default(), "f", None);
        set(None);
        assert_eq!(crate::clock::left(), None);
        assert!(end.over(Ok(())).is_ok());
        assert!(!dir.exists());
    }
}

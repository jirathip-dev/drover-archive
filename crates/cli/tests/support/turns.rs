use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

const OWN_ENV: [&str; 22] = [
    "answer_delivery",
    "assert_time",
    "autonomy",
    "blocked_respawn",
    "board_errors",
    "design_stage",
    "done_gate",
    "extend_ask",
    "gone_cwd",
    "hung_read",
    "kick",
    "lane_asks",
    "orchestrator_attach",
    "orchestrator_names",
    "orchestrator_reviews",
    "outbox",
    "paused_delivery",
    "shed",
    "timer_install",
    "triage",
    "turn",
    "webpush",
];

const SET_DIRECTLY: [&str; 2] = ["PATH", "HOME"];

struct Owner {
    module: &'static str,
    threads: usize,
    vars: Vec<(String, Option<OsString>)>,
    cwd: Option<PathBuf>,
}

struct Turns {
    readers: usize,
    waiting: usize,
    owner: Option<Owner>,
}

static TURNS: Mutex<Turns> = Mutex::new(Turns {
    readers: 0,
    waiting: 0,
    owner: None,
});
static CHANGED: Condvar = Condvar::new();

fn turns() -> MutexGuard<'static, Turns> {
    TURNS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn wait(t: MutexGuard<'static, Turns>) -> MutexGuard<'static, Turns> {
    CHANGED.wait(t).unwrap_or_else(PoisonError::into_inner)
}

struct Turn {
    owns: bool,
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut t = turns();
        if !self.owns {
            t.readers -= 1;
        } else if let Some(o) = t.owner.as_mut() {
            o.threads -= 1;
            if o.threads == 0 {
                if let Some(o) = t.owner.take() {
                    for (k, v) in o.vars {
                        match v {
                            Some(v) => std::env::set_var(k, v),
                            None => std::env::remove_var(k),
                        }
                    }
                    if let Some(d) = o.cwd {
                        std::env::set_current_dir(d).ok();
                    }
                }
            }
        }
        drop(t);
        CHANGED.notify_all();
    }
}

thread_local!(static HELD: std::cell::RefCell<Option<Turn>> = const { std::cell::RefCell::new(None) });

fn test_module() -> Option<String> {
    let name = std::thread::current().name()?.to_string();
    name.split_once("::").map(|(m, _)| m.to_string())
}

pub fn take() {
    let Some(module) = test_module() else { return };
    if HELD.with(|h| h.borrow().is_some()) {
        return;
    }
    let own = OWN_ENV.iter().find(|m| **m == module).copied();
    let mut t = turns();
    if let Some(module) = own {
        t.waiting += 1;
        loop {
            match t.owner.as_ref().map(|o| o.module == module) {
                Some(true) => {
                    if let Some(o) = t.owner.as_mut() {
                        o.threads += 1;
                    }
                    break;
                }
                None if t.readers == 0 => {
                    let keys = super::LANE_ENV.iter().chain(SET_DIRECTLY.iter());
                    let vars = keys.map(|k| ((*k).to_string(), std::env::var_os(k))).collect();
                    let cwd = std::env::current_dir().ok();
                    t.owner = Some(Owner {
                        module,
                        threads: 1,
                        vars,
                        cwd,
                    });
                    break;
                }
                _ => t = wait(t),
            }
        }
        t.waiting -= 1;
    } else {
        while t.owner.is_some() || t.waiting > 0 {
            t = wait(t);
        }
        t.readers += 1;
    }
    drop(t);
    HELD.with(|h| *h.borrow_mut() = Some(Turn { owns: own.is_some() }));
}

pub fn remember(k: &str) {
    if let Some(o) = turns().owner.as_mut() {
        if !o.vars.iter().any(|(v, _)| v == k) {
            o.vars.push((k.to_string(), std::env::var_os(k)));
        }
    }
}

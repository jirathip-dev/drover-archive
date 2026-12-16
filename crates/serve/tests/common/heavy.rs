use super::{tmpdir, CONFIG};
use serde_json::{json, Value};
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

pub const JOB: &str = "echo $$ > \"pid-$1\"; echo \"start $1\" >> log; for i in $(seq 200); do [ -f \"go-$1\" ] || [ ! -f \"$0\" ] && break; sleep 0.05; done; [ -f \"go-$1\" ] || exit 1; echo \"end $1\" >> log\n";

pub const IDLE: &str = "min_cpu_idle = -1.0\nmin_free_gb = 0.0\nmin_free_mem_gb = 0.0\n";

pub const FAST_POLL: &str = "heavy_poll_millis = 20\n";

pub fn lane(host: &str) -> PathBuf {
    host_with(&format!("{IDLE}{FAST_POLL}"), host)
}

pub fn host_with(limits: &str, host: &str) -> PathBuf {
    let d = tmpdir("heavy");
    let heavy = "\n[fleet.sendmeter.heavy]\nlint = [\"sh lint.sh*\"]\ntest = [\"*test.sh*\"]\n";
    let conf = CONFIG.replace("[limits]\n", &format!("[limits]\n{limits}"));
    let cfg = format!("{conf}{heavy}\n[hosts.host_a]\nheavy_max = 2\n{host}\n");
    std::fs::write(d.join("fleet.toml"), cfg).unwrap();
    std::fs::write(d.join("lint.sh"), JOB).unwrap();
    std::fs::write(d.join("test.sh"), JOB).unwrap();
    d
}

pub fn in_lane(prog: &str, d: &Path) -> Command {
    let mut c = Command::new(prog);
    for k in [
        "DROVER_SCRATCH_TARGET",
        "DROVER_RULES",
        "DROVER_OUTBOX",
        "DROVER_THREAD",
        "DROVER_HEAVY_SLOT",
    ] {
        c.env_remove(k);
    }
    c.current_dir(d)
        .env("DROVER_LANE", "sendmeter:24:impl")
        .env("DROVER_HOST", "host_a")
        .env("FLEET_CONFIG", d.join("fleet.toml"))
        .env("FLEET_STATE", d.join("state/events.jsonl"));
    c
}

pub fn hook(d: &Path, cmd: &str) -> String {
    let mut child = in_lane(crate::common::drover_bin(), d)
        .args(["hook", "--role", "impl"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let input = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "cwd": d, "tool_input": {"command": cmd}});
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

pub fn tickets(d: &Path) -> Vec<drover::heavy::Ticket> {
    drover::heavy::line(&d.join("state/heavy"))
        .into_iter()
        .map(|(_, t)| t)
        .collect()
}

pub fn log(d: &Path) -> String {
    std::fs::read_to_string(d.join("log")).unwrap_or_default()
}

pub struct Job(pub Option<Child>);

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            drover_sys::kill_group(c.id());
            c.wait().unwrap();
        }
    }
}

pub fn go(d: &Path, job: &str) {
    std::fs::write(d.join(format!("go-{job}")), "").unwrap();
}

pub fn finish(jobs: Vec<Job>) {
    for mut j in jobs {
        let mut c = j.0.take().unwrap();
        assert!(c.wait().unwrap().success());
    }
}

pub fn until(what: &str, ok: impl Fn() -> bool) {
    let end = drover::clock::instant() + Duration::from_secs(20);
    while !ok() {
        assert!(drover::clock::instant() < end, "timed out waiting for {what}");
        drover::clock::sleep(Duration::from_millis(20));
    }
}

pub fn start(d: &Path, cmd: &str) -> Job {
    let out: Value = serde_json::from_str(&hook(d, cmd)).unwrap();
    let wrapped = out["hookSpecificOutput"]["updatedInput"]["command"]
        .as_str()
        .unwrap()
        .to_string();
    let n = tickets(d).len();
    let child = in_lane("bash", d)
        .args(["-c", &wrapped])
        .process_group(0)
        .spawn()
        .unwrap();
    let job = Job(Some(child));
    until("its ticket", || tickets(d).len() > n);
    job
}

pub fn fast_clock_from(start: u64, step: u64) -> std::sync::Arc<std::sync::atomic::AtomicU64> {
    let t = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(start));
    let at = std::sync::Arc::clone(&t);
    drover::sim::set(Some(drover::sim::Hooks {
        now: Box::new(move || at.fetch_add(step, std::sync::atomic::Ordering::SeqCst)),
        pid: std::process::id(),
        point: Box::new(|_| Ok(())),
        sleep: None,
    }));
    t
}

pub fn hold(slots: &Path, lane: &str, cmd: String) -> std::thread::JoinHandle<i32> {
    let (slots, lane) = (slots.to_path_buf(), lane.to_string());
    std::thread::spawn(move || {
        let me = drover::heavy::Ticket::new(lane, "ci".into(), cmd, None);
        drover::heavy::run(&drover::runner::Real, &slots, me, 1, 10_000, &|| None, |_, _| None).unwrap()
    })
}

pub fn held_until(go: &Path) -> String {
    format!(
        "for i in $(seq 400); do [ -f '{}' ] && break; sleep 0.05; done",
        go.display()
    )
}

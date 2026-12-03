//! A `local` forge's CI: its one check (`gates`, the fleet's `local_check`) run on our own hosts once per PR head,
//! after a passed `turn done`, kept as a state.db row and read back as a `CheckRun` of the head's rollup.
use crate::config::{Config, Fleet};
use crate::events::{fold, working, Json};
use crate::runner::{argv, ok, Runner};
use crate::Ctx;
use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The check's name in the rollup (and the only one a local fleet's `required_checks` may name).
pub const NAME: &str = "gates";
/// `local_check` when unset and the clone has the gatekeeper wrapper: its full check.
pub const DEFAULT: &str = crate::gatekeeper::CHECK;
/// A started row whose run has not taken it (its pid) this long is queued again.
const START_SECS: u64 = 120;
/// The log lines a fix brief carries.
pub const TAIL_LINES: usize = 80;
/// `drover hold`'s exit when no heavy slot came within its wait: the check goes back in the queue.
const NO_SLOT: i32 = 75;

const COLUMNS: &str = "fleet, head_sha, name, state, queued_at, started_at, finished_at, log_path, host, pid";

/// One check row: `queued`, `running`, `success`, `failure` or `error` (timed out, or could not start).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub fleet: String,
    pub head_sha: String,
    pub name: String,
    pub state: String,
    pub queued_at: u64,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    pub log_path: String,
    /// The host it runs (ran) on, and its run's pid there (0 until the run takes the row).
    pub host: Option<String>,
    pub pid: u32,
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Check> {
    Ok(Check {
        fleet: r.get(0)?,
        head_sha: r.get(1)?,
        name: r.get(2)?,
        state: r.get(3)?,
        queued_at: r.get(4)?,
        started_at: r.get(5)?,
        finished_at: r.get(6)?,
        log_path: r.get(7)?,
        host: r.get(8)?,
        pid: r.get(9)?,
    })
}

fn db<T>(ctx: &Ctx, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
    crate::db::tracker(&ctx.state, f)
}

fn time(t: u64) -> String {
    format!("{}Z", crate::spawn::iso(t))
}

impl Check {
    /// Done: success, failure or error.
    pub fn finished(&self) -> bool {
        matches!(self.state.as_str(), "success" | "failure" | "error")
    }

    /// The row as gh's `CheckRun` rollup entry; its `detailsUrl` is the log's path.
    pub fn rollup(&self) -> Value {
        let status = match self.state.as_str() {
            "queued" => "QUEUED",
            "running" => "IN_PROGRESS",
            _ => "COMPLETED",
        };
        let conclusion = match self.state.as_str() {
            "success" => "SUCCESS",
            "failure" => "FAILURE",
            "error" => "TIMED_OUT",
            _ => "",
        };
        let at = |t: Option<u64>| t.map_or(Value::Null, |t| json!(time(t)));
        json!({"__typename": "CheckRun", "name": self.name, "workflowName": "local", "status": status,
            "conclusion": conclusion, "startedAt": at(self.started_at), "completedAt": at(self.finished_at),
            "detailsUrl": self.log_path})
    }
}

/// Where the check of `fleet` at `sha` writes its output.
pub fn log_path(ctx: &Ctx, fleet: &str, sha: &str) -> PathBuf {
    ctx.state
        .with_file_name("checks")
        .join(format!("{fleet}-{sha}-{NAME}.log"))
}

/// The `gates` row of `fleet` at `sha`, if any.
pub fn get(ctx: &Ctx, fleet: &str, sha: &str) -> Result<Option<Check>> {
    let q = format!("SELECT {COLUMNS} FROM checks WHERE fleet = ?1 AND head_sha = ?2 AND name = ?3");
    db(ctx, |c| {
        Ok(c.query_row(&q, params![fleet, sha.to_lowercase(), NAME], row)
            .optional()?)
    })
}

/// `fleet`'s rows in `state`, oldest queued first.
pub fn rows(ctx: &Ctx, fleet: &str, state: &str) -> Result<Vec<Check>> {
    let q = format!("SELECT {COLUMNS} FROM checks WHERE fleet = ?1 AND state = ?2 ORDER BY queued_at, head_sha");
    db(ctx, |c| {
        let mut s = c.prepare(&q)?;
        let all = s.query_map(params![fleet, state], row)?;
        Ok(all.collect::<rusqlite::Result<Vec<_>>>()?)
    })
}

/// The rows at `sha` as `CheckRun` rollup entries.
pub fn rollup(ctx: &Ctx, fleet: &str, sha: &str) -> Result<Vec<Value>> {
    Ok(get(ctx, fleet, sha)?.iter().map(Check::rollup).collect())
}

fn insert(c: &Connection, ctx: &Ctx, fleet: &str, sha: &str) -> Result<usize> {
    let q = "INSERT OR IGNORE INTO checks (fleet, head_sha, name, state, queued_at, log_path, pid) \
        VALUES (?1, ?2, ?3, 'queued', ?4, ?5, 0)";
    let log = log_path(ctx, fleet, &sha.to_lowercase());
    Ok(c.execute(
        q,
        params![fleet, sha.to_lowercase(), NAME, ctx.now, log.to_string_lossy()],
    )?)
}

/// Queue the check of `fleet` at `sha` once: false when the head has a row already (once per head).
pub fn queue(ctx: &Ctx, fleet: &str, sha: &str) -> Result<bool> {
    if sha.trim().is_empty() {
        bail!("no head to check");
    }
    db(ctx, |c| Ok(insert(c, ctx, fleet, sha)? == 1))
}

/// `rerun`: drop `sha`'s row and queue it again (a run still going finds its row gone and keeps no result).
pub fn rerun(ctx: &Ctx, fleet: &str, sha: &str) -> Result<()> {
    db(ctx, |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let q = "DELETE FROM checks WHERE fleet = ?1 AND head_sha = ?2 AND name = ?3";
        tx.execute(q, params![fleet, sha.to_lowercase(), NAME])?;
        insert(&tx, ctx, fleet, sha)?;
        tx.commit()?;
        Ok(())
    })
}

/// Take queued `sha` for a run on `host` (pid 0 until the run reports): false when it is not queued (another pass,
/// or a run, has it), so a check never runs twice at once.
fn claim(ctx: &Ctx, fleet: &str, sha: &str, host: &str) -> Result<bool> {
    let q = "UPDATE checks SET state = 'running', started_at = ?4, finished_at = NULL, host = ?5, pid = 0 \
        WHERE fleet = ?1 AND head_sha = ?2 AND name = ?3 AND state = 'queued'";
    db(
        ctx,
        |c| Ok(c.execute(q, params![fleet, sha, NAME, ctx.now, host])? == 1),
    )
}

/// Put `sha`'s run (pid `pid` on `host`) back in the queue.
fn requeue(ctx: &Ctx, fleet: &str, sha: &str, (host, pid): (&str, u32)) -> Result<bool> {
    let q = "UPDATE checks SET state = 'queued', started_at = NULL, finished_at = NULL, pid = 0 \
        WHERE fleet = ?1 AND head_sha = ?2 AND name = ?3 AND state = 'running' AND host = ?4 AND pid = ?5";
    db(ctx, |c| Ok(c.execute(q, params![fleet, sha, NAME, host, pid])? == 1))
}

/// The run's own claim on `sha`: a queued row, or a running one on `host` no live run holds (pid 0, or `dead`).
/// None while another run has it, or once it finished.
fn adopt(
    ctx: &Ctx,
    fleet: &str,
    sha: &str,
    (host, me): (&str, u32),
    dead: &dyn Fn(u32) -> bool,
) -> Result<Option<Check>> {
    db(ctx, |c| {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let q = format!("SELECT {COLUMNS} FROM checks WHERE fleet = ?1 AND head_sha = ?2 AND name = ?3");
        let Some(mut ch) = tx.query_row(&q, params![fleet, sha, NAME], row).optional()? else {
            return Ok(None);
        };
        let free = match ch.state.as_str() {
            "queued" => true,
            "running" => ch.host.as_deref() == Some(host) && (ch.pid == 0 || ch.pid == me || dead(ch.pid)),
            _ => false,
        };
        if !free {
            return Ok(None);
        }
        let started = if ch.state == "queued" {
            ctx.now
        } else {
            ch.started_at.unwrap_or(ctx.now)
        };
        let q = "UPDATE checks SET state = 'running', started_at = ?4, finished_at = NULL, host = ?5, pid = ?6 \
            WHERE fleet = ?1 AND head_sha = ?2 AND name = ?3";
        tx.execute(q, params![fleet, sha, NAME, started, host, me])?;
        tx.commit()?;
        (ch.state, ch.started_at, ch.host, ch.pid) = ("running".into(), Some(started), Some(host.into()), me);
        Ok(Some(ch))
    })
}

/// Record the run's result; false when its row is no longer its own (a rerun replaced it).
fn finish(ctx: &Ctx, fleet: &str, sha: &str, (host, pid): (&str, u32), state: &str) -> Result<bool> {
    let q = "UPDATE checks SET state = ?6, finished_at = ?7 \
        WHERE fleet = ?1 AND head_sha = ?2 AND name = ?3 AND state = 'running' AND host = ?4 AND pid = ?5";
    let at = crate::now().max(ctx.now);
    db(ctx, |c| {
        Ok(c.execute(q, params![fleet, sha, NAME, host, pid, state, at])? == 1)
    })
}

/// The issue whose open PR has `sha` as its head, read through the local forge.
fn issue_at(ctx: &Ctx, r: &dyn Runner, f: &Fleet, sha: &str) -> Option<u64> {
    let forge = super::local::LocalForge::new(ctx, r, f);
    let open = forge.all("open").ok()?;
    let hit = open
        .into_iter()
        .find(|p| forge.head(&p.branch).is_some_and(|h| h.eq_ignore_ascii_case(sha)))?;
    hit.issue
}

/// Drive's step for a local fleet: queue each open PR head a passed `turn done` named and no row has yet; put a
/// running row whose run is gone (host restart) back in the queue; start each queued row's run (`drover forge check`).
pub fn pass(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    let Some(dir) = f.forge_dir() else { return Ok(()) };
    if !dir.exists() {
        return Ok(());
    }
    let ev = working(&ctx.state)?;
    let forge = super::local::LocalForge::new(ctx, r, f);
    for s in fold(&ev).into_values().filter(|s| s.fleet == fleet && !s.done()) {
        let done = ev
            .iter()
            .rfind(|e| e.is("turn-end", fleet, s.issue) && e.str("state") == Some("done") && e.str("sha").is_some());
        let Some(sha) = done.and_then(|e| e.str("sha")).filter(|h| !h.is_empty()) else {
            continue;
        };
        let branch = crate::gate::branch_of(Some(&s), s.issue);
        let open = forge.for_branch(&branch)?.is_some_and(|p| p.state == "OPEN");
        if open && forge.head(&branch).as_deref() == Some(sha) && queue(ctx, fleet, sha)? {
            writeln!(out, "{fleet} #{} check {NAME} queued at {sha:.7}", s.issue)?;
        }
    }
    let host = crate::db::host();
    for c in rows(ctx, fleet, "running")?
        .into_iter()
        .filter(|c| c.host.as_deref() == Some(&host))
    {
        let age = ctx.now.saturating_sub(c.started_at.unwrap_or_default());
        let gone = match c.pid {
            0 => age >= START_SECS,
            pid => !crate::drive::alive(r, &pid.to_string(), age),
        };
        if gone && requeue(ctx, fleet, &c.head_sha, (&host, c.pid))? {
            let why = match c.pid {
                0 => format!("its run did not start in {START_SECS} s"),
                p => format!("its run (pid {p}) is gone"),
            };
            writeln!(out, "{fleet} check {NAME} at {:.7} queued again: {why}", c.head_sha)?;
        }
    }
    for c in rows(ctx, fleet, "queued")? {
        if !claim(ctx, fleet, &c.head_sha, &host)? {
            continue;
        }
        let meta = ctx.state.with_file_name("checks").join("runs.log");
        std::fs::create_dir_all(meta.parent().unwrap_or(Path::new("."))).ok();
        let args = argv(&["forge", "check", fleet, &c.head_sha]);
        let at = issue_at(ctx, r, f, &c.head_sha).map_or(String::new(), |n| format!(" #{n}"));
        match r.detach(&ctx.exe, &args, &meta) {
            Ok(pid) => writeln!(
                out,
                "{fleet}{at} check {NAME} started at {:.7} (pid {pid}): {}",
                c.head_sha, c.log_path
            )?,
            Err(e) => {
                requeue(ctx, fleet, &c.head_sha, (&host, 0))?;
                writeln!(
                    out,
                    "{fleet}{at} check {NAME} at {:.7} did not start: {e:#}",
                    c.head_sha
                )?;
            }
        }
    }
    Ok(())
}

/// `drover forge check <fleet> <sha>`, the run drive starts: a fresh checkout of `sha` from the bare repo in scratch
/// (never a lane's worktree), the fleet's `local_check` there under `drover hold`'s heavy-slot admission, its output
/// in the row's log; exit 0 → success, else failure, past the limit → error. A row another run holds, or one already
/// finished, is left alone (once per head).
pub fn run(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, (fleet, sha): (&str, &str)) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    let Some(dir) = f.forge_dir() else {
        bail!("fleet {fleet} has forge = \"github\": its CI is GitHub's");
    };
    let sha = sha.trim().to_lowercase();
    let (host, me) = (crate::db::host(), crate::runner::pid());
    let dead = |pid: u32| !crate::drive::alive(r, &pid.to_string(), 0);
    let Some(c) = adopt(ctx, fleet, &sha, (&host, me), &dead)? else {
        let st = get(ctx, fleet, &sha)?.map_or_else(|| "no row".to_string(), |c| c.state);
        writeln!(out, "{fleet} check {NAME} at {sha:.7}: not run ({st})")?;
        return Ok(0);
    };
    let cmd = f.local_check.clone().unwrap_or_else(|| DEFAULT.into());
    let log = PathBuf::from(&c.log_path);
    if let Some(p) = log.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(&log, format!("# drover check {NAME} at {sha} on {host}: {cmd}\n"))?;
    let note = |s: &str| {
        let mut l = std::fs::File::options().append(true).open(&log)?;
        writeln!(l, "{s}")
    };
    let scratch = ctx.state.with_file_name(format!("check-{fleet}-{sha:.12}"));
    std::fs::remove_dir_all(&scratch).ok();
    let (src, dst) = (dir.to_string_lossy(), scratch.to_string_lossy());
    let checkout = ok(r, "git", &["clone", "-q", "--no-checkout", src.as_ref(), dst.as_ref()])
        .and_then(|_| ok(r, "git", &["-C", dst.as_ref(), "checkout", "-q", "--detach", &sha]));
    let (state, why) = checkout.map_or_else(
        |e| ("error", format!("checkout of {sha:.7} failed: {e:#}")),
        |_| held(ctx, cfg, r, f, (&scratch, &log), &cmd),
    );
    keep_files(&scratch, &log);
    std::fs::remove_dir_all(&scratch).ok();
    note(&format!("# drover check {NAME}: {state} ({why})"))?;
    let kept = if state == "queued" {
        requeue(ctx, fleet, &sha, (&host, me))?
    } else {
        finish(ctx, fleet, &sha, (&host, me), state)?
    };
    if !kept {
        writeln!(
            out,
            "{fleet} check {NAME} at {sha:.7}: {state}, not kept (its row was replaced)"
        )?;
        return Ok(0);
    }
    writeln!(
        out,
        "{fleet} check {NAME} at {sha:.7}: {state} ({why}) · {}",
        c.log_path
    )?;
    Ok(i32::from(state != "success"))
}

fn keep_files(dir: &Path, log: &Path) {
    let kept = dir.join("target/gatekeeper/files");
    let to = log.with_extension("files");
    std::fs::remove_dir_all(&to).ok();
    if kept.is_dir() {
        std::fs::rename(&kept, &to).ok();
    }
}

/// `cmd` in the checkout `dir` under `drover hold` (the main host's spawn admission and a heavy slot), its output
/// appended to `log`, within the gate's limit: the row's next state and why.
fn held(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    f: &Fleet,
    (dir, log): (&Path, &Path),
    cmd: &str,
) -> (&'static str, String) {
    let heavy = crate::heavy::Heavy::at(cfg, f, None);
    let wait = heavy.wait_minutes.to_string();
    let hold = argv(&["hold", "--wait", &wait, "--", "sh", "-c", cmd]);
    let line = crate::hosts::quote(&ctx.exe, &hold);
    let sh = format!("cd \"$0\" && exec {line} >> \"$1\" 2>&1 < /dev/null");
    let limit = crate::gate_clock::backstop(&cfg.limits, heavy.wait_minutes);
    let (dir, log) = (dir.to_string_lossy(), log.to_string_lossy());
    match r.run_for("sh", &argv(&["-c", &sh, dir.as_ref(), log.as_ref()]), "", limit) {
        Ok(o) if o.code == 0 => ("success", "exit 0".into()),
        Ok(o) if o.code == 124 => ("error", format!("timed out after {} min", limit.as_secs() / 60)),
        Ok(o) if o.code == NO_SLOT => ("queued", format!("no heavy slot in {wait} min")),
        Ok(o) => ("failure", format!("exit {}", o.code)),
        Err(e) => ("error", format!("cannot start: {e:#}")),
    }
}

/// A passed `turn done` at `head` on a local fleet queues its check (once per head).
pub fn done(ctx: &Ctx, cfg: &Config, out: &mut dyn Write, (fleet, n): (&str, u64), head: Option<&str>) -> Result<()> {
    let Some(h) = head.filter(|_| cfg.fleet(fleet).is_ok_and(|f| f.forge_dir().is_some())) else {
        return Ok(());
    };
    if queue(ctx, fleet, h)? {
        writeln!(out, "queued {fleet}#{n} check {NAME} at {h:.7}")?;
    }
    Ok(())
}

/// The last `TAIL_LINES` lines of a check's log (`detailsUrl`), masked; None when it is not a local log.
pub fn tail(path: &str) -> Option<String> {
    if !path.starts_with('/') {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let lines: Vec<&str> = text.lines().collect();
    let tail = lines.get(lines.len().saturating_sub(TAIL_LINES)..).unwrap_or_default();
    Some(crate::lanes::mask(&tail.join("\n")))
}

/// `drover pr`'s lines for a local fleet's checks at `pr`'s head: state and log path (none on a GitHub fleet).
pub fn lines(ctx: &Ctx, f: &Fleet, pr: &Value) -> Vec<String> {
    let head = pr.at("headRefOid").as_str().unwrap_or_default();
    if f.forge_dir().is_none() || pr.is_null() {
        return vec![];
    }
    match get(ctx, &f.name, head).ok().flatten() {
        Some(c) => vec![format!(
            "check {} {} at {:.7} · log {}",
            c.name, c.state, c.head_sha, c.log_path
        )],
        None if !head.is_empty() => vec![format!(
            "check {NAME}: none at {head:.7} (queued after a passed turn done)"
        )],
        None => vec![],
    }
}

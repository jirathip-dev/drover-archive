pub mod s3;
pub mod snap;

use crate::config::{Backup, Config};
use crate::events::{age, emit, working, Event, Json};
use crate::runner::{argv, ok, Out, Runner};
use crate::Ctx;
use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) const LABEL: &str = "dev.drover.backup";
pub(crate) const LITESTREAM: (u32, u32, u32) = (0, 5, 19);
pub(crate) const QUIET_SECS: u64 = 600;
pub(crate) const SNAPSHOT_SECS: u64 = 26 * 3600;
const MAC: bool = cfg!(target_os = "macos");
const HOUR: u64 = 3600;
const SSEC_VAR: &str = "DROVER_BACKUP_SSE_C_KEY";
const AGE_PQ: (u32, u32, u32) = (1, 3, 0);
const INSTALL_AGE: &str = "brew install age (v1.3.0 or later: github.com/FiloSottile/age/releases)";
const INSTALL_LITESTREAM: &str =
    "brew install litestream (v0.5.19 or later: github.com/benbjohnson/litestream/releases)";

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    cmd: BackupCmd,
}

#[derive(clap::Subcommand)]
enum BackupCmd {
    #[command(
        about = "Owner or orchestrator: write the Litestream config and the `dev.drover.backup` job that runs `drover backup stream`"
    )]
    Install {
        #[arg(long, help = "Write the job without loading it")]
        no_load: bool,
    },
    #[command(
        about = "The job's command: `litestream replicate` with the R2 and SSE-C keys in its environment only, restarted with backoff"
    )]
    Stream {
        #[arg(long, hide = true)]
        runs: Option<u32>,
    },
    #[command(
        about = "Stream lag, the last snapshot's age, size and key, the last restore test and the kept snapshots"
    )]
    Status,
    #[command(about = "Owner or orchestrator: take a snapshot now (online copy, gzip, age, upload, retention)")]
    Snapshot,
    #[command(about = "Owner or orchestrator: run the restore test now (stream restore, integrity, snapshot sha256)")]
    Test,
    #[command(
        about = "Restore a copy from the stream or a snapshot to a new path; never the live state.db (docs/backup.md)"
    )]
    Restore {
        #[arg(long, value_parser = ["stream", "snapshot"])]
        from: String,
        #[arg(long, help = "The age private key file (kept off this host), for --from snapshot")]
        identity: Option<PathBuf>,
        #[arg(long, help = "A snapshot's key (default: the newest)")]
        key: Option<String>,
        #[arg(long, help = "Where the copy goes; must not exist")]
        to: PathBuf,
    },
}

/// The `[backup]` secrets, read from their 0600 files: the R2 key pair and the SSE-C key.
pub struct Keys {
    id: String,
    secret: String,
    ssec: String,
}

impl Keys {
    pub(crate) fn hide(&self) -> Vec<String> {
        vec![self.id.clone(), self.secret.clone(), self.ssec.clone()]
    }

    fn env(&self) -> String {
        let q = |v: &str| format!("'{}'", v.replace('\'', r"'\''"));
        format!(
            "export LITESTREAM_ACCESS_KEY_ID={}\nexport LITESTREAM_SECRET_ACCESS_KEY={}\nexport {SSEC_VAR}={}\n",
            q(&self.id),
            q(&self.secret),
            q(&self.ssec)
        )
    }
}

/// The R2 keys and the SSE-C key from `[backup]`'s `secret:<NAME>` files; refused unless the SSE-C key is base64 of 32 bytes.
pub fn keys(ctx: &Ctx, b: &Backup) -> Result<Keys> {
    let read = |v: &str| -> Result<String> {
        let name = v.strip_prefix("secret:").unwrap_or(v);
        let p = crate::secret::path(ctx, name);
        let why = || format!("secret {name} is not set ({}): `drover secret request`", p.display());
        crate::secret::file(&p)?.with_context(why)
    };
    let k = Keys {
        id: read(&b.access_key)?,
        secret: read(&b.secret_key)?,
        ssec: read(&b.sse_c_key)?,
    };
    if !STANDARD.decode(&k.ssec).is_ok_and(|raw| raw.len() == 32) {
        let name = b.sse_c_key.trim_start_matches("secret:");
        bail!("secret {name}: the SSE-C key is base64 of 32 random bytes (`openssl rand -base64 32`); nothing streams without it");
    }
    Ok(k)
}

/// The bucket signed with `k`.
pub fn bucket<'a>(r: &'a dyn Runner, b: &'a Backup, k: &Keys) -> s3::Bucket<'a> {
    s3::Bucket::new(r, b, (&k.id, &k.secret), k.hide())
}

/// `<config dir>/backup/litestream.yml`, the replica's config; it names the SSE-C key's variable, never a key.
pub fn yml_path(ctx: &Ctx) -> PathBuf {
    ctx.config.with_file_name("backup").join("litestream.yml")
}

/// The Litestream config for `[backup]`: state.db to `<bucket>/stream/` every `sync_interval`, SSE-C always on, the WAL truncated past `wal_max_mb`.
pub fn yml(ctx: &Ctx, b: &Backup) -> String {
    let q = |s: &str| serde_json::to_string(s).unwrap_or_default();
    let db = crate::db::file(&ctx.state).to_string_lossy().into_owned();
    let frames = crate::db::tuned(&ctx.state).wal_bytes() / 4120;
    format!(
        "# drover backup install writes this; drover backup stream sets the keys in litestream's environment.\n\
         dbs:\n  - path: {}\n    truncate-page-n: {frames}\n    replica:\n      type: s3\n      bucket: {}\n      path: stream\n      \
         endpoint: {}\n      region: auto\n      force-path-style: true\n      sync-interval: {}\n      \
         sse-customer-algorithm: AES256\n      sse-customer-key: ${{{SSEC_VAR}}}\n",
        q(&db),
        q(&b.bucket),
        q(&b.endpoint),
        b.sync_interval
    )
}

fn write_yml(ctx: &Ctx, b: &Backup) -> Result<bool> {
    let (p, text) = (yml_path(ctx), yml(ctx, b));
    if std::fs::read_to_string(&p).is_ok_and(|t| t == text) {
        return Ok(false);
    }
    std::fs::create_dir_all(p.parent().unwrap_or(&p))?;
    std::fs::write(&p, text)?;
    Ok(true)
}

/// `litestream <args>` with the keys in its environment only (on stdin to the shell that execs it); with `held`, output to its log and litestream's pid to its pid file; scrubbed of the keys.
pub fn litestream(
    r: &dyn Runner,
    k: &Keys,
    args: &[&str],
    held: Option<(&Path, &Path)>,
    limit: Duration,
) -> Result<Out> {
    let start = "eval \"$(cat)\" || exit 1\nunset AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_SESSION_TOKEN\n";
    let run = if held.is_some() {
        "log=\"$1\"; pid=\"$2\"; shift 2; echo $$ > \"$pid\"; exec litestream \"$@\" >> \"$log\" 2>&1 < /dev/null"
    } else {
        "exec litestream \"$@\""
    };
    let mut a = argv(&["-c", &format!("{start}{run}"), "sh"]);
    if let Some((log, pid)) = held {
        a.extend([log, pid].map(|p| p.to_string_lossy().into_owned()));
    }
    a.extend(argv(args));
    let o = r.run_for("sh", &a, &k.env(), limit)?;
    let hide = k.hide();
    Ok(Out {
        stdout: s3::scrub(&o.stdout, &hide),
        stderr: s3::scrub(&o.stderr, &hide),
        ..o
    })
}

fn job_files(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> Vec<(PathBuf, String)> {
    let exe = std::fs::canonicalize(&ctx.exe).map_or(ctx.exe.clone(), |p| p.to_string_lossy().into());
    let mut path = crate::timer::job_path(ctx, cfg, r);
    let found = ok(r, "which", &["litestream"]).ok();
    let dir = found
        .as_deref()
        .and_then(|p| Some(Path::new(p.trim()).parent()?.to_string_lossy().into_owned()));
    if let Some(d) = dir.filter(|d| !d.is_empty() && !path.split(':').any(|p| p == d)) {
        path = format!("{d}:{path}");
    }
    let files = crate::timer::files(ctx, LABEL, &[&exe, "backup", "stream"], &path, 0, MAC);
    let (serve, mine) = (ctx.state.with_file_name("serve.log"), log(ctx));
    let (serve, mine) = (serve.to_string_lossy(), mine.to_string_lossy());
    files.into_iter().map(|(p, t)| (p, t.replace(&*serve, &mine))).collect()
}

/// `<state dir>/backup.log`: the stream job's and litestream's output.
pub fn log(ctx: &Ctx) -> PathBuf {
    ctx.state.with_file_name("backup.log")
}

/// `<state dir>/backup.pid`: the pid of the `litestream replicate` the stream job started last.
pub fn pid_path(ctx: &Ctx) -> PathBuf {
    ctx.state.with_file_name("backup.pid")
}

fn stop_held(r: &dyn Runner, pid_file: &Path, yml: &str) {
    let held = std::fs::read_to_string(pid_file).ok();
    if let Some(pid) = held.as_deref().map(str::trim).filter(|p| p.parse::<u32>().is_ok()) {
        let mine = format!("litestream replicate -config {yml}");
        if ok(r, "ps", &["-p", pid, "-o", "command="]).is_ok_and(|c| c.contains(&mine)) {
            r.run("kill", &argv(&[pid])).ok();
        }
    }
    std::fs::remove_file(pid_file).ok();
}

fn install(ctx: &Ctx, cfg: &Config, b: &Backup, r: &dyn Runner, out: &mut dyn Write, load: bool) -> Result<i32> {
    let (mut lines, mut written, mut reloaded) = (vec![], vec![], vec![]);
    let yml = yml_path(ctx).display().to_string();
    match write_yml(ctx, b) {
        Ok(true) => {
            lines.push(format!("✓ wrote {yml}"));
            written.push(yml);
        }
        Ok(false) => lines.push(format!("= already {yml}")),
        Err(e) => lines.push(format!("✗ {yml}: {e:#} → check {yml}")),
    }
    let files = job_files(ctx, cfg, r);
    let same = files
        .iter()
        .all(|(p, t)| std::fs::read_to_string(p).is_ok_and(|x| x == *t));
    let loaded = crate::timer::job_pid(ctx, r, LABEL).is_ok();
    if same && (loaded || !load) && written.is_empty() {
        lines.push(format!("= already {LABEL}"));
    } else {
        for (p, t) in &files {
            if let Err(e) = std::fs::create_dir_all(p.parent().unwrap_or(p)).and_then(|()| std::fs::write(p, t)) {
                lines.push(format!("✗ {LABEL}: {e} → check {}", p.display()));
            }
        }
        if !same {
            written.push(LABEL.to_string());
        }
        if load {
            if !MAC {
                r.run("systemctl", &argv(&["--user", "daemon-reload"])).ok();
            }
            match crate::timer::rebootstrap(ctx, r, LABEL, false) {
                Ok(_) => {
                    lines.push(format!("✓ loaded {LABEL}"));
                    reloaded.push(LABEL);
                }
                Err(e) => lines.push(format!("✗ {LABEL}: {e:#} → drover backup install")),
            }
        } else {
            lines.push(format!("✓ wrote {LABEL}; load it: drover backup install"));
        }
    }
    let by = crate::config::env("DROVER_LANE").filter(|l| !l.is_empty());
    let mut d = json!({"by": by.as_deref().unwrap_or("owner"), "written": written, "reloaded": reloaded});
    if let Some(t) = crate::config::env("DROVER_THREAD").filter(|t| !t.is_empty()) {
        d.put("thread", t.into());
    }
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, "drover", None, "backup-install", d),
    )?;
    writeln!(out, "{}", lines.join("\n"))?;
    Ok(i32::from(lines.iter().any(|l| l.starts_with('✗'))))
}

fn stream(ctx: &Ctx, b: &Backup, r: &dyn Runner, out: &mut dyn Write, runs: Option<u32>) -> Result<i32> {
    let (yml, db) = (yml_path(ctx), crate::db::file(&ctx.state));
    let (yml_s, db_s, log, pid) = (yml.to_string_lossy(), db.to_string_lossy(), log(ctx), pid_path(ctx));
    std::fs::create_dir_all(log.parent().unwrap_or(&log))?;
    let (mut wait, mut n) = (5, 0);
    while runs.is_none_or(|m| n < m) {
        n += 1;
        let t0 = crate::clock::instant();
        let ran = keys(ctx, b).and_then(|k| {
            write_yml(ctx, b)?;
            stop_held(r, &pid, &yml_s);
            let args = ["replicate", "-config", &yml_s];
            litestream(r, &k, &args, Some((&log, &pid)), Duration::from_hours(720))
        });
        let line = match ran {
            Ok(o) => format!("litestream exited {}", o.code),
            Err(e) => format!("{e:#}"),
        };
        if t0.elapsed() > Duration::from_secs(QUIET_SECS) {
            wait = 5;
        }
        writeln!(out, "backup stream ({db_s}): {line}; again in {wait} s")?;
        r.sleep(wait);
        wait = (wait * 2).min(300);
    }
    Ok(0)
}

fn last<'e>(events: &'e [Event], kinds: &[&str]) -> Option<&'e Event> {
    events.iter().rev().find(|e| kinds.contains(&e.kind.as_str()))
}

fn ago(now: u64, t: Option<u64>) -> String {
    t.map_or("never".into(), |t| format!("{} ago", age(now.saturating_sub(t))))
}

fn wrote(ctx: &Ctx) -> Option<u64> {
    let db = crate::db::file(&ctx.state);
    let wal = PathBuf::from(format!("{}-wal", db.display()));
    let at = |p: &Path| {
        let m = std::fs::metadata(p).ok()?.modified().ok()?;
        Some(m.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs())
    };
    at(&db).max(at(&wal))
}

fn uploaded(r: &dyn Runner, b: &Backup, k: &Keys) -> Result<Option<u64>> {
    Ok(bucket(r, b, k).list("stream/")?.iter().map(|o| o.at).max())
}

/// The backup's health: what is stale (empty when nothing), and why the stream is unknown when R2 did not answer.
pub struct Health {
    pub stale: Vec<String>,
    pub unknown: Option<String>,
    /// The stream's last upload, when listed.
    pub upload: Option<u64>,
}

/// Stale: not installed, a key missing, the stream quiet 10 min, no snapshot in 26 h. A failed listing is unknown, never stale.
pub fn health(ctx: &Ctx, b: &Backup, r: &dyn Runner, events: &[Event]) -> Health {
    let Some(inst) = last(events, &["backup-install"]) else {
        return Health {
            stale: vec!["never installed → drover backup install".into()],
            unknown: None,
            upload: None,
        };
    };
    let (mut why, mut unknown, mut upload) = (vec![], None, None);
    match keys(ctx, b).map(|k| uploaded(r, b, &k)) {
        Err(e) => why.push(format!("stream unchecked: {e:#}")),
        Ok(Err(e)) => unknown = Some(format!("R2 unreachable: {e:#}")),
        Ok(Ok(up)) => {
            upload = up;
            let since = up.unwrap_or(inst.ts);
            if ctx.now > since + QUIET_SECS && wrote(ctx).is_none_or(|w| w > since) {
                why.push(format!("stream quiet: last upload {}", ago(ctx.now, up)));
            }
        }
    }
    let snap = last(events, &["backup-snapshot"]);
    if ctx.now > snap.map_or(inst.ts, |e| e.ts) + SNAPSHOT_SECS {
        why.push(format!(
            "no snapshot in 26 h: last {}",
            ago(ctx.now, snap.map(|e| e.ts))
        ));
    }
    Health {
        stale: why,
        unknown,
        upload,
    }
}

/// `drover check`'s step: `backup-stale` (pushed) once when the backup goes stale, `backup-fresh` once when it recovers; R2 unreachable changes neither.
pub fn watch(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) -> Result<()> {
    let Some(b) = &cfg.backup else { return Ok(()) };
    let events = working(&ctx.state)?;
    let h = health(ctx, b, r, &events);
    if h.stale.is_empty() && h.unknown.is_some() {
        return Ok(());
    }
    let why = h.stale;
    let was = last(&events, &["backup-stale", "backup-fresh"]);
    if why.is_empty() != was.is_none_or(|e| e.kind == "backup-fresh") {
        let (kind, reason) = if why.is_empty() {
            ("backup-fresh", "backup fresh again".to_string())
        } else {
            ("backup-stale", why.join("; "))
        };
        let d = json!({"key": was.map_or(0, |e| e.ts), "reason": reason});
        let ev = Event::new(ctx.now, "drover", None, kind, d);
        writeln!(out, "{}", crate::events::plain(&ev))?;
        emit(&ctx.state, cfg, if why.is_empty() { ev } else { ev.push() })?;
    }
    Ok(())
}

/// The housekeeping chore: a snapshot when the last is 23 h old (tried at most hourly), the restore test weekly.
pub fn chore(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) -> Result<()> {
    let Some(b) = &cfg.backup else { return Ok(()) };
    let events = working(&ctx.state)?;
    let snapped = last(&events, &["backup-snapshot"]).map(|e| e.ts);
    if snapped.is_none_or(|t| ctx.now >= t + 23 * HOUR) && crate::timer::due(ctx, "backup-snapshot", HOUR)? {
        snapshot(ctx, cfg, b, r, out)?;
    }
    let first = events.iter().find(|e| e.kind == "backup-snapshot").map(|e| e.ts);
    let tested = last(&events, &["backup-restore-ok", "backup-restore-failed"]).map(|e| e.ts);
    if tested.or(first).is_some_and(|t| ctx.now >= t + 7 * 24 * HOUR)
        && crate::timer::due(ctx, "backup-test", 6 * HOUR)?
    {
        test(ctx, cfg, b, r, out)?;
    }
    Ok(())
}

fn failing(events: &[Event], kinds: &[&str], failed: &str) -> bool {
    last(events, kinds).is_some_and(|e| e.kind == failed)
}

fn snapshot(ctx: &Ctx, cfg: &Config, b: &Backup, r: &dyn Runner, out: &mut dyn Write) -> Result<i32> {
    let was = failing(
        &working(&ctx.state)?,
        &["backup-snapshot", "backup-snapshot-failed"],
        "backup-snapshot-failed",
    );
    let k = keys(ctx, b);
    let took = k
        .as_ref()
        .map_err(|e| anyhow::anyhow!("{e:#}"))
        .and_then(|k| snap::snapshot(ctx, cfg, b, r, k));
    match took {
        Ok(line) => {
            writeln!(out, "{line}")?;
            if was {
                let d = json!({"reason": "backup snapshot ok again"});
                let ev = Event::new(ctx.now, "drover", None, "backup-snapshot-ok", d);
                emit(&ctx.state, cfg, ev.push())?;
            }
            Ok(0)
        }
        Err(e) => {
            let why = k.map_or(format!("{e:#}"), |k| s3::scrub(&format!("{e:#}"), &k.hide()));
            writeln!(out, "backup snapshot failed: {why}")?;
            let d = json!({"reason": why});
            let ev = Event::new(ctx.now, "drover", None, "backup-snapshot-failed", d);
            emit(&ctx.state, cfg, if was { ev } else { ev.push() })?;
            Ok(1)
        }
    }
}

fn test(ctx: &Ctx, cfg: &Config, b: &Backup, r: &dyn Runner, out: &mut dyn Write) -> Result<i32> {
    let events = working(&ctx.state)?;
    let was = failing(
        &events,
        &["backup-restore-ok", "backup-restore-failed"],
        "backup-restore-failed",
    );
    let k = keys(ctx, b);
    let k2 = k.as_ref().map_err(|e| anyhow::anyhow!("{e:#}"));
    match k2.and_then(|k| snap::test(ctx, b, r, k, &events)) {
        Ok(d) => {
            writeln!(out, "backup restore test ok: {d}")?;
            let ev = Event::new(ctx.now, "drover", None, "backup-restore-ok", d);
            emit(&ctx.state, cfg, if was { ev.push() } else { ev })?;
            Ok(0)
        }
        Err(e) => {
            let why = k.map_or(format!("{e:#}"), |k| s3::scrub(&format!("{e:#}"), &k.hide()));
            writeln!(out, "backup restore test failed: {why}")?;
            let d = json!({"reason": why});
            let ev = Event::new(ctx.now, "drover", None, "backup-restore-failed", d);
            emit(&ctx.state, cfg, if was { ev } else { ev.push() })?;
            Ok(1)
        }
    }
}

fn version(text: &str) -> Option<(u32, u32, u32)> {
    let w = text.split_whitespace().map(|w| w.trim_start_matches('v'));
    let w = w.into_iter().find(|w| w.starts_with(|c: char| c.is_ascii_digit()))?;
    let mut p = w.split(['.', '-', '+']).map(|x| x.parse::<u32>().ok());
    Some((p.next()??, p.next()??, p.next()??))
}

/// Doctor's backup rows: off without `[backup]`; else Litestream (v0.5.19 or later), age, and stale as an ✗.
pub fn doctor(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> Vec<String> {
    let Some(b) = &cfg.backup else {
        return vec!["✓ backup — off: no [backup] in fleet.toml".into()];
    };
    let (want, mut rows) = (LITESTREAM, vec![]);
    let want_s = format!("v{}.{}.{}", want.0, want.1, want.2);
    rows.push(match ok(r, "litestream", &["version"]).ok().map(|o| (version(&o), o)) {
        None => format!("✗ litestream — missing → {INSTALL_LITESTREAM}"),
        Some((Some(v), _)) if v >= want => format!("✓ litestream — v{}.{}.{}", v.0, v.1, v.2),
        Some((_, o)) => format!(
            "✗ litestream — {} is older than {want_s} → {INSTALL_LITESTREAM}",
            o.trim()
        ),
    });
    let pq = b.age_recipient.starts_with("age1pq1");
    let want = if pq { AGE_PQ } else { (0, 0, 0) };
    rows.push(match ok(r, "age", &["--version"]).ok().map(|o| (version(&o), o)) {
        None => format!("✗ age — missing → {INSTALL_AGE}"),
        Some((Some(v), _)) if v >= want => format!("✓ age — v{}.{}.{}", v.0, v.1, v.2),
        Some((_, o)) => format!(
            "✗ age — {} is older than v{}.{}.{}, which the post-quantum age_recipient needs → {INSTALL_AGE}",
            o.trim(),
            AGE_PQ.0,
            AGE_PQ.1,
            AGE_PQ.2
        ),
    });
    let events = working(&ctx.state).unwrap_or_default();
    let h = health(ctx, b, r, &events);
    let snap = last(&events, &["backup-snapshot"]).map(|e| e.ts);
    rows.push(match (h.stale.is_empty(), h.unknown) {
        (true, None) => format!("✓ backup — stream fresh · last snapshot {}", ago(ctx.now, snap)),
        (true, Some(u)) => format!("✗ backup — stream unknown, {u} → drover backup status"),
        (false, _) => format!("✗ backup — {} → drover backup status", h.stale.join("; ")),
    });
    if let Some(e) = last(&events, &["backup-restore-ok", "backup-restore-failed"]) {
        rows.push(if e.kind == "backup-restore-ok" {
            format!("✓ backup restore test — ok {}", ago(ctx.now, Some(e.ts)))
        } else {
            let why = e.str("reason").unwrap_or("?");
            format!(
                "✗ backup restore test — failed {}: {why} → drover backup test",
                ago(ctx.now, Some(e.ts))
            )
        });
    }
    rows
}

fn mb(bytes: u64) -> String {
    format!("{}.{} MB", bytes / 1_000_000, bytes % 1_000_000 / 100_000)
}

fn snapshot_line(now: u64, events: &[Event]) -> String {
    match last(events, &["backup-snapshot"]) {
        Some(e) => format!(
            "last {} · {} · {} · sha256 {}",
            ago(now, Some(e.ts)),
            mb(e.val("size").as_u64().unwrap_or(0)),
            e.str("key").unwrap_or("?"),
            e.str("sha256").unwrap_or("?")
        ),
        None => "never".into(),
    }
}

fn test_line(now: u64, events: &[Event]) -> String {
    match last(events, &["backup-restore-ok", "backup-restore-failed"]) {
        Some(e) if e.kind == "backup-restore-ok" => format!("ok {}", ago(now, Some(e.ts))),
        Some(e) => format!("failed {}: {}", ago(now, Some(e.ts)), e.str("reason").unwrap_or("?")),
        None => "never".into(),
    }
}

fn status(ctx: &Ctx, b: &Backup, r: &dyn Runner, out: &mut dyn Write) -> Result<i32> {
    let events = working(&ctx.state)?;
    writeln!(out, "backup: bucket {} · {}", b.bucket, b.endpoint)?;
    let job = match crate::timer::job_pid(ctx, r, LABEL) {
        Ok(Some(pid)) => format!("job {LABEL} running (pid {pid})"),
        Ok(None) => format!("job {LABEL} loaded, not running"),
        Err(_) => format!("job {LABEL} not loaded"),
    };
    let k = keys(ctx, b);
    let listed = |p: &str| {
        k.as_ref()
            .map_err(|e| anyhow::anyhow!("{e:#}"))
            .and_then(|k| bucket(r, b, k).list(p))
    };
    let h = health(ctx, b, r, &events);
    let up = match (&k, &h.unknown) {
        (_, Some(u)) => u.clone(),
        (Ok(_), None) => format!("last upload {}", ago(ctx.now, h.upload)),
        (Err(e), None) => format!("not listed: {e:#}"),
    };
    writeln!(out, "stream: {job} · {up} · every {}", b.sync_interval)?;
    writeln!(out, "snapshot: {}", snapshot_line(ctx.now, &events))?;
    writeln!(out, "restore test: {}", test_line(ctx.now, &events))?;
    for (name, prefix, keep) in [
        ("daily", snap::DAILY, b.keep_daily),
        ("weekly", snap::WEEKLY, b.keep_weekly),
    ] {
        if h.unknown.is_some() {
            writeln!(out, "{name}: not listed: R2 unreachable")?;
            continue;
        }
        match listed(prefix) {
            Ok(mut o) => {
                o.sort_by(|a, b| b.key.cmp(&a.key));
                writeln!(out, "{name} ({} of {keep}):", o.len())?;
                for o in o {
                    writeln!(out, "  {} · {} · {}", o.key, mb(o.size), ago(ctx.now, Some(o.at)))?;
                }
            }
            Err(e) if k.is_ok() => writeln!(out, "{name}: R2 unreachable: {e:#}")?,
            Err(e) => writeln!(out, "{name}: not listed: {e:#}")?,
        }
    }
    if !h.stale.is_empty() {
        writeln!(out, "stale: {}", h.stale.join("; "))?;
    }
    Ok(i32::from(!h.stale.is_empty() || h.unknown.is_some()))
}

/// `drover backup install|stream|status|snapshot|test|restore`.
pub fn cli(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: Args) -> Result<i32> {
    let Some(b) = &cfg.backup else {
        writeln!(out, "backup is off: no [backup] in fleet.toml (docs/backup.md)")?;
        return Ok(i32::from(!matches!(
            a.cmd,
            BackupCmd::Status | BackupCmd::Stream { .. }
        )));
    };
    match a.cmd {
        BackupCmd::Install { no_load } => install(ctx, cfg, b, r, out, !no_load),
        BackupCmd::Stream { runs } => stream(ctx, b, r, out, runs),
        BackupCmd::Status => status(ctx, b, r, out),
        BackupCmd::Snapshot => snapshot(ctx, cfg, b, r, out),
        BackupCmd::Test => test(ctx, cfg, b, r, out),
        BackupCmd::Restore {
            from,
            identity,
            key,
            to,
        } => {
            let id = identity.as_deref();
            snap::restore(ctx, b, r, out, (&from, id, key.as_deref(), &to))
        }
    }
}

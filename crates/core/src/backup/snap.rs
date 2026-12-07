use super::{bucket, s3, Keys};
use crate::config::{Backup, Config};
use crate::events::{emit, Event};
use crate::runner::{argv, Runner};
use crate::Ctx;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) const DAILY: &str = "snapshots/daily/";
pub(crate) const WEEKLY: &str = "snapshots/weekly/";

struct Gone(Vec<PathBuf>);

impl Drop for Gone {
    fn drop(&mut self) {
        for p in &self.0 {
            std::fs::remove_file(p).ok();
        }
    }
}

pub(crate) fn tmp_dir(ctx: &Ctx) -> Result<PathBuf> {
    let d = ctx.state.with_file_name("backup-tmp");
    std::fs::create_dir_all(&d)?;
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700))?;
    Ok(d)
}

/// Epoch seconds `now` as `YYYYMMDD-HHMMSS` (UTC), a snapshot's name part.
pub fn stamp(now: u64) -> String {
    let (day, s) = (now / 86_400, now % 86_400);
    let ymd = crate::lesson::ymd(day).replace('-', "");
    format!("{ymd}-{:02}{:02}{:02}", s / 3600, s % 3600 / 60, s % 60)
}

fn week(t: u64) -> u64 {
    (t / 86_400 + 3) / 7
}

fn weekly_due(events: &[Event], now: u64) -> bool {
    let weekly = |e: &&Event| e.kind == "backup-snapshot" && e.str("weekly").is_some();
    events.iter().rev().find(weekly).is_none_or(|e| week(e.ts) != week(now))
}

fn private(p: &Path) -> Result<()> {
    Ok(std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600))?)
}

fn vacuum(live: &Path, to: &Path, busy: Duration) -> Result<()> {
    use rusqlite::OpenFlags;
    let c = rusqlite::Connection::open_with_flags(live, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("opening {}", live.display()))?;
    c.busy_timeout(busy)?;
    c.execute("VACUUM INTO ?1", [to.to_string_lossy()])
        .context("VACUUM INTO")?;
    private(to)
}

fn gzip(from: &Path, to: &Path) -> Result<()> {
    let mut z = flate2::write::GzEncoder::new(std::fs::File::create(to)?, flate2::Compression::default());
    private(to)?;
    std::io::copy(&mut std::fs::File::open(from)?, &mut z)?;
    z.finish()?.sync_all()?;
    Ok(())
}

fn gunzip(from: &Path, to: &Path) -> Result<()> {
    let mut z = flate2::read::GzDecoder::new(std::fs::File::open(from)?);
    let mut f = std::fs::File::create_new(to).with_context(|| format!("creating {}", to.display()))?;
    private(to)?;
    std::io::copy(&mut z, &mut f).context("gunzip")?;
    Ok(f.sync_all()?)
}

pub(crate) fn sha_file(p: &Path) -> Result<(String, u64)> {
    use sha2::Digest;
    use std::io::Read;
    let (mut h, mut f, mut buf, mut n) = (sha2::Sha256::new(), std::fs::File::open(p)?, vec![0u8; 1 << 16], 0u64);
    loop {
        let k = f.read(&mut buf)?;
        if k == 0 {
            break;
        }
        h.update(buf.get(..k).unwrap_or_default());
        n += u64::try_from(k)?;
    }
    Ok((h.finalize().iter().map(|b| format!("{b:02x}")).collect(), n))
}

/// Opens copy `p` read-only: `PRAGMA integrity_check` must say ok; its events row count.
pub fn integrity(p: &Path) -> Result<u64> {
    use rusqlite::OpenFlags;
    let c = rusqlite::Connection::open_with_flags(p, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("opening {}", p.display()))?;
    let said: String = c.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    if said != "ok" {
        bail!("{}: integrity_check: {said}", p.display());
    }
    rows(&c)
}

fn rows(c: &rusqlite::Connection) -> Result<u64> {
    let n: i64 = c.query_row("SELECT count(*) FROM events", [], |r| r.get(0))?;
    Ok(u64::try_from(n).unwrap_or(0))
}

fn age(r: &dyn Runner, args: &[&str]) -> Result<()> {
    let o = r.run_for(
        "age",
        &argv(args),
        "",
        Duration::from_secs(r.limits().backup_age_minutes * 60),
    )?;
    if o.code != 0 {
        bail!("age: exit {}: {}", o.code, o.stderr.trim());
    }
    Ok(())
}

fn prune(bk: &s3::Bucket, prefix: &str, keep: usize) -> Result<Vec<String>> {
    let mine = |o: &s3::Object| o.key.strip_prefix(prefix).is_some_and(|n| n.starts_with("state-"));
    let mut keys: Vec<String> = bk.list(prefix)?.into_iter().filter(mine).map(|o| o.key).collect();
    keys.sort_by(|a, b| b.cmp(a));
    let old = keys.split_off(keep.min(keys.len()));
    old.iter().try_for_each(|k| bk.delete(k))?;
    Ok(old)
}

/// The nightly snapshot: `VACUUM INTO` a 0600 temp file, gzip, `age -r <recipient>`, upload to `snapshots/daily/` (the week's first, Monday to Sunday UTC, to `snapshots/weekly/` too unless `keep_weekly = 0`), keep the newest `keep_daily` and `keep_weekly`; logs `backup-snapshot`.
pub fn snapshot(ctx: &Ctx, cfg: &Config, b: &Backup, r: &dyn Runner, k: &Keys) -> Result<String> {
    let dir = tmp_dir(ctx)?;
    let name = format!("state-{}.db", stamp(ctx.now));
    let (db, gz) = (dir.join(&name), dir.join(format!("{name}.gz")));
    let enc = dir.join(format!("{name}.gz.age"));
    let gone = Gone(vec![db.clone(), gz.clone(), enc.clone()]);
    for p in &gone.0 {
        std::fs::remove_file(p).ok();
    }
    vacuum(
        &crate::db::file(&ctx.state),
        &db,
        Duration::from_secs(r.limits().backup_vacuum_secs),
    )?;
    gzip(&db, &gz)?;
    std::fs::remove_file(&db)?;
    let (gz_s, enc_s) = (gz.to_string_lossy(), enc.to_string_lossy());
    age(r, &["-r", &b.age_recipient, "-o", &enc_s, &gz_s])?;
    std::fs::remove_file(&gz)?;
    let (sha, size) = sha_file(&enc).context("the encrypted snapshot")?;
    let bk = bucket(r, b, k);
    let key = format!("{DAILY}{name}.gz.age");
    bk.put(&key, &enc, &sha)?;
    let due = b.keep_weekly > 0 && weekly_due(&crate::events::working(&ctx.state)?, ctx.now);
    let weekly = due.then(|| format!("{WEEKLY}{name}.gz.age"));
    if let Some(w) = &weekly {
        bk.put(w, &enc, &sha)?;
    }
    let mut deleted = prune(&bk, DAILY, b.keep_daily)?;
    deleted.extend(prune(&bk, WEEKLY, b.keep_weekly)?);
    let d = json!({"key": key, "weekly": weekly, "size": size, "sha256": sha, "deleted": deleted});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, "drover", None, "backup-snapshot", d),
    )?;
    Ok(format!(
        "backup snapshot: {key} · {size} bytes · sha256 {sha} · deleted {}",
        deleted.len()
    ))
}

fn logged<'e>(events: &'e [Event], key: &str) -> Option<&'e str> {
    let has = |e: &&Event| e.kind == "backup-snapshot" && (e.str("key") == Some(key) || e.str("weekly") == Some(key));
    events.iter().rev().find(has).and_then(|e| e.str("sha256"))
}

fn newest(bk: &s3::Bucket, prefixes: &[&str]) -> Result<Option<String>> {
    let mut all = vec![];
    for p in prefixes {
        all.extend(
            bk.list(p)?
                .into_iter()
                .map(|o| o.key)
                .filter(|k| Path::new(k).extension().is_some_and(|x| x == "age")),
        );
    }
    let name = |k: &String| k.rsplit('/').next().unwrap_or_default().to_string();
    Ok(all.into_iter().max_by_key(name))
}

fn fetched(bk: &s3::Bucket, events: &[Event], key: &str, got: &Path) -> Result<(String, u64)> {
    let Some(want) = logged(events, key) else {
        bail!("{key}: no backup-snapshot event logs its sha256");
    };
    bk.get(key, got)?;
    let (sha, size) = sha_file(got)?;
    if sha != want {
        bail!("{key}: sha256 {sha}, logged {want}");
    }
    Ok((sha, size))
}

/// The weekly restore test: `litestream restore` to a temp file, `PRAGMA integrity_check`, its events count near the live one; the newest daily and weekly snapshots downloaded and their sha256 the logged ones.
pub fn test(ctx: &Ctx, b: &Backup, r: &dyn Runner, k: &Keys, events: &[Event]) -> Result<Value> {
    let dir = tmp_dir(ctx)?;
    let (db, got) = (
        dir.join(format!("restore-test-{}.db", ctx.now)),
        dir.join(format!("restore-test-{}.age", ctx.now)),
    );
    let wal = PathBuf::from(format!("{}-wal", db.display()));
    let shm = PathBuf::from(format!("{}-shm", db.display()));
    let gone = Gone(vec![db.clone(), got.clone(), wal, shm]);
    for p in &gone.0 {
        std::fs::remove_file(p).ok();
    }
    let live = crate::db::file(&ctx.state);
    super::write_yml(ctx, b)?;
    let (yml, db_s, live_s) = (super::yml_path(ctx), db.to_string_lossy(), live.to_string_lossy());
    let yml = yml.to_string_lossy();
    let o = super::litestream(
        r,
        k,
        &["restore", "-config", &yml, "-o", &db_s, &live_s],
        None,
        Duration::from_secs(r.limits().backup_restore_minutes * 60),
    )?;
    if o.code != 0 {
        bail!("litestream restore: exit {}: {}", o.code, o.stderr.trim());
    }
    let restored = integrity(&db).context("the stream's copy")?;
    let c = rusqlite::Connection::open_with_flags(&live, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let now = rows(&c)?;
    if restored.abs_diff(now) > (now / 100).max(100) {
        bail!("the stream's copy has {restored} events, the live state.db {now}");
    }
    let bk = bucket(r, b, k);
    let Some(key) = newest(&bk, &[DAILY])? else {
        bail!("no snapshot under {DAILY}");
    };
    let (sha, size) = fetched(&bk, events, &key, &got)?;
    let weekly = if b.keep_weekly == 0 {
        json!("none: keep_weekly = 0")
    } else {
        let Some(w) = newest(&bk, &[WEEKLY])? else {
            bail!("no snapshot under {WEEKLY}");
        };
        fetched(&bk, events, &w, &got)?;
        json!(w)
    };
    Ok(
        json!({"stream_rows": restored, "live_rows": now, "snapshot": key, "size": size, "sha256": sha, "weekly": weekly}),
    )
}

fn same(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| {
        p.canonicalize()
            .ok()
            .or_else(|| Some(p.parent()?.canonicalize().ok()?.join(p.file_name()?)))
    };
    let (x, y) = (canon(a), canon(b));
    (x.is_some() && x == y) || a == b
}

/// `drover backup restore --from stream|snapshot [--identity <age key>] [--key <key>] --to <path>`: a copy at a new path, integrity checked; refused for the live state.db.
pub fn restore(
    ctx: &Ctx,
    b: &Backup,
    r: &dyn Runner,
    out: &mut dyn Write,
    (from, identity, key, to): (&str, Option<&Path>, Option<&str>, &Path),
) -> Result<i32> {
    let live = crate::db::file(&ctx.state);
    let side = |s: &str| PathBuf::from(format!("{}{s}", live.display()));
    if [live.clone(), side("-wal"), side("-shm")].iter().any(|l| same(to, l)) {
        return crate::gate::refused(
            "RESTORE_LIVE",
            format!("{} is the live state.db: restore to another path, then swap it in with the service stopped (docs/backup.md)", to.display()),
        );
    }
    if to.exists() {
        return crate::gate::refused("BAD_VALUE", format!("{} exists: restore to a new path", to.display()));
    }
    let k = super::keys(ctx, b)?;
    let to_s = to.to_string_lossy();
    if from == "stream" {
        super::write_yml(ctx, b)?;
        let (yml, live_s) = (super::yml_path(ctx), live.to_string_lossy());
        let yml = yml.to_string_lossy();
        let o = super::litestream(
            r,
            &k,
            &["restore", "-config", &yml, "-o", &to_s, &live_s],
            None,
            Duration::from_secs(r.limits().backup_restore_minutes * 60),
        )?;
        if o.code != 0 {
            bail!("litestream restore: exit {}: {}", o.code, o.stderr.trim());
        }
    } else {
        let Some(id) = identity else {
            return crate::gate::refused(
                "BAD_VALUE",
                "--from snapshot needs --identity <age key file> (kept off this host)",
            );
        };
        let bk = bucket(r, b, &k);
        let key = match key {
            Some(k) => k.to_string(),
            None => newest(&bk, &[DAILY, WEEKLY])?.context("no snapshot in the bucket")?,
        };
        let dir = tmp_dir(ctx)?;
        let (enc, gz) = (
            dir.join(format!("restore-{}.age", ctx.now)),
            dir.join(format!("restore-{}.gz", ctx.now)),
        );
        let _gone = Gone(vec![enc.clone(), gz.clone()]);
        bk.get(&key, &enc)?;
        let (sha, _) = sha_file(&enc)?;
        let events = crate::events::working(&ctx.state).unwrap_or_default();
        match logged(&events, &key) {
            Some(w) if w != sha => bail!("{key}: sha256 {sha}, logged {w}: not restoring it"),
            Some(_) => writeln!(out, "{key}: sha256 {sha} matches the logged one")?,
            None => writeln!(out, "{key}: sha256 {sha} (no logged sha256 here to compare)")?,
        }
        let (enc_s, gz_s, id_s) = (enc.to_string_lossy(), gz.to_string_lossy(), id.to_string_lossy());
        age(r, &["-d", "-i", &id_s, "-o", &gz_s, &enc_s])?;
        gunzip(&gz, to)?;
    }
    let n = integrity(to)?;
    writeln!(out, "restored {from} to {to_s}: integrity ok, {n} events")?;
    Ok(0)
}

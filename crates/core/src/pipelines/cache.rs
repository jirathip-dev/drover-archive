use crate::check::{du, gb, mtime};
use crate::config::Config;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use std::io::Write;
use std::path::{Path, PathBuf};

const SLOT: &str = "slot-";
const DAY: u64 = 86_400;

struct Key {
    idle: bool,
    old: bool,
    used: u64,
    path: PathBuf,
}

fn dirs(p: &Path) -> impl Iterator<Item = PathBuf> {
    let ls = std::fs::read_dir(p).into_iter().flatten().flatten();
    ls.map(|e| e.path())
        .filter(|p| p.is_dir() && !p.is_symlink() && p.extension().is_none_or(|e| e != "lock"))
}

fn lock(key: &Path) -> PathBuf {
    let mut s = key.as_os_str().to_owned();
    s.push(".lock");
    PathBuf::from(s)
}

fn keys(root: &Path, idle_since: u64) -> Vec<Key> {
    let mut out = vec![];
    for fleet in dirs(root) {
        let mut group: Vec<Key> = dirs(&fleet)
            .map(|path| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let old = !name.starts_with(SLOT);
                let used = mtime(&path);
                Key {
                    idle: used < idle_since,
                    old,
                    used,
                    path,
                }
            })
            .collect();
        let newest = (group.iter().filter(|k| !k.old).max_by_key(|k| k.used)).map(|k| k.path.clone());
        group.retain(|k| k.idle || k.old || Some(&k.path) != newest.as_ref());
        out.extend(group);
    }
    out.sort_by_key(|k| (!k.old, !k.idle, k.used));
    out
}

fn held(r: &dyn Runner, l: &Path) -> bool {
    l.is_dir()
        && std::fs::read_to_string(l.join("pid"))
            .map_or(true, |p| p.trim().is_empty() || crate::drive::alive(r, p.trim(), 0))
}

fn busy(r: &dyn Runner, k: &Key) -> bool {
    let inner = || {
        let ls = std::fs::read_dir(&k.path).into_iter().flatten().flatten();
        ls.map(|e| e.path())
            .any(|p| p.extension().is_some_and(|e| e == "lock") && held(r, &p))
    };
    held(r, &lock(&k.path)) || (k.old && inner())
}

/// A build folder of `fleet`'s on this host, `<cache>/<fleet>/slot-<n>` with the lowest `n` no running step holds; held until `free`.
pub fn slot(ctx: &Ctx, r: &dyn Runner, fleet: &str) -> Option<PathBuf> {
    let base = super::cache_root(ctx).join(fleet);
    std::fs::create_dir_all(&base).ok()?;
    let mut n = 0_u32;
    loop {
        let p = base.join(format!("{SLOT}{n}"));
        if take(r, &p) {
            return std::fs::create_dir_all(&p).is_ok().then_some(p);
        }
        n = n.checked_add(1)?;
    }
}

/// Let `slot` go: its step ended.
pub fn free(slot: &Path) {
    std::fs::remove_dir_all(lock(slot)).ok();
}

fn take(r: &dyn Runner, key: &Path) -> bool {
    let l = lock(key);
    if std::fs::create_dir(&l).is_err()
        && (held(r, &l) || std::fs::remove_dir_all(&l).is_err() || std::fs::create_dir(&l).is_err())
    {
        return false;
    }
    let ok = std::fs::write(l.join("pid"), crate::runner::pid().to_string()).is_ok();
    if !ok {
        std::fs::remove_dir_all(&l).ok();
    }
    ok
}

/// Trim this host's pipeline cache: the old per-pipeline keys first, then slots unused `pipeline_cache_idle_days`, then under `pipeline_cache_gb` the least recently used slots; each fleet's newest slot (unless idle) and a slot a running step holds stay. Bytes freed, or that `dry` would free.
pub fn trim(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, dry: bool) -> Result<u64> {
    let root = super::cache_root(ctx);
    if !root.is_dir() {
        return Ok(0);
    }
    let budget = cfg.limits.pipeline_cache_gb;
    let days = cfg.limits.pipeline_cache_idle_days;
    let idle_since = ctx.now.saturating_sub(days.saturating_mul(DAY));
    let (mut total, mut freed) = (du(&root), 0);
    writeln!(
        out,
        "pipeline cache: {} at {:.2} GB of {budget} GB",
        root.display(),
        gb(total)
    )?;
    for k in keys(&root, idle_since) {
        if !k.old && !k.idle && gb(total) <= budget {
            break;
        }
        let keep = if dry || k.old { busy(r, &k) } else { !take(r, &k.path) };
        if keep {
            writeln!(out, "pipeline cache: keep {}: held by a running step", k.path.display())?;
            continue;
        }
        let size = du(&k.path);
        let gone = dry || std::fs::remove_dir_all(&k.path).is_ok();
        if !dry {
            std::fs::remove_dir_all(lock(&k.path)).ok();
        }
        if gone {
            let why = match (k.old, k.idle) {
                (true, _) => "an old per-pipeline key".to_string(),
                (_, true) => format!("unused {days} days"),
                _ => "least recently used".to_string(),
            };
            let verb = if dry { "would trim" } else { "trimmed" };
            writeln!(
                out,
                "pipeline cache: {verb} {} ({:.2} GB, {why})",
                k.path.display(),
                gb(size)
            )?;
            (total, freed) = (total.saturating_sub(size), freed + size);
        }
    }
    if !dry {
        std::fs::write(stamp(ctx), format!("{total} {}", ctx.now))?;
    }
    Ok(freed)
}

fn stamp(ctx: &Ctx) -> PathBuf {
    ctx.state.with_file_name("pipeline-cache.du")
}

/// The last trim's cache total in GB and when it measured it.
pub fn total(ctx: &Ctx) -> Option<(f64, u64)> {
    let s = std::fs::read_to_string(stamp(ctx)).ok()?;
    let (bytes, at) = s.trim().split_once(' ')?;
    Some((gb(bytes.parse().ok()?), at.parse().ok()?))
}

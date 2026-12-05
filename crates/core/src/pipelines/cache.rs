use crate::check::{du, gb, mtime};
use crate::config::Config;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use std::io::Write;
use std::path::{Path, PathBuf};

const REPOS: &str = "repos";
const DAY: u64 = 86_400;

struct Key {
    idle: bool,
    copy: bool,
    used: u64,
    path: PathBuf,
}

fn dirs(p: &Path) -> impl Iterator<Item = PathBuf> {
    let ls = std::fs::read_dir(p).into_iter().flatten().flatten();
    ls.map(|e| e.path()).filter(|p| p.is_dir() && !p.is_symlink())
}

fn lock(key: &Path) -> PathBuf {
    let mut s = key.as_os_str().to_owned();
    s.push(".lock");
    PathBuf::from(s)
}

fn keys(root: &Path, idle_since: u64) -> Vec<Key> {
    let mut out = vec![];
    for pipeline in dirs(root).filter(|d| !d.ends_with(REPOS)).flat_map(|f| dirs(&f)) {
        let mut group: Vec<Key> = dirs(&pipeline)
            .filter(|p| p.extension().is_none_or(|e| e != "lock"))
            .map(|path| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let copy = name.rsplit_once('-').is_some_and(|(_, n)| n.parse::<u32>().is_ok());
                let used = mtime(&path);
                Key {
                    idle: used < idle_since,
                    copy,
                    used,
                    path,
                }
            })
            .collect();
        let newest = (group.iter().filter(|k| !k.copy).max_by_key(|k| k.used))
            .or_else(|| group.iter().max_by_key(|k| k.used))
            .map(|k| k.path.clone());
        group.retain(|k| k.idle || Some(&k.path) != newest.as_ref());
        out.extend(group);
    }
    out.sort_by_key(|k| (!k.idle, !k.copy, k.used));
    out
}

fn held(r: &dyn Runner, l: &Path) -> bool {
    l.is_dir()
        && std::fs::read_to_string(l.join("pid"))
            .map_or(true, |p| p.trim().is_empty() || crate::drive::alive(r, p.trim(), 0))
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

/// Trim this host's pipeline cache: keys unused `pipeline_cache_idle_days` first, then under `pipeline_cache_gb` `-N` copies and the least recently used keys; each repo/pipeline's newest key (unless idle) and a key a running step holds stay. Bytes freed, or that `dry` would free.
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
        if !k.idle && gb(total) <= budget {
            break;
        }
        let keep = if dry {
            held(r, &lock(&k.path))
        } else {
            !take(r, &k.path)
        };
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
            let why = match (k.idle, k.copy) {
                (true, _) => format!("unused {days} days"),
                (_, true) => "a stale copy".to_string(),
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

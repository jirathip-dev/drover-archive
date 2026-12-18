use crate::check::{du, gb, mtime};
use crate::config::Config;
use crate::events::{append, Event};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};

const SLOT: &str = "slot-";
const DAY: u64 = 86_400;
pub(crate) const CO: &str = "co";
const MARKER: &str = "slot.json";

/// What a slot last held; `slot.json`. Read to choose a slot, never to decide what is rebuilt.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Marker {
    pub line: String,
    pub tree: String,
    pub sha: String,
    pub run: u64,
    pub born: u64,
    pub used: u64,
}

/// Slot `dir`'s marker, if it has one.
pub fn marker(dir: &Path) -> Option<Marker> {
    serde_json::from_str(&std::fs::read_to_string(dir.join(MARKER)).ok()?).ok()
}

pub(super) fn mark(dir: &Path, m: &Marker) {
    let tmp = dir.join(format!(".{MARKER}"));
    let text = serde_json::to_string(m).unwrap_or_default();
    if std::fs::write(&tmp, text).is_ok() {
        std::fs::rename(&tmp, dir.join(MARKER)).ok();
    }
}

struct Key {
    idle: bool,
    aged: bool,
    old: bool,
    newest: bool,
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

fn used(path: &Path) -> u64 {
    marker(path).map_or_else(|| mtime(path), |m| m.used)
}

fn keys(root: &Path, idle_since: u64, born_since: u64) -> Vec<Key> {
    let mut out = vec![];
    for fleet in dirs(root) {
        let group: Vec<Key> = dirs(&fleet)
            .map(|path| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let old = !name.starts_with(SLOT) || !path.join(CO).is_dir();
                let used = used(&path);
                let born = marker(&path).map_or(used, |m| m.born);
                Key {
                    idle: used < idle_since,
                    aged: !old && born < born_since,
                    old,
                    newest: false,
                    used,
                    path,
                }
            })
            .collect();
        let newest = (group.iter().filter(|k| !k.old).max_by_key(|k| k.used)).map(|k| k.path.clone());
        out.extend(group.into_iter().map(|k| Key {
            newest: Some(&k.path) == newest.as_ref(),
            ..k
        }));
    }
    out.sort_by_key(|k| (!k.old, !(k.idle || k.aged), k.newest, k.used));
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

pub(super) struct Taken {
    pub dir: PathBuf,
    pub new: bool,
}

fn slots(base: &Path) -> Vec<(u32, PathBuf)> {
    let n = |p: &Path| p.file_name()?.to_str()?.strip_prefix(SLOT)?.parse::<u32>().ok();
    dirs(base).filter_map(|p| Some((n(&p)?, p))).collect()
}

pub(super) fn take_slot(ctx: &Ctx, r: &dyn Runner, fleet: &str, line: &str, max: u32) -> Option<Taken> {
    let base = super::cache_root(ctx).join(fleet);
    std::fs::create_dir_all(&base).ok()?;
    let mut warm: Vec<(bool, u64, PathBuf)> = slots(&base)
        .into_iter()
        .filter(|(_, p)| p.join(CO).is_dir())
        .map(|(_, p)| (marker(&p).is_some_and(|m| m.line == line), used(&p), p))
        .collect();
    warm.sort_by_key(|w| std::cmp::Reverse((w.0, w.1)));
    if let Some((_, _, p)) = warm.iter().find(|(_, _, p)| take(r, p)) {
        return Some(Taken {
            dir: p.clone(),
            new: false,
        });
    }
    let taken = |n: u32| {
        let p = base.join(format!("{SLOT}{n}"));
        p.join(CO).is_dir() || held(r, &lock(&p))
    };
    let mut n = 0_u32;
    while n < max {
        let p = base.join(format!("{SLOT}{n}"));
        if !taken(n) && take(r, &p) {
            if p.join(CO).is_dir() {
                return Some(Taken { dir: p, new: false });
            }
            std::fs::remove_dir_all(&p).ok();
            return std::fs::create_dir_all(&p)
                .is_ok()
                .then_some(Taken { dir: p, new: true });
        }
        n = n.saturating_add(1);
    }
    None
}

pub(crate) fn lend(ctx: &Ctx, r: &dyn Runner, fleet: &str, not: &Path) -> Option<PathBuf> {
    let base = super::cache_root(ctx).join(fleet);
    let mut idle: Vec<(u64, PathBuf)> = slots(&base)
        .into_iter()
        .filter(|(_, p)| p != not && p.join(CO).is_dir())
        .map(|(_, p)| (used(&p), p))
        .collect();
    idle.sort_by_key(|i| std::cmp::Reverse(i.0));
    idle.into_iter().map(|(_, p)| p).find(|p| take(r, p))
}

/// Let `slot` go: its run ended, or its clone is made.
pub fn free(slot: &Path) {
    std::fs::remove_dir_all(lock(slot)).ok();
}

pub(super) fn dropped(ctx: &Ctx, slot: &Path, run: Option<u64>, why: &str) {
    let fleet = slot
        .parent()
        .and_then(Path::file_name)
        .unwrap_or_default()
        .to_string_lossy();
    let name = slot.file_name().unwrap_or_default().to_string_lossy();
    let d = json!({"fleet": fleet, "slot": name, "run": run, "why": why});
    append(
        &ctx.state,
        &Event::new(ctx.now, &fleet, None, "slot-dropped", d).passive(),
    )
    .ok();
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

/// Trim this host's pipeline cache: the old per-pipeline keys and build-folder slots first, then slots unused `pipeline_cache_idle_days` or made over `pipeline_cache_max_age_days` ago, then under `pipeline_cache_gb` the least recently used slots, each fleet's newest last; a slot a running run holds stays, named with its size. Bytes freed, or that `dry` would free.
pub fn trim(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, dry: bool) -> Result<u64> {
    let root = super::cache_root(ctx);
    if !root.is_dir() {
        return Ok(0);
    }
    let budget = cfg.limits.pipeline_cache_gb;
    let days = cfg.limits.pipeline_cache_idle_days;
    let idle_since = ctx.now.saturating_sub(days.saturating_mul(DAY));
    let age = cfg.limits.pipeline_cache_max_age_days;
    let born_since = ctx.now.saturating_sub(age.saturating_mul(DAY));
    let (mut total, mut freed) = (du(&root), 0);
    writeln!(
        out,
        "pipeline cache: {} at {:.2} GB of {budget} GB",
        root.display(),
        gb(total)
    )?;
    for k in keys(&root, idle_since, born_since) {
        if !k.old && !k.idle && !k.aged && gb(total) <= budget {
            break;
        }
        let keep = if dry || k.old { busy(r, &k) } else { !take(r, &k.path) };
        if keep {
            let size = gb(du(&k.path));
            writeln!(
                out,
                "pipeline cache: keep {} ({size:.2} GB, held by a running run)",
                k.path.display()
            )?;
            continue;
        }
        let size = du(&k.path);
        let gone = dry || std::fs::remove_dir_all(&k.path).is_ok();
        if !dry {
            std::fs::remove_dir_all(lock(&k.path)).ok();
        }
        if gone {
            let why = match (k.old, k.idle, k.aged) {
                (true, ..) => "an old per-pipeline key".to_string(),
                (_, true, _) => format!("unused {days} days"),
                (.., true) => format!("made over {age} days ago"),
                _ => "least recently used".to_string(),
            };
            if !dry && k.aged {
                dropped(ctx, &k.path, None, &why);
            }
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
    if gb(total) > budget {
        writeln!(
            out,
            "pipeline cache: still {:.2} GB of {budget} GB: the slots kept are held by running runs",
            gb(total)
        )?;
    }
    if !dry {
        std::fs::write(stamp(ctx), format!("{total} {}", ctx.now))?;
    }
    Ok(freed)
}

pub(super) fn trim_due(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) -> Result<u64> {
    let every = cfg.limits.disk_walk_minutes.saturating_mul(60);
    let over = total(ctx).is_some_and(|(gb, _)| gb > cfg.limits.pipeline_cache_gb);
    if !super::cache_root(ctx).is_dir() || !(over || crate::timer::due(ctx, "cache-walk", every)?) {
        return Ok(0);
    }
    trim(ctx, cfg, r, out, false)
}

pub(super) fn grew(ctx: &Ctx, before: u64, after: u64) {
    let last = std::fs::read_to_string(stamp(ctx)).ok();
    let Some(bytes) = last.and_then(|s| s.split_whitespace().next()?.parse::<u64>().ok()) else {
        return;
    };
    let now = bytes.saturating_add(after).saturating_sub(before);
    std::fs::write(stamp(ctx), format!("{now} {}", ctx.now)).ok();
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

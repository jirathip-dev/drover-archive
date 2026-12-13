use crate::config::Config;
use crate::events::working;
use crate::runner::{argv, ok, Runner};
use crate::Ctx;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

const DAYS: u64 = 14;
const HOT: usize = 5;
const HOT_IN: usize = 20;
const SWEEP: usize = 40;

/// What the window held: merges counted, sweeps (over `SWEEP` files) skipped, the bar, and decided files over it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub merges: usize,
    pub sweeps: usize,
    pub bar: usize,
    pub decided: usize,
}

/// A file the window's bar or more counted merges touched in `DAYS` days, the distinct PR pairs it was predicted to conflict in and its PRs' update rounds.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Hot {
    pub file: String,
    pub prs: usize,
    pub conflicts: usize,
    pub updates: usize,
}

/// `fleet`'s hot files from its integration branch's merges after each file's `ruled` time and every same-repo fleet's log, most-touched first.
pub fn find(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    fleet: &str,
    ruled: &dyn Fn(&str) -> Option<u64>,
) -> Result<(Window, Vec<Hot>)> {
    let f = cfg.fleet(fleet)?;
    let since = ctx.now.saturating_sub(DAYS * 86400);
    let (local, range) = (
        f.local_path().to_string_lossy().into_owned(),
        format!("origin/{}", f.integration),
    );
    let args = [
        "-C",
        &local,
        "log",
        &range,
        "--first-parent",
        "--diff-merges=first-parent",
        "--name-only",
    ];
    let since_at = format!("--since=@{since}");
    let log = ok(
        r,
        "git",
        &[&args[..], &[since_at.as_str(), "--format=%x00%H %ct"]].concat(),
    )?;
    let mut counted = Vec::<((String, u64), Vec<String>)>::new();
    for l in log.lines().filter(|l| !l.is_empty()) {
        match (l.strip_prefix('\0'), counted.last_mut()) {
            (Some(h), _) => {
                let (h, at) = h.split_once(' ').unwrap_or((h, "0"));
                counted.push(((h.to_string(), at.parse()?), vec![]));
            }
            (None, Some(m)) => m.1.push(l.to_string()),
            (None, None) => {}
        }
    }
    let all = counted.len();
    counted.retain(|m| m.1.len() <= SWEEP);
    let bar = HOT.max(counted.len() / HOT_IN);
    let mut touched = BTreeMap::<String, Vec<(String, u64)>>::new();
    for (sha, files) in &counted {
        for file in files {
            touched.entry(file.clone()).or_default().push(sha.clone());
        }
    }
    let decided = decided(r, f)?;
    let tip = ok(r, "git", &["-C", &local, "ls-tree", "-r", "--name-only", &range])?;
    let tip: BTreeSet<&str> = tip.lines().collect();
    touched.retain(|f, s| {
        s.retain(|(_, at)| ruled(f).is_none_or(|r| *at > r));
        tip.contains(f.as_str()) && s.len() >= bar
    });
    let before = touched.len();
    touched.retain(|f, _| !crate::arch::any(&decided, f));
    let window = Window {
        merges: counted.len(),
        sweeps: all - counted.len(),
        bar,
        decided: before - touched.len(),
    };
    let (events, predicted) = (
        working(&ctx.state)?,
        crate::events::since(&ctx.state, &["conflict-predicted"], since)?,
    );
    let same = |e: &&crate::events::Event| cfg.fleet(&e.fleet).is_ok_and(|g| g.repo == f.repo);
    let shas = crate::reroot::Shas::of(&events);
    let updates = |(sha, _): &(String, u64)| {
        let merged = events
            .iter()
            .filter(same)
            .find(|e| e.kind == "merged" && e.str("merge_sha").map(|m| shas.now(m)) == Some(sha));
        merged.map_or(0, |m| {
            let upd = |e: &&crate::events::Event| e.kind == "spawn" && e.data.get("update") == Some(&json!(true));
            events
                .iter()
                .filter(|e| e.fleet == m.fleet && e.issue == m.issue)
                .filter(upd)
                .count()
        })
    };
    let conflicts = |file: &str| {
        let on = |e: &&crate::events::Event| {
            e.data
                .get("files")
                .and_then(Value::as_array)
                .is_some_and(|a| a.contains(&json!(file)))
        };
        let pair = |e: &crate::events::Event| (e.fleet.clone(), e.issue, e.data.get("other").map(Value::to_string));
        let pairs: BTreeSet<_> = predicted.iter().filter(same).filter(on).map(pair).collect();
        pairs.len()
    };
    let mut hot: Vec<Hot> = (touched.into_iter())
        .map(|(file, shas)| Hot {
            prs: shas.len(),
            conflicts: conflicts(&file),
            updates: shas.iter().map(updates).sum(),
            file,
        })
        .collect();
    hot.sort_by(|a, b| b.prs.cmp(&a.prs).then_with(|| a.file.cmp(&b.file)));
    Ok((window, hot))
}

fn decided(r: &dyn Runner, f: &crate::config::Fleet) -> Result<Vec<String>> {
    let local = f.local_path().to_string_lossy().into_owned();
    let show = |p: &str| {
        let at = format!("origin/{}:{p}", f.integration);
        let o = r.run("git", &argv(&["-C", &local, "show", &at])).ok()?;
        (o.code == 0).then_some(o.stdout)
    };
    show(".drover/arch.toml").map_or(Ok(vec![]), |t| crate::arch::decided(&t))
}

/// Log `hot-files` when the stored (uncovered) hot files less those arch.toml now marks decided differ from the last one.
pub fn sync(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str) -> Result<()> {
    let Ok(text) = std::fs::read_to_string(path(ctx, fleet)) else {
        return Ok(());
    };
    let hot: Vec<Hot> = serde_json::from_str(&text)?;
    let last = crate::queue::hot_files(&working(&ctx.state)?, fleet);
    if hot.is_empty() && last.is_empty() {
        return Ok(());
    }
    let decided = decided(r, cfg.fleet(fleet)?)?;
    let files: Vec<String> = (hot.into_iter().map(|h| h.file))
        .filter(|p| !crate::arch::any(&decided, p))
        .collect();
    if files != last {
        let e = crate::events::Event::new(ctx.now, fleet, None, "hot-files", json!({"files": files}));
        crate::events::emit(&ctx.state, cfg, e)?;
    }
    Ok(())
}

/// The report `drover hotspots` prints and its issue's body; `covered` names each covering issue's files.
pub fn report(fleet: &str, w: &Window, hot: &[Hot], covered: &BTreeMap<u64, Vec<String>>) -> String {
    let Window {
        merges,
        sweeps,
        bar,
        decided,
    } = w;
    let mut s = format!(
        "Hot files in {fleet}: {bar} or more of {merges} merged PRs (1 in {HOT_IN}, at least {HOT}) in the last {DAYS} days\n{sweeps} sweeps (over {SWEEP} files) not counted · {decided} decided files (frozen, generated or shared) not listed\n"
    );
    for (n, files) in covered {
        let list: Vec<String> = files.iter().map(|f| format!("`{f}`")).collect();
        s += &format!("covered by #{n}: {} files: {}\n", files.len(), list.join(", "));
    }
    s += "\n";
    if hot.is_empty() {
        return s + "none\n";
    }
    s += "| file | merged PRs | conflict-predicted | update rounds |\n|---|---|---|---|\n";
    for h in hot {
        s += &format!("| `{}` | {} | {} | {} |\n", h.file, h.prs, h.conflicts, h.updates);
    }
    s
}

fn slices(events: &[crate::events::Event], fleet: &str, n: u64) -> Vec<u64> {
    let mut s: Vec<u64> = (crate::queue::replay(events, fleet).into_iter())
        .filter(|i| i.blockers.contains(&n))
        .map(|i| i.issue)
        .collect();
    let epics = crate::epic::replay(events, fleet);
    let kids: Vec<u64> = (epics.iter())
        .filter(|(p, _)| **p == n || s.contains(p))
        .flat_map(|(_, k)| k.iter().copied())
        .collect();
    s.extend(kids);
    s
}

struct Ruling {
    issue: u64,
    at: u64,
    covers: bool,
    files: BTreeSet<String>,
}

fn rulings(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str) -> Result<Vec<Ruling>> {
    let repo = &cfg.fleet(fleet)?.repo;
    let events = working(&ctx.state)?;
    let open = |g: &str, n: u64| events.states.get(&(g.to_string(), n)).is_none_or(|s| !s.done());
    let filed =
        |e: &&crate::events::Event| e.kind == "job-filed" && e.str("title").is_some_and(|t| t.starts_with("hotspots:"));
    let mut out = vec![];
    for e in events.iter().filter(filed) {
        let (g, Some(n)) = (e.fleet.as_str(), e.issue) else {
            continue;
        };
        let Some(f) = cfg.fleet(g).ok().filter(|f| f.repo == *repo) else {
            continue;
        };
        let approved = (events.iter())
            .filter(|a| a.is("design-approved", g, n) && a.str("role") == Some("architect"))
            .map(|a| a.ts)
            .max();
        let merged = (events.iter()).filter(|a| a.is("merged", g, n)).map(|a| a.ts).max();
        let Some(at) = approved.max(merged) else {
            continue;
        };
        let covers = approved.is_some() && (open(g, n) || slices(&events, g, n).into_iter().any(|s| open(g, s)));
        let body = f.tracker(ctx, r).view(&n.to_string(), "body")?;
        let listed = (body.get("body").and_then(Value::as_str).unwrap_or_default().lines())
            .filter_map(|l| Some(l.strip_prefix("| `")?.split_once('`')?.0.to_string()))
            .collect();
        out.push(Ruling {
            issue: n,
            at,
            covers,
            files: listed,
        });
    }
    Ok(out)
}

/// Where each run keeps `fleet`'s current hot files.
pub fn path(ctx: &Ctx, fleet: &str) -> std::path::PathBuf {
    ctx.state.with_file_name(format!("hotspots-{fleet}.json"))
}

/// Report and store the hot files no approved hotspots issue still covers, counting merges after each file's last ruling; true with any.
pub fn run(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<bool> {
    let rulings = rulings(ctx, cfg, r, fleet)?;
    let cover = |file: &str| rulings.iter().find(|x| x.covers && x.files.contains(file));
    let ruled = |file: &str| match cover(file) {
        Some(_) => None,
        None => (rulings.iter()).filter(|x| x.files.contains(file)).map(|x| x.at).max(),
    };
    let (w, all) = find(ctx, cfg, r, fleet, &ruled)?;
    let (mut hot, mut covered) = (vec![], BTreeMap::<u64, Vec<String>>::new());
    for h in all {
        match cover(&h.file) {
            Some(x) => covered.entry(x.issue).or_default().push(h.file),
            None => hot.push(h),
        }
    }
    std::fs::write(path(ctx, fleet), serde_json::to_string_pretty(&hot)?)?;
    write!(out, "{}", report(fleet, &w, &hot, &covered))?;
    Ok(!hot.is_empty())
}

pub(crate) fn cli(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: Option<String>) -> Result<i32> {
    let mut hot = false;
    for name in fleet.map_or_else(|| cfg.fleet.keys().cloned().collect(), |f| vec![f]) {
        hot |= run(ctx, cfg, r, out, &name)?;
    }
    Ok(i32::from(hot))
}

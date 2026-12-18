use crate::config::Config;
use crate::events::{self, emit, last_spawn, working, Event, IssueState, Json};
use crate::runner::{ok, Runner};
use crate::Ctx;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;

/// The design ask's options; free text is a revise note.
pub const OPTIONS: [&str; 3] = ["approve", "revise", "reject"];

/// A design lane's hook scope: its worktree top (from the hook input's `cwd`) and its issue's design paths.
pub fn scope(ctx: &Ctx, r: &dyn Runner, cwd: Option<&str>, fleet: &str, n: Option<u64>) -> crate::hook::Design {
    let here = std::env::current_dir()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let cwd = cwd.unwrap_or(&here);
    let top = ok(r, "git", &["-C", cwd, "rev-parse", "--show-toplevel"]);
    let spec = n
        .and_then(|n| crate::gh::cached_spec(ctx, fleet, n))
        .unwrap_or_default();
    let root = top.map_or_else(|_| cwd.to_string(), |t| t.trim().to_string());
    let text = std::fs::read_to_string(Path::new(&root).join(RECIPE)).unwrap_or_default();
    let allow = Recipe::of(&text, spec.at("body").as_str().unwrap_or_default(), &|_| None).folders;
    crate::hook::Design { root, allow }
}

/// A repo's design recipe.
pub const RECIPE: &str = ".drover/design.md";

/// The never-merged, never-deleted branch holding every design's renders, a `<issue>-<slug>/` folder each.
pub const BRANCH: &str = "design";

const TRIES: usize = 5;

/// What a design lane draws, where, how it renders and the host tags it needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipe {
    pub medium: String,
    pub folders: Vec<String>,
    pub render: Option<String>,
    pub sizes: String,
    pub clip: bool,
    pub tools: Vec<String>,
    pub blocks: bool,
}

const MANIFESTS: [&str; 3] = ["Cargo.toml", "package.json", "Package.swift"];

fn uses_blocks(read: &dyn Fn(&str) -> Option<String>, named: Option<bool>) -> bool {
    named.unwrap_or_else(|| {
        let pinned = MANIFESTS
            .iter()
            .filter_map(|m| read(m))
            .any(|m| m.contains("jirathip-dev/blocks"));
        let dir = Path::new(crate::guard::CONFIG).parent().and_then(Path::to_str);
        pinned || dir.and_then(read).is_some()
    })
}

impl Recipe {
    /// The issue `body`'s own design path, else the recipe `text`'s `key: value` lines, else Blocks if the repo (`read` a path) uses it, else HTML at 1440/390.
    pub fn of(text: &str, body: &str, read: &dyn Fn(&str) -> Option<String>) -> Recipe {
        let mut r = Recipe {
            medium: medium(body).into(),
            folders: paths(body),
            render: None,
            sizes: "1440 and 390 wide".into(),
            clip: false,
            tools: vec![],
            blocks: false,
        };
        if r.folders.len() > 1 {
            return r;
        }
        let mut named = None;
        for l in text.lines() {
            let Some((k, v)) = l.trim().trim_start_matches(['-', '*', ' ']).split_once(':') else {
                continue;
            };
            let v = v.trim().trim_matches('`').trim();
            let key = k.trim().trim_matches('*').to_ascii_lowercase();
            match key.as_str() {
                _ if v.is_empty() => {}
                "medium" => {
                    r.medium = v.into();
                    named = Some(v.eq_ignore_ascii_case("blocks"));
                }
                "folder" if !v.starts_with(['/', '~', '$']) && !v.split('/').any(|c| c == "..") => {
                    r.folders = vec![v.trim_end_matches('/').into()];
                }
                "render" => r.render = Some(v.into()),
                "sizes" => r.sizes = v.into(),
                "clip" => r.clip = !matches!(v.to_ascii_lowercase().as_str(), "no" | "none" | "false"),
                "tools" => {
                    r.tools = v
                        .split([',', ' '])
                        .filter(|t| !t.is_empty())
                        .map(String::from)
                        .collect();
                }
                _ => {}
            }
        }
        r.blocks = uses_blocks(read, named);
        if r.blocks {
            r.medium = "Blocks".into();
            r.render.get_or_insert_with(|| "blocks check --shot <fixture>".into());
        }
        r
    }

    /// The recipe at `rev` of the checkout `dir`, for an issue `body`.
    pub fn at(r: &dyn Runner, dir: &str, rev: &str, body: &str) -> Recipe {
        let show = |p: &str| {
            let o = ok(r, "git", &["-C", dir, "show", &format!("{rev}:{p}")]).ok();
            o.filter(|s| !s.is_empty())
        };
        Recipe::of(&show(".drover/design.md").unwrap_or_default(), body, &show)
    }
}

fn paths(body: &str) -> Vec<String> {
    let mut out = vec!["docs/design".to_string()];
    for span in body.split('`').skip(1).step_by(2) {
        let keep = |c: &&str| !c.contains(['*', '<', '{', '…']) && !c.ends_with("...");
        let parts: Vec<&str> = span
            .trim()
            .split('/')
            .take_while(keep)
            .filter(|c| !c.is_empty())
            .collect();
        let named = parts.contains(&"design") && !span.starts_with(['/', '~', '$']);
        let p = parts.join("/");
        if named
            && !parts.iter().any(|c| *c == ".." || c.contains(char::is_whitespace))
            && !out.iter().any(|o| Path::new(&p).starts_with(o))
        {
            out.push(p);
        }
    }
    out
}

fn medium(body: &str) -> &'static str {
    let native = ["SwiftUI", "UIKit", "AppKit", "Jetpack Compose"];
    let own = paths(body).len() > 1;
    native.into_iter().find(|m| own && body.contains(m)).unwrap_or("HTML")
}

/// A design's ask (`needs-decision` with `design: true`).
pub fn is_ask(e: &Event) -> bool {
    e.kind == "needs-decision" && e.data.get("design") == Some(&Value::Bool(true))
}

fn pre<'a>(ev: &'a [Event], f: &str, n: u64, role: &str) -> Option<&'a str> {
    let from = ev
        .iter()
        .rposition(|e| e.is("design-rejected", f, n))
        .map_or(0, |i| i + 1);
    let design = |e: &&Event| e.is("spawn", f, n) && e.str("role") == Some(role);
    ev.get(from..)
        .unwrap_or_default()
        .iter()
        .filter(design)
        .find_map(|e| e.str("sha").filter(|s| !s.is_empty()))
}

/// A design lane whose `turn done` named its head, which carries its stage's files and was never handed off: `design-review`, then one ask (closing an older one) that the board card and the conductor thread which queued it (if any) both answer; the git error when its worktree could not be read.
pub fn handoff(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    agents: &[crate::session::Session],
    s: &IssueState,
) -> Result<Option<String>> {
    let ev = working(&ctx.state)?;
    let Some(sp) = s
        .lane
        .as_deref()
        .filter(|_| matches!(s.state.as_str(), "design" | "design-review"))
        .and_then(|l| last_spawn(&ev, l))
    else {
        return Ok(None);
    };
    let (f, n) = (s.fleet.as_str(), s.issue);
    let role = sp.str("role").unwrap_or("design");
    let reviewed = ev.iter().rfind(|e| e.is("design-review", f, n)).map_or(0, |e| e.seq);
    let done = |e: &&Event| {
        e.is("turn-end", f, n)
            && e.seq > sp.seq.max(reviewed)
            && e.str("role") == Some(role)
            && e.str("state") == Some("done")
    };
    let turned: Vec<&str> = ev.iter().filter(done).filter_map(|e| e.str("sha")).collect();
    let busy = agents
        .iter()
        .any(|a| sp.str("agent") == Some(a.name.as_str()) && a.busy());
    let Some(wt) = sp.str("worktree").filter(|_| !busy && !turned.is_empty()) else {
        return Ok(None);
    };
    let log = match ok(r, "git", &["-C", wt, "log", "-1", "--format=%H"]) {
        Ok(l) => l,
        Err(e) => return Ok(Some(format!("{e:#}"))),
    };
    let head = log.trim();
    let handed = ev
        .iter()
        .any(|e| e.is("design-review", f, n) && e.str("sha") == Some(head));
    let git = |a: &[&str]| ok(r, "git", &[&["-C", wt], a].concat()).map(|o| o.trim().to_string());
    let resumed = (!turned.contains(&head))
        .then(|| moved_at(&git, n, head, &turned))
        .flatten();
    let at = resumed.as_ref().map_or(head, |(p, _)| p.as_str());
    let ours = resumed.as_ref().map(|_| head);
    if head.is_empty() || handed || !turned.contains(&at) {
        return Ok(None);
    }
    if let Some(why) = crate::spawn::dirty_past(r, Path::new(wt), ours) {
        return log_held(ctx, cfg, r, (&ev, sp), (f, n, wt), (at, why)).map(|()| None);
    }
    let st = match stage_files(ctx, cfg, r, &ev, (f, n, role), wt, (at, head))? {
        Ok(st) => st,
        Err(e) => return Ok(Some(e)),
    };
    let Some(first) = st.names.first() else {
        return Ok(None);
    };
    let (rc, dirs, pre, names) = (st.rc, st.dirs, st.pre, &st.names);
    let dir = folder(first, &dirs);
    let adr = (role == "architect").then(|| dir.clone());
    let ui = match rc.filter(|rc| rc.blocks) {
        None => None,
        Some(_) => match crate::guard::run(ctx, cfg, r, (f, n), (&ev, sp), at)? {
            Ok(u) => Some(u),
            Err((count, lines)) => return back(ctx, r, out, (f, n), sp, (count, &lines)).map(|()| None),
        },
    };
    let fc = cfg.fleet(f)?;
    let branch = sp.str("branch").unwrap_or_default();
    let moved = match resumed {
        Some((_, ref sha)) => {
            git(&["push", "-q", "origin", &format!("HEAD:refs/heads/{branch}")])?;
            let (folder, sha, head) = (renders_folder(n, &dir), sha.clone(), head.to_string());
            Some(Moved { folder, sha, head })
        }
        None => publish(r, wt, (n, branch, fc), head, (&dir, role))?,
    };
    let prior = ev
        .iter()
        .rev()
        .filter(|e| e.is("design-review", f, n))
        .find_map(|e| Some((e.str("design_folder")?.to_string(), e.str("design_sha")?.to_string())));
    let renders = moved.as_ref().map(|m| (m.folder.clone(), m.sha.clone())).or(prior);
    let head = moved.as_ref().map_or(head, |m| m.head.as_str());
    let shown = (renders.as_ref()).map(|(d, s)| previews(r, wt, d, s)).transpose()?;
    let files = match &shown {
        Some(p) => p.files.clone(),
        None => (shown_first(names.iter().map(String::as_str), &dir).into_iter())
            .map(|l| json!({"name": l, "path": Path::new(wt).join(l)}))
            .collect(),
    };
    let (rf, rs) = renders.as_ref().map_or((None, None), |(d, s)| (Some(d), Some(s)));
    let (store, kept) = shown.as_ref().map(|p| (&p.store, &p.kept)).unzip();
    let d = json!({"sha": head, "pre": pre, "agent": sp.str("agent"), "files": files, "role": role, "adr": adr,
        "ui_check": ui, "design_folder": rf, "design_sha": rs, "design_store": store, "design_files": kept});
    let review = Event::new(ctx.now, f, Some(n), "design-review", d);
    let mark = |e: &&Event| {
        e.kind == "queue"
            && e.fleet == f
            && (e.data.get("design").is_some() || e.data.get("architect").is_some())
            && e.val("issues").as_array().is_some_and(|a| a.contains(&json!(n)))
    };
    let threads = crate::thread::Registry::read(&ev);
    let thread = ev
        .iter()
        .rfind(mark)
        .and_then(|e| e.str("design_thread"))
        .filter(|t| !t.is_empty())
        .or_else(|| threads.desk(f));
    let what = if role == "architect" {
        "Architecture (ADR)"
    } else {
        "Design"
    };
    let q = format!("{what} for #{n} is ready ({head:.7}): approve, revise (type a note) or reject?");
    let (at, sha) = match renders
        .as_ref()
        .filter(|_| fc.forge == crate::config::ForgeKind::Github)
    {
        Some((d, s)) => (d.as_str(), s.as_str()),
        None => (dir.as_str(), head),
    };
    let link = crate::links::folder(fc, n, sha, at);
    let detail = (renders.as_ref().filter(|_| role != "architect"))
        .map(|(d, s)| format!("/screens/designs/{f}/{n}?sha={s}&dir={d}"));
    let summary = summary(r, wt, head, &dir);
    let q = summary
        .as_ref()
        .map_or(q.clone(), |s| format!("{s}\n\n{}\n\n{q}", link.text()));
    let q = ui.as_ref().map_or(q.clone(), |u| {
        format!("`blocks check`: {}\n\n{q}", u.at("result").as_str().unwrap_or_default())
    });
    let d = json!({"question": q, "options": OPTIONS, "recommend": null, "kind": "owner", "design": true, "files": files,
        "thread": thread, "role": role, "summary": summary, "link": detail.as_deref().unwrap_or(link.target()), "ui_check": ui, "design_folder": rf, "design_sha": rs});
    let ask = Event::new(ctx.now, f, Some(n), "needs-decision", d);
    let once = crate::action::id(f, n, &format!("{role}-ask"), head);
    if !events::ask(&ctx.state, cfg, vec![review, ask], Some(&once))?.is_empty() {
        writeln!(out, "{f} #{n} design-review: {head:.7}")?;
    }
    Ok(None)
}

struct Stage {
    rc: Option<Recipe>,
    dirs: Vec<String>,
    pre: String,
    names: Vec<String>,
}

fn stage_files(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    ev: &[Event],
    (f, n, role): (&str, u64, &str),
    wt: &str,
    (at, head): (&str, &str),
) -> Result<std::result::Result<Stage, String>> {
    let pre = pre(ev, f, n, role).unwrap_or(at).to_string();
    let rc = (role != "architect").then(|| {
        let spec = crate::gh::cached_spec(ctx, f, n).unwrap_or_default();
        Recipe::at(r, wt, at, spec.at("body").as_str().unwrap_or_default())
    });
    let dirs = rc
        .as_ref()
        .map_or_else(|| vec!["docs/architecture".to_string()], |rc| rc.folders.clone());
    let (range, int) = (
        format!("{pre}..{head}"),
        format!("^origin/{}", cfg.fleet(f)?.integration),
    );
    let mut args = vec!["-C", wt, "log", "--format=", "--name-only", &range, &int, "--"];
    args.extend(dirs.iter().map(String::as_str));
    let log = match ok(r, "git", &args) {
        Ok(l) => l,
        Err(e) => return Ok(Err(format!("{e:#}"))),
    };
    let mut names: Vec<String> = vec![];
    for l in log.lines().filter(|l| !l.is_empty()) {
        if !names.iter().any(|x| x == l) {
            names.push(l.to_string());
        }
    }
    Ok(Ok(Stage { rc, dirs, pre, names }))
}

struct Moved {
    folder: String,
    sha: String,
    head: String,
}

/// The head a design or architect lane's `turn done` hands off: its worktree's last commit.
pub fn turned(ctx: &Ctx, r: &dyn Runner, (f, n): (&str, u64), role: &str) -> Result<Option<String>> {
    let ev = working(&ctx.state)?;
    let sp = ev.iter().rfind(|e| e.is("spawn", f, n) && e.str("role") == Some(role));
    let Some(wt) = sp.and_then(|e| e.str("worktree")) else {
        return Ok(None);
    };
    let head = ok(r, "git", &["-C", wt, "log", "-1", "--format=%H"])?;
    Ok(Some(head.trim().to_string()).filter(|h| !h.is_empty()))
}

struct Previews {
    files: Vec<Value>,
    store: std::path::PathBuf,
    kept: Vec<String>,
}

fn previews(r: &dyn Runner, wt: &str, folder: &str, sha: &str) -> Result<Previews> {
    let git = |a: &[&str]| ok(r, "git", &[&["-C", wt], a].concat());
    let gd = git(&["rev-parse", "--absolute-git-dir"])?;
    let kept = Path::new(gd.trim()).join("renders").join(sha);
    std::fs::create_dir_all(&kept)?;
    let at = kept.display().to_string();
    let listed = git(&["ls-tree", "-r", "--name-only", sha, "--", &format!("{folder}/")])?;
    if listed.lines().next().is_some() {
        let tree = ["--git-dir", gd.trim(), "--work-tree", &at, "-C", &at];
        ok(
            r,
            "git",
            &[&tree[..], &["restore", "--source", sha, "--worktree", "--", folder]].concat(),
        )?;
    }
    let rel = |p: &str| p.strip_prefix(folder).map(|p| p.trim_start_matches('/').to_string());
    Ok(Previews {
        files: (shown_first(listed.lines(), folder).into_iter())
            .map(|p| json!({"name": p, "path": kept.join(p)}))
            .collect(),
        store: kept.join(folder),
        kept: listed.lines().filter_map(rel).collect(),
    })
}

fn publish(
    r: &dyn Runner,
    wt: &str,
    (n, branch, fc): (u64, &str, &crate::config::Fleet),
    head: &str,
    (dir, role): (&str, &str),
) -> Result<Option<Moved>> {
    let git = |a: &[&str]| ok(r, "git", &[&["-C", wt], a].concat()).map(|o| o.trim().to_string());
    let readme = format!("{dir}/README.md");
    let entries = renders_at(&git, head, dir, &readme, role)?;
    if entries.is_empty() {
        return Ok(None);
    }
    let folder = renders_folder(n, dir);
    let rel = |p: &str| p.strip_prefix(dir).unwrap_or(p).trim_start_matches('/').to_string();
    let moved: Vec<Entry> = (entries.iter())
        .map(|(mode, blob, p)| (mode.clone(), blob.clone(), format!("{folder}/{}", rel(p))))
        .collect();
    let sha = land(
        r,
        wt,
        (&folder, &moved),
        &format!("design: renders of #{n} at {head:.7}"),
    )?;
    let rm: Vec<&str> = entries.iter().map(|e| e.2.as_str()).collect();
    git(&[&["rm", "-q", "--"][..], &rm].concat())?;
    let link = crate::links::folder(fc, n, &sha, &folder);
    let path = Path::new(wt).join(&readme);
    std::fs::create_dir_all(Path::new(wt).join(dir))?;
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let own = text.split("## Renders\n").next().unwrap_or_default().trim_end();
    std::fs::write(&path, format!("{own}\n\n## Renders\n\n{}\n", link.text()).trim_start())?;
    git(&["add", "--", &readme])?;
    let msg = format!("{}{sha:.7}", moved_subject(n));
    git(&["commit", "-q", "-m", &msg])?;
    git(&["push", "-q", "origin", &format!("HEAD:refs/heads/{branch}")])?;
    let head = git(&["rev-parse", "HEAD"])?;
    Ok(Some(Moved { folder, sha, head }))
}

type Git<'a> = dyn Fn(&[&str]) -> Result<String> + 'a;

fn renders_folder(n: u64, dir: &str) -> String {
    let slug = dir.rsplit('/').next().unwrap_or(dir);
    if slug.starts_with(&format!("{n}-")) {
        slug.to_string()
    } else {
        format!("{n}-{slug}")
    }
}

fn moved_subject(n: u64) -> String {
    format!("design: #{n}'s renders moved to `{BRANCH}` at ")
}

fn moved_at(git: &Git, n: u64, head: &str, turned: &[&str]) -> Option<(String, String)> {
    let said = git(&["log", "-1", "--format=%P %s", head]).ok()?;
    let (parent, subject) = said.split_once(' ')?;
    let short = subject.strip_prefix(&moved_subject(n))?;
    let sha = git(&["rev-parse", "--verify", "-q", &format!("{short}^{{commit}}")]).ok()?;
    turned.contains(&parent).then(|| (parent.to_string(), sha))
}

/// The pushed `turn done` of `s`'s design or architect lane that no `design-review` handed off yet: drive's hand-off is due, never a respawn.
pub fn pending<'a>(ev: &'a [Event], s: &IssueState) -> Option<&'a Event> {
    let sp = s
        .lane
        .as_deref()
        .filter(|_| matches!(s.state.as_str(), "design" | "design-review"))
        .and_then(|l| last_spawn(ev, l))?;
    let (f, n) = (s.fleet.as_str(), s.issue);
    let t = ev
        .iter()
        .rfind(|e| e.is("turn-end", f, n) && e.seq > sp.seq && e.str("role") == sp.str("role"))?;
    let handed = ev.iter().any(|e| e.is("design-review", f, n) && e.seq > t.seq);
    let pushed = t.data.get("pushed") == Some(&Value::Bool(true));
    (t.str("state") == Some("done") && pushed && !handed).then_some(t)
}

pub(crate) const HANDOFF: &str = "design hand-off";
pub(crate) const HANDOFF_FAILED: &str = "HANDOFF_FAILED";

/// A `drover waiting` row of `s` from its who, what, since and next command.
pub type Row<'a> = dyn Fn(&'static str, &str, u64, Option<String>) -> crate::waiting::Waiting + 'a;

/// A `drover <verb> <fleet> <issue><tail>` next command of a row.
pub type Cmd<'a> = dyn Fn(&str, &str) -> Option<String> + 'a;

/// A row builder and its next command, as `drover waiting` passes them.
pub type Rows<'a> = (&'a Row<'a>, &'a Cmd<'a>);

/// The design-stage row of `s` while drive hands off its pending `turn done`: no agent and no spawn.
pub fn stage(all: &[Event], s: &IssueState, w: &Row) -> Option<crate::waiting::Waiting> {
    let sha = pending(all, s)?.str("sha").unwrap_or_default();
    let held = |e: &&Event| e.is("design-held", &s.fleet, s.issue) && e.str("sha") == Some(sha);
    Some(match all.iter().rfind(held).and_then(|e| e.str("dirt")) {
        Some(dirt) => w("none", &format!("{HANDOFF} held: dirty {dirt}"), s.last_ts, None),
        None => w("drive", &format!("{HANDOFF} of {sha:.7}"), s.last_ts, None),
    })
}

pub(crate) fn failed<'a>(all: &'a [Event], s: &IssueState) -> Option<&'a str> {
    let t = pending(all, s)?;
    let held =
        |e: &&Event| e.is("row-held", &s.fleet, s.issue) && e.seq > t.seq && e.str("code") == Some(HANDOFF_FAILED);
    all.iter().rfind(held)?.str("why")
}

fn log_held(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    (ev, sp): (&[Event], &Event),
    (f, n, wt): (&str, u64, &str),
    (head, why): (&str, String),
) -> Result<()> {
    if ev
        .iter()
        .any(|e| e.is("design-held", f, n) && e.str("sha") == Some(head))
    {
        return Ok(());
    }
    let st = crate::spawn::status(r, wt).unwrap_or_default();
    let paths = crate::spawn::changed(&st);
    let dirt = if paths.is_empty() { why } else { paths.join(" ") };
    let d = json!({"sha": head, "agent": sp.str("agent"), "paths": paths, "dirt": dirt});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, f, Some(n), "design-held", d).passive(),
    )
}

/// Whether `head`, `role`'s `turn done` head, is its branch's head on origin as its worktree last pushed it and carries its stage's files: a finished turn drive hands off.
pub fn pushed(ctx: &Ctx, cfg: &Config, r: &dyn Runner, (f, n): (&str, u64), role: &str, head: &str) -> Result<bool> {
    let ev = working(&ctx.state)?;
    let sp = ev.iter().rfind(|e| e.is("spawn", f, n) && e.str("role") == Some(role));
    let (Some(wt), Some(b)) = (sp.and_then(|e| e.str("worktree")), sp.and_then(|e| e.str("branch"))) else {
        return Ok(false);
    };
    let tracked = format!("refs/remotes/origin/{b}");
    let at = ok(r, "git", &["-C", wt, "rev-parse", "--verify", "-q", &tracked]);
    if !at.is_ok_and(|a| a.trim() == head) {
        return Ok(false);
    }
    let st = stage_files(ctx, cfg, r, &ev, (f, n, role), wt, (head, head))?;
    Ok(st.is_ok_and(|st| !st.names.is_empty()))
}

fn renders_at(git: &Git, head: &str, dir: &str, readme: &str, role: &str) -> Result<Vec<Entry>> {
    let listed = git(&["ls-tree", "-r", head, "--", &format!("{dir}/")])?;
    Ok((listed.lines())
        .filter_map(|l| {
            let (meta, path) = l.split_once('\t')?;
            let mut m = meta.split_whitespace();
            Some((m.next()?.to_string(), m.nth(1)?.to_string(), path.to_string()))
        })
        .filter(|e| e.2 != readme && !hidden(&e.2, dir) && (role != "architect" || image(&e.2)))
        .collect())
}

type Entry = (String, String, String);

fn land(r: &dyn Runner, wt: &str, (folder, moved): (&str, &[Entry]), msg: &str) -> Result<String> {
    let git = |a: &[&str]| ok(r, "git", &[&["-C", wt], a].concat()).map(|o| o.trim().to_string());
    let remote = format!("refs/remotes/origin/{BRANCH}");
    let mut why = String::new();
    for _ in 0..TRIES {
        let base = git(&["rev-parse", "--verify", "-q", &remote])
            .ok()
            .filter(|b| !b.is_empty());
        let c = commit(r, wt, base.as_deref(), moved, msg)?;
        if let Some(lost) = lost(&git, &c, folder, moved)? {
            why = format!("renders commit {c:.7} lacks {lost}");
            continue;
        }
        if git(&["push", "-q", "origin", &format!("{c}:refs/heads/{BRANCH}")]).is_ok() {
            return Ok(c);
        }
        why = format!("`{BRANCH}` moved on the push");
        git(&["fetch", "-q", "origin", &format!("+refs/heads/{BRANCH}:{remote}")])?;
    }
    anyhow::bail!("{folder}/ not landed on `{BRANCH}` in {TRIES} tries, renders kept on the issue branch: {why}")
}

fn lost(git: &Git, c: &str, folder: &str, moved: &[Entry]) -> Result<Option<String>> {
    let listed = git(&["ls-tree", "-r", "-z", c, "--", &format!("{folder}/")])?;
    let has: std::collections::HashSet<&str> = listed.split('\0').collect();
    Ok((moved.iter())
        .find(|(mode, blob, p)| !has.contains(format!("{mode} blob {blob}\t{p}").as_str()))
        .map(|e| e.2.clone()))
}

fn commit(r: &dyn Runner, wt: &str, base: Option<&str>, moved: &[Entry], msg: &str) -> Result<String> {
    let gd = ok(r, "git", &["-C", wt, "rev-parse", "--absolute-git-dir"])?;
    let index = Path::new(gd.trim()).join("drover-renders.index");
    let env = format!("GIT_INDEX_FILE={}", index.display());
    let git = |a: &[&str]| {
        ok(
            r,
            "env",
            &[&[env.as_str(), "GIT_NO_REPLACE_OBJECTS=1", "git", "-C", wt], a].concat(),
        )
        .map(|o| o.trim().to_string())
    };
    let infos: Vec<String> = (moved.iter())
        .map(|(mode, blob, p)| format!("{mode},{blob},{p}"))
        .collect();
    let build = || -> Result<String> {
        git(&base.map_or(["read-tree", "--empty"], |b| ["read-tree", b]))?;
        let mut a = vec!["update-index", "--add"];
        a.extend(infos.iter().flat_map(|i| ["--cacheinfo", i.as_str()]));
        git(&a)?;
        let tree = git(&["write-tree"])?;
        let mut c = vec!["commit-tree", tree.as_str(), "-m", msg];
        c.extend(base.iter().flat_map(|b| ["-p", *b]));
        git(&c)
    };
    let made = build();
    std::fs::remove_file(&index).ok();
    made
}

fn image(p: &str) -> bool {
    let p = p.to_ascii_lowercase();
    [".png", ".gif", ".mp4", ".jpg", ".jpeg", ".svg", ".webp"]
        .iter()
        .any(|x| p.ends_with(x))
}

fn hidden(p: &str, dir: &str) -> bool {
    let rel = p.strip_prefix(dir).unwrap_or(p);
    rel.split('/').any(|c| c.starts_with('.'))
}

fn shown_first<'a>(paths: impl Iterator<Item = &'a str>, dir: &str) -> Vec<&'a str> {
    let mut out: Vec<&str> = paths.filter(|p| image(p) && !hidden(p, dir)).collect();
    out.sort_by_key(|p| (!p.to_ascii_lowercase().ends_with(".png"), *p));
    out
}

/// The approved ADR and mockups of `fleet` #`n` as brief lines for a lane of `role` in `family`.
pub fn approved(ev: &[Event], (f, n): (&str, u64), (role, family): (&str, &str)) -> Vec<String> {
    let last = |arch: bool| {
        ev.iter()
            .rfind(|e| e.is("design-approved", f, n) && (e.str("role") == Some("architect")) == arch)
    };
    let adr = last(true)
        .and_then(|e| e.str("adr"))
        .filter(|_| family != "architect")
        .map(|a| match family {
            "rev" => format!("Architecture: the owner approved the ADR in `{a}/`; check the diff against it."),
            _ => format!("Architecture: the owner approved the ADR in `{a}/` on this branch; build to it, and add any `.drover/arch.toml` lines it ends with in this PR."),
        });
    let mockups = last(false)
        .and_then(|e| Some((e.str("design_folder")?, e.str("design_sha")?)))
        .filter(|_| !matches!(family, "design" | "architect"))
        .map(|(folder, sha)| {
            let at = format!(
                "the owner-approved mockups in `{folder}/` on the `{BRANCH}` branch at `{sha}` (`git fetch origin {BRANCH}`, then `git show {sha}:{folder}/<file>`)"
            );
            match (role, family) {
                ("verify", _) => format!("Mockups: compare the app against {at}."),
                (_, "rev") => format!("Mockups: read {at} and check the diff against them."),
                _ => format!("Mockups: build to {at}; never copy their renders into the tree."),
            }
        });
    adr.into_iter().chain(mockups).collect()
}

fn back(
    ctx: &Ctx,
    r: &dyn Runner,
    out: &mut dyn Write,
    (f, n): (&str, u64),
    sp: &Event,
    (count, lines): (usize, &str),
) -> Result<()> {
    let agent = sp.str("agent").unwrap_or_default();
    let msg = format!(
        "`blocks check` found {count} new finding(s) on your design screens; fix them, put the result in the README, push and end your turn:\n{lines}"
    );
    let sent = crate::term::awake(ctx, r, agent).and_then(|()| crate::term::prompt(r, agent, &msg));
    let how = sent.map_or_else(|e| format!("not sent: {e:#}"), |_| format!("sent to {agent}"));
    Ok(writeln!(
        out,
        "{f} #{n} design blocks check: {count} new finding(s), {how}"
    )?)
}

fn folder(name: &str, dirs: &[String]) -> String {
    let under = dirs
        .iter()
        .find_map(|d| Some((d, name.strip_prefix(d.as_str())?.strip_prefix('/')?)));
    match under {
        Some((d, rest)) => match rest.split_once('/') {
            Some((slug, _)) => format!("{d}/{slug}"),
            None => d.clone(),
        },
        None => name.rsplit_once('/').map_or("", |p| p.0).to_string(),
    }
}

fn section(md: &str, name: &str) -> Option<String> {
    let level = |l: &str| l.len() - l.trim_start_matches('#').len();
    let lines: Vec<&str> = md.lines().collect();
    let at = lines
        .iter()
        .position(|l| level(l) > 0 && l.trim_start_matches('#').trim().eq_ignore_ascii_case(name))?;
    let top = level(lines.get(at)?);
    let body: Vec<&str> = (lines.get(at + 1..).unwrap_or_default().iter())
        .take_while(|l| !(1..=top).contains(&level(l)))
        .copied()
        .collect();
    Some(body.join("\n").trim().to_string()).filter(|b| !b.is_empty())
}

fn summary(r: &dyn Runner, wt: &str, head: &str, dir: &str) -> Option<String> {
    let show = |f: &str| ok(r, "git", &["-C", wt, "show", &format!("{head}:{dir}/{f}")]).unwrap_or_default();
    let adr = show("adr.md");
    let own = section(&show("README.md"), "Summary").or_else(|| section(&adr, "Summary"));
    let text = own.or_else(|| {
        let open = section(&adr, "Open questions").unwrap_or_else(|| "none".into());
        Some(format!(
            "Decision: {}\nOpen questions: {open}",
            section(&adr, "Decision")?
        ))
    })?;
    let mut out = String::new();
    for l in text.lines() {
        if out.chars().count() + l.chars().count() > 600 {
            let cut: String = l.chars().take(600_usize.saturating_sub(out.chars().count())).collect();
            return Some(format!("{out}{}…", if out.is_empty() { cut } else { String::new() }));
        }
        out = format!("{out}{l}\n");
    }
    Some(out.trim_end().to_string())
}

/// `choice` on design or architect ask `ask` is an approval: `approve`, `approved` or `ok`, with at most one `#N` naming the ask's issue.
pub fn is_approval(ask: &Event, choice: &str) -> bool {
    let words: Vec<String> = (choice.split_whitespace())
        .map(|w| w.trim_end_matches(['.', '!']).to_lowercase())
        .collect();
    let (tags, rest): (Vec<_>, Vec<_>) = words.iter().partition(|w| w.starts_with('#'));
    let own = tags.iter().all(|t| t[1..].parse().ok() == ask.issue) && tags.len() <= 1;
    is_ask(ask) && own && matches!(rest[..], [w] if ["approve", "approved", "ok"].contains(&w.as_str()))
}

/// The owner's answer `text` to design ask `ask`: approve, reject, or (anything else) revise with it as the note. Approve and reject end the design lane (its pane closes); reject pushes one commit back to the pre-design tree.
pub fn decide(ctx: &Ctx, cfg: &Config, r: &dyn Runner, ask: &Event, text: &str, by: &str) -> Result<()> {
    let (f, n) = (ask.fleet.as_str(), ask.issue.context("a design ask names its issue")?);
    let ev = working(&ctx.state)?;
    let review = ev.iter().rfind(|e| e.is("design-review", f, n));
    let sp = review.and_then(|e| last_spawn(&ev, e.str("agent")?));
    let (kind, mut d) = match text {
        "approve" => ("design-approved", json!({})),
        "reject" => ("design-rejected", json!({})),
        t => (
            "design-revise",
            json!({"note": t.trim_start_matches("revise").trim_start_matches(':').trim()}),
        ),
    };
    if let Some((agent, pane)) = sp
        .and_then(|e| Some((e.str("agent")?, e.str("pane")?)))
        .filter(|_| kind != "design-revise")
    {
        crate::term::close(ctx, r, pane).ok();
        let c = json!({"agent": agent, "pane": pane, "reason": kind});
        emit(&ctx.state, cfg, Event::new(ctx.now, f, Some(n), "lane-closed", c))?;
    }
    if kind == "design-rejected" {
        let at = |k| sp.and_then(|e| e.str(k)).context("no design lane to revert");
        let pre = review.and_then(|e| e.str("pre")).context("no pre-design head")?;
        let (wt, branch) = (at("worktree")?, at("branch")?);
        let git = |a: &[&str]| ok(r, "git", &[&["-C", wt], a].concat()).map(|o| o.trim().to_string());
        let tree = git(&["rev-parse", &format!("{pre}^{{tree}}")])?;
        let msg = format!("design: revert the rejected design of #{n} (back to {pre:.7})");
        let c = git(&["commit-tree", &tree, "-p", "HEAD", "-m", &msg])?;
        git(&["reset", "--hard", &c])?;
        git(&["push", "origin", &format!("{c}:refs/heads/{branch}")])?;
        d.put("pre", json!(pre)).put("sha", json!(c));
    }
    d.put("id", ask.val("id").clone()).put("by", json!(by));
    let of = |k| review.map_or(Value::Null, |e| e.val(k).clone());
    d.put("role", ask.val("role").clone()).put("adr", of("adr"));
    d.put("design_folder", of("design_folder"))
        .put("design_sha", of("design_sha"));
    emit(&ctx.state, cfg, Event::new(ctx.now, f, Some(n), kind, d))?;
    let (action, role) = match kind {
        "design-approved" => ("approve", cfg.fleet(f)?.flow().start()),
        "design-revise" => ("revise", ask.str("role").unwrap_or("design")),
        _ => return Ok(()),
    };
    crate::pending::record(ctx, (f, n), action, role, None)
}

/// A recipe tool tag the main host lacks ends the design lane's turn `blocked`, naming it, before anything is drawn.
pub fn tools(ctx: &Ctx, cfg: &Config, r: &dyn Runner, (f, n, agent): (&str, u64, &str), rc: &Recipe) -> Result<()> {
    if rc.tools.is_empty() {
        return Ok(());
    }
    let mut have = crate::hosts::probe(r).unwrap_or_default();
    have.extend(cfg.main().into_iter().flat_map(|h| h.1.tags.clone()));
    let lacks: Vec<&str> = rc
        .tools
        .iter()
        .filter(|t| !have.contains(t))
        .map(String::as_str)
        .collect();
    if lacks.is_empty() {
        return Ok(());
    }
    let why = format!(
        "missing tool {}: the design recipe ({RECIPE}) needs it on the main host; install it, then spawn the design lane again",
        lacks.join(", ")
    );
    let d = json!({"state": "blocked", "why": why, "role": "design", "agent": agent});
    emit(&ctx.state, cfg, Event::new(ctx.now, f, Some(n), "turn-end", d))?;
    let d = json!({"code": "LANE_BLOCKED", "reason": format!("lane blocked: {why}"), "agent": agent});
    emit(&ctx.state, cfg, Event::new(ctx.now, f, Some(n), "needs-human", d))?;
    crate::gate::refused("MISSING_TOOL", why)
}

pub(crate) const OFF_QUEUE: &str = "held until queued again";

/// `s` with its architect and design stages approved and no impl started since: `design approved · impl waits on <CODE>: <detail>`, drive's last refused start since the approval, or `held until queued again` off the queue.
pub fn impl_held(all: &[Event], s: &IssueState) -> Option<String> {
    let since = unbuilt(all, s)?;
    if !crate::queue::replay_arc(all, &s.fleet)
        .iter()
        .any(|i| i.issue == s.issue)
    {
        return Some(format!(
            "{OFF_QUEUE}: design approved but off the queue; `drover queue {} add {}` starts its impl",
            s.fleet, s.issue
        ));
    }
    if crate::queue::wants_design(all, &s.fleet, s.issue).is_some() {
        return None;
    }
    let tried = |e: &&&Event| e.kind == "driven" && e.str("step") == Some("start") && e.str("code").is_some();
    let Some(e) = since.iter().rfind(tried) else {
        return Some(crate::promise::Say::Starts("design approved · impl".into()).line());
    };
    let code = e.str("code").unwrap_or_default();
    let why = crate::drive::words(Some(code), "start", e.str("result").unwrap_or_default());
    Some(format!("design approved · impl waits on {code}: {why}"))
}

fn unbuilt<'a>(all: &'a [Event], s: &IssueState) -> Option<Vec<&'a Event>> {
    if !matches!(s.state.as_str(), "queued" | "design") || !events::has_any_kind(all, &["design-approved"]) {
        return None;
    }
    let mut mine = events::of_issue(all, &s.fleet, s.issue);
    let at = mine.iter().rposition(|e| e.kind == "design-approved")?;
    let since = mine.split_off(at);
    let built = |e: &&Event| e.kind == "spawn" && !events::design(e);
    (!since.iter().any(built)).then_some(since)
}

/// `queue rm` of an issue whose approved design or architect stage waits on its impl start is refused `APPROVED_UNSTARTED`: it keeps its queue place until impl starts or it is closed.
pub fn keeps_place(ctx: &Ctx, fleet: &str, n: u64) -> Result<()> {
    let all = working(&ctx.state)?;
    let Some(s) = events::fold(&all).remove(&(fleet.to_string(), n)) else {
        return Ok(());
    };
    if unbuilt(&all, &s).is_none() || crate::queue::wants_design(&all, fleet, n).is_some() {
        return Ok(());
    }
    crate::gate::refused(
        "APPROVED_UNSTARTED",
        format!(
            "#{n}'s design is approved and its impl has not started: it keeps its queue place until impl starts; \
             close the issue (`drover issue close {fleet} {n}`) to drop it, or hold it with `drover queue {fleet} block --on <issue> {n}`"
        ),
    )
}

pub(crate) fn held_row(log: &crate::waiting::Log, s: &IssueState) -> Option<crate::waiting::Waiting> {
    let what = impl_held(log.all, s).filter(|_| log.blockers(&s.fleet, s.issue).is_empty())?;
    Some(crate::waiting::Waiting {
        fleet: s.fleet.clone(),
        issue: s.issue,
        lane: s.lane.clone().unwrap_or_default(),
        who: "drive",
        what,
        since: s.last_ts,
        next_cmd: None,
        promise: None,
    })
}

impl IssueState {
    /// In its design or architect stage, not yet approved, with no pushed `turn done` waiting on drive's hand-off.
    pub fn staged(&self, all: &[Event]) -> bool {
        self.state == "design" && impl_held(all, self).is_none() && pending(all, self).is_none()
    }
}

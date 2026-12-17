use super::area::{Area, Built, Req};
use super::parts::{link, rows_list, section, since, Res};
use crate::api::{IssueNote, IssueSheet, PrCheck, PrCommit, PrSheet, PrShot, PrStatus};
use crate::config::{Fleet, TrackerKind};
use crate::events::Json;
use crate::forge::{checks, local::LocalForge};
use crate::links::Link;
use crate::serve::kit::{label, plain, sheet, text, titled, url, Kind};
use crate::serve::{form, Config, Ctx, Event, Server};
use blocks_core as k;
use k::{Tap, Tone};
use std::path::{Component, Path, PathBuf};

pub(super) const AREA: Area = Area {
    screen,
    action: |_, _| None,
    owner: &[],
};

pub(in crate::serve) fn tap(l: &Link) -> Tap {
    match l {
        Link::Sheet { path, .. } => sheet(path.as_str()),
        Link::Url(u) => url(u.as_str()),
    }
}

pub(super) fn at<'p>(path: &'p str, prefix: &str) -> Option<(&'p str, u64)> {
    let (f, n) = path.strip_prefix(prefix)?.split_once('/')?;
    Some((f, n.parse().ok()?))
}

fn screen(s: &Server<'_>, ctx: &Ctx, r: &Req<'_>) -> Option<Built> {
    let cfg = Config::kept(ctx).ok()?;
    let fleet = |p| at(r.path, p).and_then(|(f, n)| Some((cfg.fleet.get(f)?, n)));
    let b = if let Some((f, n)) = fleet("/screens/prs/") {
        pr_sheet(&s.pr_sheet(ctx, f, n)?, f.repo_name())
    } else if let Some((f, n)) = fleet("/screens/designs/") {
        let (sha, dir) = (r.q.get("sha").map(String::as_str), r.q.get("dir")?);
        if super::designs::is_folder(dir) {
            s.design_sheet(ctx, f, sha, dir)?
        } else {
            s.folder_sheet(ctx, f, n, sha?, dir)?
        }
    } else {
        return None;
    };
    Some(Built::Block(b))
}

pub(in crate::serve) fn issue_data(ctx: &Ctx, f: &Fleet, n: u64) -> Option<IssueSheet> {
    if f.tracker != TrackerKind::Local {
        return None;
    }
    let t = crate::tracker::local::LocalTracker::new(ctx, &f.name, f.issue_start.unwrap_or(1));
    let i = t.get(n).ok()??;
    let note = |c: crate::tracker::local::Comment| IssueNote {
        author: c.author,
        at: c.at,
        body: c.body,
    };
    Some(IssueSheet {
        fleet: f.name.clone(),
        issue: n,
        title: i.title,
        state: i.state,
        labels: i.labels,
        body: i.body,
        comments: t.comments(n).unwrap_or_default().into_iter().map(note).collect(),
    })
}

fn closed<'a>(s: &'a str, tag: &str) -> Option<(&'a str, &'a str)> {
    s.match_indices("</").find_map(|(i, _)| {
        let after = s.get(i + 2..)?.strip_prefix(tag)?.strip_prefix('>')?;
        Some((s.get(..i)?, after))
    })
}

pub(super) fn markdown(id: &str, body: &str) -> Vec<k::Block> {
    let Some((before, rest)) = body.split_once("<details>") else {
        return vec![text(id, body.trim())];
    };
    let (summary, inner) = closed(rest, "summary").map_or(("Earlier text", rest), |(s, i)| {
        (s.trim().trim_start_matches("<summary>").trim(), i)
    });
    let (inner, after) = closed(inner, "details").unwrap_or((inner, ""));
    let folded = k::Card::new()
        .id(format!("{id}-folded"))
        .fold(k::Fold {
            line: summary.into(),
            main: None,
        })
        .blocks(vec![text(format!("{id}-old"), inner.trim())]);
    let mut out = vec![text(id, before.trim()), folded.block()];
    if !after.trim().is_empty() {
        out.push(text(format!("{id}-after"), after.trim()));
    }
    out
}

pub(super) fn issue_sheet(i: &IssueSheet, repo: &str, row: Option<k::Block>, tags: Vec<k::Act>) -> k::Block {
    let mut head = vec![titled("state", "state").badge(label(
        i.state.to_lowercase(),
        if i.state == "OPEN" { Tone::Ok } else { Tone::Mute },
    ))];
    if !i.labels.is_empty() {
        head.push(titled("labels", "labels").subtitle(plain(i.labels.join(", "))));
    }
    let tag = |(j, a): (usize, k::Act)| {
        a.tap.map_or_else(
            || titled(format!("tag-{j}"), a.label.as_str()),
            |t| link(&format!("tag-{j}"), &a.label, t),
        )
    };
    head.extend(tags.into_iter().enumerate().map(tag));
    let mut blocks = vec![rows_list("issue-head", head.into_iter().map(Kind::block).collect())];
    blocks.push(section("spec", "spec", markdown("spec-body", &i.body)));
    if !i.comments.is_empty() {
        let note = |(j, c): (usize, &IssueNote)| {
            let mut b = vec![titled(format!("c-{j}"), c.author.as_str()).value(since(c.at)).block()];
            b.extend(markdown(&format!("c-{j}-body"), &c.body));
            b
        };
        let all = i.comments.iter().enumerate().flat_map(note).collect();
        blocks.push(section("comments", "comments", all));
    }
    if let Some(k::Block::Sheet(m)) = row {
        blocks.extend(m.blocks);
    }
    k::Modal::new(format!("{repo}#{} {}", i.issue, i.title).trim_end(), blocks)
        .id(format!("issues-{}-{}", i.fleet, i.issue))
        .cancel("Done")
        .block()
}

impl Server<'_> {
    pub(in crate::serve) fn pr_sheet(&self, ctx: &Ctx, f: &Fleet, n: u64) -> Option<PrSheet> {
        let dir = f.forge_dir()?;
        let forge = LocalForge::new(ctx, &self.r, f);
        let p = forge.get(n).ok()??;
        let sha = p.head_sha.clone();
        let ev = p.issue.map_or_else(Vec::new, |i| {
            crate::events::issue(&ctx.state, (&f.name, i), &["spawn", "verdict"]).unwrap_or_default()
        });
        let verdict = |ctx_name: &str| {
            let stage = ctx_name.strip_prefix("drover/")?;
            let stage = if stage == "review" { "rev" } else { stage };
            let of = |e: &&Event| e.str("sha") == Some(sha.as_str()) && e.str("stage").unwrap_or("rev") == stage;
            ev.iter().filter(|e| e.kind == "verdict").rfind(of)
        };
        let shots = |e: &Event| p.issue.map_or_else(Vec::new, |i| listed(&ev, (&f.name, i), &sha, e));
        let status = |s: serde_json::Value| {
            let c = s.at("context").as_str().unwrap_or_default().to_string();
            let v = verdict(&c);
            PrStatus {
                shots: v.map_or_else(Vec::new, shots),
                verdict: v.and_then(|e| e.str("body")).map(String::from),
                state: s.at("state").as_str().unwrap_or_default().to_lowercase(),
                text: s.at("description").as_str().unwrap_or_default().into(),
                context: c,
            }
        };
        let range = format!("{}..{sha}", p.base);
        let commits = crate::forge::git::commits(&self.r, &dir, &range).unwrap_or_default();
        Some(PrSheet {
            files: crate::serve::diff::pr(ctx, &self.r, f, &p.base, &sha),
            fleet: f.name.clone(),
            pr: n,
            issue: p.issue,
            title: p.title,
            state: p.state,
            base: p.base,
            head: p.branch,
            checks: checks::get(ctx, &f.name, &sha)
                .ok()
                .flatten()
                .map(|c| check(&f.name, c))
                .into_iter()
                .collect(),
            statuses: forge
                .statuses(&sha)
                .unwrap_or_default()
                .into_iter()
                .map(status)
                .collect(),
            commits: (commits.into_iter())
                .map(|c| PrCommit {
                    sha: c.oid.as_str().into(),
                    subject: c.subject,
                })
                .collect(),
            body: p.body,
            sha,
        })
    }

    fn folder_sheet(&self, ctx: &Ctx, f: &Fleet, n: u64, sha: &str, dir: &str) -> Option<k::Block> {
        let dir = dir.trim_end_matches('/');
        if !sha.chars().all(|c| c.is_ascii_hexdigit())
            || dir.starts_with('-')
            || dir.is_empty()
            || dir.split('/').any(|c| c == "..")
        {
            return None;
        }
        let repo = f.forge_dir()?.to_string_lossy().into_owned();
        let git = |a: &[&str]| crate::runner::ok(&self.r, "git", &[&["-C", repo.as_str()], a].concat()).ok();
        let names = git(&["ls-tree", "-r", "--name-only", sha, "--", &format!("{dir}/")]).unwrap_or_default();
        let readme = format!("{dir}/README.md");
        let mut md: Vec<&str> = (names.lines())
            .filter(|p| p.to_ascii_lowercase().ends_with(".md"))
            .collect();
        md.sort_by_key(|p| *p != readme);
        let mut blocks: Vec<k::Block> = (md.iter().enumerate())
            .map(|(i, p)| {
                let body = git(&["show", &format!("{sha}:{p}")]).unwrap_or_default();
                section(&format!("md-{i}"), p, markdown(&format!("md-{i}-body"), &body))
            })
            .collect();
        if blocks.is_empty() {
            blocks.push(text("md-none", format!("No `.md` in `{dir}/` at {sha:.7} read yet.")));
        }
        let ev = crate::events::issue(&ctx.state, (&f.name, n), &["needs-decision"]).unwrap_or_default();
        if let Some(a) = ev.iter().rfind(|e| crate::design::is_ask(e)) {
            let (id, base) = (a.str("id").unwrap_or_default(), crate::serve::design::base(a));
            let items: Vec<k::Image> = (0..)
                .zip(crate::serve::chat::files_of(a))
                .map(|(i, x)| k::Image {
                    src: crate::serve::design::src(base.as_deref(), x.at("name").as_str().unwrap_or_default())
                        .unwrap_or_else(|| format!("/design/{}/{n}/{i}/{id}", f.name)),
                    alt: x.at("name").as_str().map(String::from),
                    caption: None,
                    badge: None,
                })
                .collect();
            if !items.is_empty() {
                blocks.push(section(
                    "pngs",
                    "renders",
                    vec![k::Images::new(items).id("png-list").block()],
                ));
            }
        }
        Some(
            k::Modal::new(format!("#{n} {dir}/ at {sha:.7}"), blocks)
                .id(format!("designs-{}-{n}", f.name))
                .cancel("Done")
                .block(),
        )
    }

    pub(in crate::serve) fn shot(&self, ctx: &Ctx, at: &str) -> Res {
        let mut it = at.splitn(4, '/');
        let (f, n, i, sha) = (
            it.next().unwrap_or_default(),
            it.next().unwrap_or_default(),
            it.next().unwrap_or_default(),
            it.next().filter(|s| !s.is_empty()),
        );
        let f = form(&format!("f={f}")).remove("f").unwrap_or_default();
        let ev = |n| crate::events::issue(&ctx.state, (&f, n), &["spawn", "verdict"]).unwrap_or_default();
        let shots = n
            .parse()
            .map(|n| crate::verify::served(&ev(n), (f.as_str(), n), sha))
            .unwrap_or_default();
        let at = i.parse().ok().and_then(|i: usize| shots.into_iter().nth(i));
        self.round_file(
            sha,
            at.map(|(_, p)| p.display().to_string()).as_deref(),
            "no such screenshot\n",
        )
    }
}

fn listed(ev: &[Event], (fleet, n): (&str, u64), sha: &str, e: &Event) -> Vec<PrShot> {
    let served = crate::verify::served(ev, (fleet, n), Some(sha));
    let src = |name: &str| {
        let i = served.iter().position(|(s, _)| s == name)?;
        Some(format!("/shot/{fleet}/{n}/{i}/{sha}"))
    };
    let verify = e.str("stage") == Some("verify");
    let names = e.val("files").as_array().filter(|_| verify).into_iter().flatten();
    names
        .filter_map(|v| v.at("name").as_str())
        .map(|name| PrShot {
            src: src(name),
            name: name.into(),
        })
        .collect()
}

const LOG: &str = "log.txt";

fn check(fleet: &str, c: checks::Check) -> PrCheck {
    let at = format!("/check/{fleet}/{}", c.head_sha);
    let kept = Path::new(&c.log_path).with_extension("files");
    let mut files = vec![];
    kept_files(&kept, &kept, &mut files);
    files.sort();
    PrCheck {
        secs: c.started_at.zip(c.finished_at).map(|(s, e)| e.saturating_sub(s)),
        tail: checks::tail(&c.log_path).unwrap_or_default(),
        log: format!("{at}/{LOG}"),
        files: files.into_iter().map(|p| format!("{at}/{p}")).collect(),
        name: c.name,
        state: c.state,
    }
}

fn kept_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            kept_files(root, &p, out);
        } else if let Ok(rel) = p.strip_prefix(root) {
            out.push(rel.to_string_lossy().into_owned());
        }
    }
}

pub(in crate::serve) fn check_file(ctx: &Ctx, at: &str) -> Option<PathBuf> {
    if let Some(kept) = at.strip_prefix("kept/") {
        return super::kept_file(ctx, kept);
    }
    let mut it = at.splitn(3, '/');
    let (f, sha, rel) = (it.next()?, it.next()?, it.next()?);
    let c = checks::get(ctx, f, sha).ok()??;
    if rel == LOG {
        return Some(c.log_path.into());
    }
    let rel = Path::new(rel);
    let plain = rel.components().all(|c| matches!(c, Component::Normal(_)));
    plain.then(|| Path::new(&c.log_path).with_extension("files").join(rel))
}

fn image(p: &str) -> bool {
    let p = p.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp"]
        .iter()
        .any(|x| p.ends_with(x))
}

fn check_blocks(i: usize, c: &PrCheck) -> Vec<k::Block> {
    let tone = match c.state.as_str() {
        "success" | "reused" => Tone::Ok,
        "failure" | "error" => Tone::Bad,
        _ => Tone::Warn,
    };
    let secs = c.secs.map_or(String::new(), |s| format!("{}m{:02}s", s / 60, s % 60));
    let mut b = vec![titled(format!("check-{i}"), c.name.as_str())
        .badge(label(c.state.as_str(), tone))
        .value(secs)
        .block()];
    if !c.tail.is_empty() {
        b.push(text(format!("check-{i}-tail"), format!("```\n{}\n```", c.tail)));
    }
    let mut rows = vec![link(&format!("check-{i}-log"), "full log", url(c.log.as_str())).block()];
    let (pngs, rest): (Vec<&String>, Vec<&String>) = c.files.iter().partition(|f| image(f));
    let name = |f: &str| f.splitn(5, '/').nth(4).unwrap_or(f).to_string();
    rows.extend(
        (rest.iter().enumerate()).map(|(j, f)| link(&format!("check-{i}-f{j}"), &name(f), url(f.as_str())).block()),
    );
    b.push(rows_list(&format!("check-{i}-files"), rows));
    if !pngs.is_empty() {
        let items: Vec<k::Image> = (pngs.iter())
            .map(|f| k::Image {
                src: (*f).clone(),
                alt: Some(name(f)),
                caption: Some(name(f)),
                badge: None,
            })
            .collect();
        b.push(k::Images::new(items).id(format!("check-{i}-shots")).block());
    }
    b
}

fn status_blocks(statuses: &[PrStatus]) -> Vec<k::Block> {
    let mut b = vec![];
    for (i, s) in statuses.iter().enumerate() {
        let tone = match s.state.as_str() {
            "success" => Tone::Ok,
            "failure" | "error" => Tone::Bad,
            _ => Tone::Warn,
        };
        let row = titled(format!("status-{i}"), s.context.as_str()).badge(label(s.state.as_str(), tone));
        b.push(row.subtitle(plain(s.text.as_str())).block());
        if let Some(v) = &s.verdict {
            b.push(text(format!("status-{i}-verdict"), v.as_str()));
        }
        b.extend(shot_blocks(i, &s.shots));
    }
    b
}

fn shot_blocks(i: usize, shots: &[PrShot]) -> Vec<k::Block> {
    let (pngs, rest): (Vec<&PrShot>, Vec<&PrShot>) = shots.iter().partition(|s| s.src.is_some() && image(&s.name));
    let mut b = vec![];
    if !rest.is_empty() {
        let row = |(j, s): (usize, &&PrShot)| {
            let id = format!("status-{i}-f{j}");
            s.src.as_deref().map_or_else(
                || titled(id.as_str(), s.name.as_str()).subtitle(plain("gone")).block(),
                |src| link(&id, &s.name, url(src)).block(),
            )
        };
        b.push(rows_list(
            &format!("status-{i}-files"),
            rest.iter().enumerate().map(row).collect(),
        ));
    }
    if !pngs.is_empty() {
        let items: Vec<k::Image> = (pngs.iter())
            .filter_map(|s| {
                Some(k::Image {
                    src: s.src.clone()?,
                    alt: Some(s.name.clone()),
                    caption: Some(s.name.clone()),
                    badge: None,
                })
            })
            .collect();
        b.push(k::Images::new(items).id(format!("status-{i}-shots")).block());
    }
    b
}

pub(super) fn commit_path(fleet: &str, sha: &str) -> String {
    format!("/screens/desk/commit/{fleet}/{sha}")
}

pub(super) fn pr_sheet(p: &PrSheet, repo: &str) -> k::Block {
    let head = vec![
        titled("state", "state").badge(label(p.state.to_lowercase(), Tone::Mute)),
        titled("branches", format!("{} ← {}", p.base, p.head)).subtitle(plain(format!("head {:.7}", p.sha))),
    ];
    let mut blocks = vec![rows_list("pr-head", head.into_iter().map(Kind::block).collect())];
    blocks.push(section("body", "body", markdown("pr-body", &p.body)));
    for (i, c) in p.checks.iter().enumerate() {
        blocks.push(section(&format!("checks-{i}"), "checks", check_blocks(i, c)));
    }
    if !p.statuses.is_empty() {
        blocks.push(section("statuses", "verdicts", status_blocks(&p.statuses)));
    }
    if !p.commits.is_empty() {
        let row = |(i, c): (usize, &PrCommit)| {
            titled(format!("commit-{i}"), c.subject.as_str())
                .value(format!("{:.7}", c.sha))
                .tap(sheet(commit_path(&p.fleet, &c.sha)))
                .block()
        };
        let rows = p.commits.iter().enumerate().map(row).collect();
        blocks.push(section("commits", "commits", vec![rows_list("commit-list", rows)]));
    }
    blocks.push(section(
        "files",
        "files",
        crate::serve::diff::blocks(p.files.as_deref()),
    ));
    k::Modal::new(format!("{repo} PR #{} {}", p.pr, p.title).trim_end(), blocks)
        .id(format!("prs-{}-{}", p.fleet, p.pr))
        .cancel("Done")
        .block()
}

use super::area::{Answer, Area, Built, Call, Req};
use super::parts::{rows_list, section, since, tile, Q};
use super::{Kind, Reply};
use crate::api::{CodeBranch, CodeCommit, CodeEntry, CodeFile, CodeTree};
use crate::config::Fleet;
use crate::events::Json;
use crate::serve::kit::{fields, label, open, plain, sheet, text, titled};
use crate::serve::{Config, Ctx, Result, Server};
use anyhow::Context;
use blocks_core as k;
use read::TOO_BIG;
use serde_json::Value;

mod read;
pub(in crate::serve) use read::Miss;

pub(super) const AREA: Area = Area {
    screen,
    action,
    owner: &["code-ref", "code-line"],
};

const PATH: &str = "/screens/desk/code";

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => char::from(b).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect()
}

fn at(f: &str, rf: &str, path: &str) -> String {
    format!("{PATH}/{f}?ref={}&path={}", enc(rf), enc(path))
}

fn file_at(f: &str, rf: &str, path: &str) -> String {
    format!("{}&view=file", at(f, rf, path))
}

fn log_at(f: &str, rf: &str, path: &str) -> String {
    format!("{PATH}/{f}/log?ref={}&path={}", enc(rf), enc(path))
}

fn commit_at(f: &str, sha: &str) -> String {
    format!("{PATH}/{f}/commit/{sha}")
}

fn size(n: u64) -> String {
    let tenths = |unit: u64| format!("{}.{}", n / unit, n % unit * 10 / unit);
    match n {
        n if n >= 1 << 20 => format!("{} MB", tenths(1 << 20)),
        n if n >= 1 << 10 => format!("{} KB", tenths(1 << 10)),
        n => format!("{n} B"),
    }
}

fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn miss(id: &str, m: &Miss) -> k::Block {
    text(id, m.to_string())
}

fn screen(s: &Server<'_>, ctx: &Ctx, r: &Req<'_>) -> Option<Built> {
    let rest = r.path.strip_prefix(PATH)?;
    if !(rest.is_empty() || rest.starts_with('/')) {
        return None;
    }
    let cfg = Config::kept(ctx).ok()?;
    let mut parts = rest.trim_start_matches('/').splitn(3, '/');
    let f = match parts.next().filter(|n| !n.is_empty()) {
        Some(n) => cfg.fleet.get(n)?,
        None => cfg.fleet.values().next()?,
    };
    let q = |key: &str| r.q.get(key).map_or("", String::as_str);
    let rf = Some(q("ref")).filter(|x| !x.is_empty()).unwrap_or(&f.integration);
    let b = match (parts.next(), parts.next()) {
        (None, _) if q("view") == "file" => file(s, ctx, &cfg, f, (rf, q("path"), q("line"))),
        (None, _) => tree(s, f, rf, q("path")),
        (Some("log"), None) => log(s, f, rf, q("path"), q("skip").parse().unwrap_or_default()),
        (Some("branches"), None) => branches(s, ctx, f),
        (Some("commit"), Some(sha)) => commit_sheet(s, f, sha),
        _ => return None,
    };
    Some(Built::Block(b))
}

fn tabs(f: &str, tab: &str, rf: &str) -> k::Block {
    let link = |label: &str, href: String, id: &str| k::NavItem {
        label: label.into(),
        href: Some(href),
        current: Some(tab == id),
        ..k::NavItem::default()
    };
    let links = vec![
        link("Files", format!("#code/{f}?ref={}", enc(rf)), "files"),
        link("Log", format!("#code/{f}/log?ref={}", enc(rf)), "log"),
        link("Branches", format!("#code/{f}/branches"), "branches"),
    ];
    let group = k::NavGroup {
        title: None,
        links,
        wide: None,
    };
    k::Nav::new("code", vec![group])
        .id("tabs")
        .variant(k::NavVariant::Bar)
        .block()
}

fn ref_form(f: &str, tab: &str, path: &str, rf: &str) -> k::Block {
    let field: k::Field = k::TextField::new("ref")
        .label("ref · a branch, tag or sha")
        .value(k::FieldValue::Text(rf.into()))
        .into();
    let submit = k::Submit {
        label: "Show".into(),
        action: "code-ref".into(),
        values: Some(fields([
            ("fleet", f.into()),
            ("tab", tab.into()),
            ("path", path.into()),
        ])),
        ..k::Submit::default()
    };
    k::Form::new(vec![field]).id("ref").submit(submit).block()
}

fn page(f: &Fleet, (id, title): (&str, String), tab: (&str, &str, &str), body: Vec<k::Block>) -> k::Screen {
    let (tab, rf, path) = tab;
    let mut blocks = vec![tabs(&f.name, tab, rf), ref_form(&f.name, tab, path, rf)];
    blocks.extend(body);
    k::Screen::new().id(format!("code-{id}")).title(title).blocks(blocks)
}

fn entry(f: &str, rf: &str, e: &CodeEntry) -> k::Block {
    let indent = u8::try_from(e.depth).ok().filter(|d| *d > 0);
    let row = if e.kind == "dir" {
        let to = if e.open {
            e.path.rsplit_once('/').map_or("", |x| x.0)
        } else {
            e.path.as_str()
        };
        let mark = if e.open { "▾" } else { "▸" };
        titled(e.path.as_str(), format!("{mark} {}/", e.name)).tap(open(at(f, rf, to)))
    } else {
        let row = titled(e.path.as_str(), e.name.as_str())
            .subtitle(plain(size(e.size)))
            .accessory(k::Accessory::Chevron)
            .tap(open(file_at(f, rf, &e.path)));
        if e.too_big {
            row.badge(label("too big", k::Tone::Mute))
        } else {
            row
        }
    };
    match indent {
        Some(i) => row.indent(i).block(),
        None => row.block(),
    }
}

fn tree_blocks(t: &CodeTree) -> Vec<k::Block> {
    let stat = k::Stat::new().id("head").items(vec![
        tile(&t.at, short(&t.sha)),
        tile("head", since(t.t)),
        tile("files", t.files.to_string()),
    ]);
    let rows: Vec<k::Block> = t.rows.iter().map(|e| entry(&t.fleet, &t.at, e)).collect();
    let list = if rows.is_empty() {
        text("rows", "No file at this ref.")
    } else {
        rows_list("rows", rows)
    };
    vec![
        stat.block(),
        section("tree", &format!("{} · /{}", t.at, t.path), vec![list]),
    ]
}

fn tree(s: &Server<'_>, f: &Fleet, rf: &str, path: &str) -> k::Block {
    let body = s
        .code_tree(f, rf, path)
        .map_or_else(|m| vec![miss("tree", &m)], |t| tree_blocks(&t));
    let title = format!("{} · Code", f.repo_name());
    page(f, ("tree", title), ("files", rf, path), body).block()
}

fn subtitle(c: &CodeCommit) -> String {
    let issue = c.issue.map(|n| format!(" (#{n})")).unwrap_or_default();
    format!("{}{issue}", short(&c.sha))
}

fn file_blocks(f: &Fleet, c: &CodeFile) -> Vec<k::Block> {
    let mut sub = vec![size(c.size)];
    if let Some(t) = &c.text {
        sub.push(format!("{} lines", t.lines().count()));
    }
    if let Some(l) = &c.last {
        sub.push(format!("last changed in {}", subtitle(l)));
    }
    let mut head = titled("path", c.path.replace('/', " / ")).subtitle(plain(sub.join(" · ")));
    if let Some(l) = &c.last {
        head = head.value(since(l.t)).tap(sheet(commit_at(&f.name, &l.sha)));
    }
    let mut blocks = vec![rows_list("crumbs", vec![head.block()])];
    let note = |what: &str| {
        text(
            "src",
            format!("{what} ({}): shown as its size, not its bytes.", size(c.size)),
        )
    };
    match &c.text {
        _ if c.too_big => blocks.push(note(&format!("Over {}", size(TOO_BIG)))),
        None => blocks.push(note("A binary file")),
        Some(t) => {
            let w = t.lines().count().to_string().len();
            let numbered: Vec<String> = (t.lines().enumerate())
                .map(|(i, l)| format!("{:>w$}  {l}", i + 1))
                .collect();
            let lang = std::path::Path::new(&c.path)
                .extension()
                .map(|e| e.to_string_lossy().into_owned());
            let part = k::Part::Code {
                lang,
                text: numbered.join("\n"),
                fold: None,
                highlight: None,
                first: None,
                line: None,
                mark: None,
            };
            blocks.push(k::Text::new().id("src").parts(vec![part]).block());
            blocks.push(line_form(&f.name, &c.at, &c.path));
        }
    }
    blocks
}

fn line_form(f: &str, rf: &str, path: &str) -> k::Block {
    let field: k::Field = k::TextField::new("line")
        .label("why line · its number")
        .keyboard(k::Keyboard::Number)
        .into();
    let submit = k::Submit {
        label: "Why".into(),
        action: "code-line".into(),
        values: Some(fields([("fleet", f.into()), ("ref", rf.into()), ("path", path.into())])),
        ..k::Submit::default()
    };
    k::Form::new(vec![field]).id("why-line").submit(submit).block()
}

fn file(s: &Server<'_>, ctx: &Ctx, cfg: &Config, f: &Fleet, (rf, path, line): (&str, &str, &str)) -> k::Block {
    let mut body = s
        .code_file(f, rf, path)
        .map_or_else(|m| vec![miss("src", &m)], |c| file_blocks(f, &c));
    if !line.is_empty() {
        let why = s.code_why(ctx, cfg, f, (rf, path, line));
        body.push(why_sheet(f, (path, line), why));
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let log = k::Act {
        label: "Log of this file".into(),
        tap: Some(open(log_at(&f.name, rf, path))),
        ..k::Act::default()
    };
    page(f, ("file", name.into()), ("files", rf, path), body)
        .actions(vec![log])
        .block()
}

fn s(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), String::from)
}

fn why_blocks(f: &Fleet, path: &str, v: &Value) -> Vec<k::Block> {
    let (sha, subject) = (s(v.at("commit").at("sha")), s(v.at("commit").at("subject")));
    let line = text(
        "line",
        format!("`{path}:{}`  `{}`", v.at("line"), s(v.at("text")).trim()),
    );
    let mut rows = vec![titled("commit", format!("{} · {subject}", short(&sha)))
        .accessory(k::Accessory::Chevron)
        .tap(sheet(commit_at(&f.name, &sha)))
        .block()];
    match v.at("issue") {
        Value::Null => rows.push(titled("issue", "issue none").block()),
        i => {
            let n = i.at("number").as_u64().unwrap_or_default();
            let tap = super::sheets::tap(&crate::links::issue(f, n));
            let mut sub = vec![];
            if let Some(r) = i.at("rounds").as_u64() {
                sub.push(format!("{r} review round(s)"));
            }
            let mut row = titled("issue", format!("#{n} {}", s(i.at("title"))).trim_end()).tap(tap);
            if !sub.is_empty() {
                row = row.subtitle(plain(sub.join(" · ")));
            }
            rows.push(row.accessory(k::Accessory::Chevron).block());
            if let Some(pr) = s(i.at("pr")).parse::<u64>().ok().filter(|_| !i.at("pr").is_null()) {
                let merged = format!("merged {} into {}", short(&s(i.at("merge_sha"))), s(i.at("into")));
                rows.push(
                    titled("pr", format!("PR #{pr}"))
                        .subtitle(plain(merged))
                        .accessory(k::Accessory::Chevron)
                        .tap(super::sheets::tap(&crate::links::pr(f, pr)))
                        .block(),
                );
            }
        }
    }
    let mut blocks = vec![line, rows_list("blame", rows)];
    let asks: Vec<k::Block> = (v.at("asks").as_array().into_iter().flatten())
        .map(|a| {
            let ans = a.at("answer");
            let said = if ans.is_null() {
                "unanswered".to_string()
            } else {
                format!("answered: {} · {}", s(ans.at("choice")), s(ans.at("by")))
            };
            titled(s(a.at("id")), format!("{} · {}", s(a.at("id")), s(a.at("question"))))
                .subtitle(plain(said))
                .block()
        })
        .collect();
    if !asks.is_empty() {
        let n = v.at("issue").at("number").as_u64().unwrap_or_default();
        let head = format!("asks on #{n} ({})", asks.len());
        blocks.push(section("asks", &head, vec![rows_list("ask-rows", asks)]));
    }
    blocks
}

fn why_sheet(f: &Fleet, (path, line): (&str, &str), why: std::result::Result<Value, Miss>) -> k::Block {
    let blocks = why.map_or_else(|m| vec![miss("why-none", &m)], |v| why_blocks(f, path, &v));
    k::Modal::new(format!("Why line {line}"), blocks)
        .id("why")
        .cancel("Done")
        .block()
}

fn commit_row(f: &str, c: &CodeCommit) -> k::Block {
    let row = titled(c.sha.as_str(), c.subject.as_str())
        .subtitle(plain(format!("{} · {}", short(&c.sha), c.author)))
        .value(since(c.t))
        .accessory(k::Accessory::Chevron)
        .tap(sheet(commit_at(f, &c.sha)));
    match c.issue {
        Some(n) => row.badge(label(format!("#{n}"), k::Tone::Info)).block(),
        None => row.block(),
    }
}

fn log(s: &Server<'_>, f: &Fleet, rf: &str, path: &str, skip: u64) -> k::Block {
    let body = match s.code_log(f, rf, path, skip) {
        Err(m) => vec![miss("commits", &m)],
        Ok(l) => {
            let mut rows: Vec<k::Block> = l.commits.iter().map(|c| commit_row(&f.name, c)).collect();
            if let Some(m) = l.more {
                let to = format!("{}&skip={m}", log_at(&f.name, rf, path));
                rows.push(titled("more", "older commits").tap(open(to)).block());
            }
            let of = if path.is_empty() {
                String::new()
            } else {
                format!(" · {path}")
            };
            let list = if rows.is_empty() {
                text("rows", "No commit.")
            } else {
                rows_list("rows", rows)
            };
            vec![section("commits", &format!("{rf}{of} · newest first"), vec![list])]
        }
    };
    let title = format!("{} · Log", f.repo_name());
    page(f, ("log", title), ("log", rf, path), body).block()
}

fn commit_sheet(s: &Server<'_>, f: &Fleet, sha: &str) -> k::Block {
    let blocks = match s.code_show(f, sha) {
        Err(m) => vec![miss("commit", &m)],
        Ok(c) => {
            let mut tiles = vec![
                tile("author", c.commit.author.as_str()),
                tile("when", since(c.commit.t)),
            ];
            if let Some(n) = c.commit.issue {
                tiles.push(tile("issue", format!("#{n}")));
            }
            if let Some(n) = c.commit.pr {
                tiles.push(tile("PR", format!("#{n}")));
            }
            let (first, rest) = c.message.split_once('\n').unwrap_or((&c.message, ""));
            let msg = text("msg", format!("**{first}**\n\n{}", rest.trim()).trim_end());
            let files: Vec<k::Block> = (c.files.iter())
                .map(|x| {
                    let n = match (x.adds, x.dels) {
                        (Some(a), Some(d)) => format!("+{a} −{d}"),
                        _ => "binary".into(),
                    };
                    titled(format!("f-{}", x.path), x.path.as_str())
                        .value(n)
                        .accessory(k::Accessory::Chevron)
                        .tap(open(file_at(&f.name, &c.commit.sha, &x.path)))
                        .block()
                })
                .collect();
            let head = format!(
                "changed files ({}) · each opens at {}",
                files.len(),
                short(&c.commit.sha)
            );
            let mut blocks = vec![k::Stat::new().id("facts").items(tiles).block(), msg];
            if let Some(n) = c.commit.issue {
                let tap = super::sheets::tap(&crate::links::issue(f, n));
                blocks.push(rows_list(
                    "links",
                    vec![titled("issue", format!("issue #{n}")).tap(tap).block()],
                ));
            }
            blocks.push(section("files", &head, vec![rows_list("file-rows", files)]));
            blocks
        }
    };
    k::Modal::new(short(sha).to_string(), blocks)
        .id(format!("code-commit-{}-{sha}", f.name))
        .cancel("Done")
        .block()
}

fn branch_row(f: &Fleet, b: &CodeBranch) -> k::Block {
    let ab = match (b.ahead, b.behind) {
        _ if b.name == f.integration => "integration".to_string(),
        (Some(a), Some(d)) => format!("{a} ahead · {d} behind"),
        _ => String::new(),
    };
    let sub: Vec<&str> = [short(&b.sha), ab.as_str()]
        .into_iter()
        .filter(|x| !x.is_empty())
        .collect();
    let mut row = titled(format!("b-{}", b.name), b.name.as_str())
        .subtitle(plain(sub.join(" · ")))
        .value(since(b.t))
        .accessory(k::Accessory::Chevron)
        .tap(open(at(&f.name, &b.name, "")));
    if b.name == f.integration {
        row = row.badge(label("integration", k::Tone::Accent));
    } else if let Some(n) = b.issue {
        let st = b.state.as_deref().unwrap_or("not tracked");
        row = row.badge(label(format!("#{n} {st}"), k::Tone::Info));
    }
    row.block()
}

fn branches(s: &Server<'_>, ctx: &Ctx, f: &Fleet) -> k::Block {
    let ev = crate::events::working(&ctx.state).unwrap_or_default();
    let body = match s.code_branches(f, &ev.states) {
        Err(m) => vec![miss("ours", &m)],
        Ok(b) => {
            let rows: Vec<k::Block> = b.branches.iter().map(|x| branch_row(f, x)).collect();
            let head = format!("branches ({}) · ahead / behind {}", rows.len(), b.integration);
            let mut out = vec![section("ours", &head, vec![rows_list("rows", rows)])];
            if !b.tags.is_empty() {
                let tags = b.tags.iter().map(|x| branch_row(f, x)).collect();
                let head = format!("tags ({})", b.tags.len());
                out.push(section("tags", &head, vec![rows_list("tag-rows", tags)]));
            }
            out
        }
    };
    let title = format!("{} · Branches", f.repo_name());
    page(f, ("branches", title), ("branches", &f.integration, ""), body).block()
}

pub(super) fn side_links(cfg: &Config) -> Vec<k::NavItem> {
    (cfg.fleet.values())
        .map(|f| k::NavItem {
            label: f.repo_name().into(),
            href: Some(format!("#code/{}", f.name)),
            ..k::NavItem::default()
        })
        .collect()
}

fn action(s: &Server<'_>, c: &Call<'_>) -> Option<Result<Answer>> {
    if !["code-ref", "code-line"].contains(&c.name) {
        return None;
    }
    Some(again(s, c))
}

fn again(s: &Server<'_>, c: &Call<'_>) -> Result<Answer> {
    let f = c.fleet();
    let mut q = Q::new();
    q.insert("ref".into(), c.s("ref"));
    let path = match (c.name, c.s("tab").as_str()) {
        ("code-line", _) => {
            q.extend([("path".into(), c.s("path")), ("view".into(), "file".into())]);
            q.insert("line".into(), c.s("line"));
            format!("{PATH}/{f}")
        }
        (_, "log") => {
            q.insert("path".into(), c.s("path"));
            format!("{PATH}/{f}/log")
        }
        _ => format!("{PATH}/{f}"),
    };
    let built = s.paired_screen(c.ctx, &path, &q).context("no such screen")?;
    Ok(Answer::Whole(Reply::screen(built, None)))
}

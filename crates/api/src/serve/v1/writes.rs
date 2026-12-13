use crate::config::Config;
use crate::epic::Op;
use crate::events::{emit, working, Event, Json};
use crate::gate::refused;
use crate::queue::Item;
use crate::serve::{Ctx, Result, Server};
use crate::QueueCmd;
use anyhow::Context;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(in crate::serve) const NAMES: [&str; 10] = [
    "issue-new",
    "issue-edit",
    "queue-add",
    "queue-rm",
    "queue-mv",
    "queue-set",
    "queue-block",
    "queue-unblock",
    "epic-add",
    "epic-rm",
];

const MARKS: [&str; 8] = [
    "design",
    "architect",
    "repro",
    "fast",
    "verify",
    "playbook",
    "serial",
    "needs",
];

type F = BTreeMap<String, String>;

fn g<'a>(f: &'a F, k: &str) -> &'a str {
    f.get(k).map_or("", |v| v.trim())
}

fn num(f: &F, k: &str) -> Option<u64> {
    let v = g(f, k).trim_start_matches('#');
    v.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

fn list(f: &F, k: &str) -> Vec<String> {
    (g(f, k).split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "none" && *s != "all")
        .map(String::from)
        .collect()
}

fn yes(f: &F, k: &str) -> bool {
    ["1", "true", "on"].contains(&g(f, k))
}

pub(in crate::serve) fn flat(v: &Value) -> F {
    fn one(v: &Value) -> String {
        match v {
            Value::String(s) => s.clone(),
            Value::Bool(b) => if *b { "1" } else { "" }.into(),
            Value::Null => String::new(),
            Value::Array(a) => a.iter().map(one).collect::<Vec<_>>().join(","),
            v => v.to_string(),
        }
    }
    let m = v.as_object().into_iter().flatten();
    m.map(|(k, v)| (k.clone(), one(v))).collect()
}

pub(in crate::serve) fn run(s: &Server<'_>, ctx: &Ctx, f: &F, via: &str) -> Result<String> {
    let cfg = Config::kept(ctx)?;
    let fleet = g(f, "fleet");
    let issue = || num(f, "issue").context("no issue");
    let cmd = match g(f, "op") {
        "issue-new" => return new(s, ctx, &cfg, f, via),
        "issue-edit" => return edit(s, ctx, &cfg, f, via),
        op @ ("epic-add" | "epic-rm") => {
            let (parent, issues) = (num(f, "parent").context("no epic")?, vec![issue()?]);
            let o = if op == "epic-add" {
                Op::Add { issues }
            } else {
                Op::Rm { issues }
            };
            return crate::epic::change(ctx, &cfg, &s.r, fleet, parent, o, Some(via));
        }
        "queue-set" => return set(s, ctx, &cfg, f, via),
        "queue-add" => add(f, vec![issue()?]),
        "queue-rm" => QueueCmd::Rm { issue: issue()? },
        "queue-mv" => {
            let (top, before, after) = (yes(f, "top"), num(f, "before"), num(f, "after"));
            if !top && before.is_none() && after.is_none() {
                return refused("BAD_VALUE", "move it to the top, before N or after N");
            }
            QueueCmd::Mv {
                issue: issue()?,
                top,
                before,
                after,
            }
        }
        "queue-block" => QueueCmd::Block {
            issue: issue()?,
            on: list(f, "on"),
        },
        "queue-unblock" => QueueCmd::Unblock {
            issue: issue()?,
            on: list(f, "on"),
        },
        op => return refused("NOT_PERMITTED", format!("`{op}` is no desk write")),
    };
    queue(s, ctx, &cfg, fleet, cmd, via)
}

fn queue(s: &Server<'_>, ctx: &Ctx, cfg: &Config, fleet: &str, cmd: QueueCmd, via: &str) -> Result<String> {
    let mut out = vec![];
    crate::queue_cmd(ctx, cfg, &s.r, &mut out, fleet, cmd, Some(via))?;
    Ok(String::from_utf8_lossy(&out).trim().replace('\n', "; "))
}

fn add(f: &F, issues: Vec<u64>) -> QueueCmd {
    let place = g(f, "place");
    let serial = Some(g(f, "serial")).filter(|s| !s.is_empty() && *s != "none");
    let verify = Some(g(f, "verify")).filter(|v| ["on", "off"].contains(v));
    QueueCmd::Add {
        issues,
        top: place == "Top" || yes(f, "top"),
        after: num(f, "after").filter(|_| place.is_empty() || place.starts_with("After")),
        serial: serial.map(String::from),
        needs: list(f, "needs"),
        design: yes(f, "design"),
        architect: yes(f, "architect"),
        verify: verify.map(String::from),
        repro: yes(f, "repro"),
        fast: yes(f, "fast"),
        perf: g(f, "playbook") == "perf",
        refactor: g(f, "playbook") == "refactor",
        epic: num(f, "epic"),
        from_pr: None,
    }
}

fn new(s: &Server<'_>, ctx: &Ctx, cfg: &Config, f: &F, via: &str) -> Result<String> {
    let fleet = g(f, "fleet");
    let body = f.get("body").map_or("", String::as_str);
    let (n, _) = crate::issue::new(ctx, cfg, &s.r, fleet, (g(f, "title"), body), &list(f, "labels"))?;
    let d = json!({"op": "new", "via": via});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, Some(n), "issue-write", d).passive(),
    )?;
    let filed = format!("filed {fleet}#{n}");
    if !yes(f, "queue") {
        return Ok(filed);
    }
    Ok(format!("{filed}; {}", queue(s, ctx, cfg, fleet, add(f, vec![n]), via)?))
}

fn edit(s: &Server<'_>, ctx: &Ctx, cfg: &Config, f: &F, via: &str) -> Result<String> {
    let (fleet, n) = (g(f, "fleet"), num(f, "issue").context("no issue")?);
    let title = Some(g(f, "title")).filter(|t| !t.is_empty()).map(String::from);
    let body = f.get("body").cloned();
    let (add, rm) = if f.contains_key("labels") {
        let now = cfg.fleet(fleet)?.tracker(ctx, &s.r).view(&n.to_string(), "labels")?;
        let have: Vec<String> = (now.at("labels").as_array().into_iter().flatten())
            .filter_map(|l| l.at("name").as_str().map(String::from))
            .collect();
        let want = list(f, "labels");
        let add = want.iter().filter(|l| !have.contains(l)).cloned().collect();
        (add, have.into_iter().filter(|l| !want.contains(l)).collect())
    } else {
        (list(f, "add_label"), list(f, "remove_label"))
    };
    crate::issue::edit(ctx, cfg, &s.r, &mut vec![], (fleet, n), (title, body), (&add, &rm))?;
    let d = json!({"op": "edit", "via": via});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, fleet, Some(n), "issue-write", d).passive(),
    )?;
    Ok(format!("{fleet}#{n}: edited"))
}

fn now(item: Option<&Item>, key: &str) -> Vec<String> {
    let on = |b: bool| vec![if b { "on" } else { "off" }.to_string()];
    let Some(i) = item else { return vec![] };
    match key {
        "design" => on(i.design),
        "architect" => on(i.architect),
        "repro" => on(i.repro),
        "fast" => on(i.fast),
        "verify" => i.verify.map(on).unwrap_or_default(),
        "playbook" => vec![i.playbook.clone().unwrap_or_else(|| "off".into())],
        "serial" => i.serial.clone(),
        _ => i.needs.clone(),
    }
}

fn set(s: &Server<'_>, ctx: &Ctx, cfg: &Config, f: &F, via: &str) -> Result<String> {
    let (fleet, issue) = (g(f, "fleet"), num(f, "issue").context("no issue")?);
    let wanted = |k: &str| -> Option<Vec<String>> {
        let v = f.get(k)?;
        Some(match k {
            "design" | "architect" | "repro" | "fast" => vec![if yes(f, k) { "on" } else { "off" }.into()],
            "playbook" if ["none", ""].contains(&v.as_str()) => vec!["off".into()],
            "verify" if !["on", "off"].contains(&v.as_str()) => return None,
            _ => list(f, k),
        })
    };
    let changes: Vec<(String, Vec<String>)> = if f.contains_key("key") {
        let key = g(f, "key");
        if !MARKS.contains(&key) {
            return refused("BAD_VALUE", format!("no queue mark `{key}`"));
        }
        vec![(key.into(), list(f, "tags"))]
    } else {
        let q = crate::queue::replay(&working(&ctx.state)?, fleet);
        let item = q.iter().find(|i| i.issue == issue);
        let changed = |k: &&str| wanted(k).filter(|w| *w != now(item, k)).map(|w| ((*k).to_string(), w));
        MARKS.iter().filter_map(changed).collect()
    };
    if changes.is_empty() {
        return Ok(format!("{fleet}#{issue}: marks unchanged"));
    }
    let lines =
        (changes.into_iter()).map(|(key, tags)| queue(s, ctx, cfg, fleet, QueueCmd::Set { issue, key, tags }, via));
    Ok(lines.collect::<Result<Vec<_>>>()?.join("; "))
}

use super::area::{Answer, Area, Built, Call, Req, Who};
use super::parts::{card_of, Q};
use super::Reply;
use crate::events::Json;
use crate::serve::{Ctx, Result, Server};
use anyhow::Context;
use std::sync::atomic::Ordering::Relaxed;

const THREAD_ACTIONS: [&str; 12] = [
    "thread-new",
    "thread-pick",
    "thread-say",
    "thread-retry",
    "thread-archive",
    "thread-restore",
    "thread-queue",
    "thread-steer",
    "thread-unqueue",
    "thread-stop",
    "thread-model",
    "thread-signin",
];

pub(super) const AREA: Area = Area {
    screen,
    action,
    owner: &THREAD_ACTIONS,
};

fn screen(s: &Server<'_>, ctx: &Ctx, r: &Req<'_>) -> Option<Built> {
    let p = r.path;
    (p == "/screens/threads" || p.starts_with("/screens/threads/")).then(|| {
        s.threads_screen(ctx, &p[16..], r.q.get("before"), r.paired)
            .map(Built::Wire)
    })?
}

fn action(s: &Server<'_>, c: &Call<'_>) -> Option<Result<Answer>> {
    Some(match c.name {
        "thread-signin" => crate::setup::start(c.ctx, c.cfg, &s.r, &c.s("host"), &c.s("name"), "web").map(Answer::said),
        "secret-card" if matches!(c.who, Who::Local) && c.values.at("act") == "save" => {
            crate::gate::refused("NOT_PERMITTED", "a secret is entered on a paired device only")
        }
        "secret-card" => post(s, c).map(|a| a.gone(card_of(c.block))),
        "thread-pick" => picked(s, c),
        n if THREAD_ACTIONS.contains(&n) => post(s, c),
        _ => return None,
    })
}

fn picked(s: &Server<'_>, c: &Call<'_>) -> Result<Answer> {
    let cfg = crate::config::Config::kept(c.ctx)?;
    let (agent, model, req) = (c.s("agent"), c.s("model"), c.s("req"));
    let some = |v: &str| Some(v.to_string()).filter(|v| !v.is_empty());
    let (agent, model, req) = (some(&agent), some(&model), some(&req));
    let picks = crate::conductor::Picks {
        agent: agent.as_deref(),
        model: model.as_deref(),
        req: req.as_deref(),
        ..crate::conductor::Picks::default()
    };
    let b = crate::serve::chat::new_screen(&cfg, &s.r, &c.s("repo"), c.ctx.now, picks).context("no such repo")?;
    Ok(Answer::Whole(Reply::screen(crate::serve::kit::wire(&b), None)))
}

fn post(s: &Server<'_>, c: &Call<'_>) -> Result<Answer> {
    let (ctx, n) = (c.ctx, c.name);
    let keys = [
        "text", "repo", "name", "act", "data", "q", "agent", "model", "effort", "req",
    ];
    let mut f: Q = keys.into_iter().map(|k| (k.into(), c.s(k))).collect();
    f.extend([
        ("t".into(), c.s("thread")),
        ("n".into(), c.s("msg")),
        ("value".into(), c.s("text")),
    ]);
    f.insert("op".into(), n.strip_prefix("thread-").unwrap_or("secret").into());
    let mut later = vec![];
    let (res, more) = crate::conductor::deferred(|| crate::serve::chat::post(ctx, &s.r, &f, &mut later));
    s.later(ctx, later.into_iter().chain(more));
    s.kick.store(true, Relaxed);
    let line = res?;
    if n == "thread-new" {
        let id = line.split(' ').next().unwrap_or_default();
        let sh = s
            .threads_screen(ctx, &format!("/{id}"), None, true)
            .context("no such thread")?;
        return Ok(Answer::Whole(Reply::screen(sh, Some(line))));
    }
    Ok(Answer::said(line))
}

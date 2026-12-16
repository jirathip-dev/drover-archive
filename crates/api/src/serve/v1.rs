use super::{act, board, busy, coat, gh, moment, words, Auth, BTreeMap, Event, States, HTML, JSON, PAIRED_OPS};
use super::{form, lanes, lock, refused, shown, view, working, Config, Ctx, Refusal, Result, Server};
use crate::api::{
    ApprovalChoice, Ask, Block, Chat, ChatDefaults, Code, Digest, Ev, Events, Fleet, Harness, Health, IssueView, Lane,
    LaneChat, LaneCounts, LessonFleet, LessonRun, ServeHealth,
};
use crate::api::{BaseRed, Edit, Handoff, HandoffChoice, HandoffFrom, LastLine, RepoThread, RepoThreads};
use crate::api::{
    Lessons, Marks, NeedsTab, PendingStart, QueueTab, Queued, Reply, Repro, Roles, Row, State, Verdict, WhyNote,
};
use crate::events::{plain, Json};
use crate::propose::view as settings;
use anyhow::{bail, Context};
use serde::Serialize;
use serde_json::{json, Value};

mod edge;
pub(super) mod writes;

const LANE_OPS: &[&str] = &["menu", "act", "setup", "chat-about", "chat", "close"];

const V1_PAIRED: &[&str] = &[
    "qset",
    "lesson",
    "lifeboat",
    "config-check",
    "config-edit",
    "config-propose",
    "timings",
    "handoff-move",
    "card-send",
    "send",
    "forge-rerun",
    "pipeline-rerun",
    "job-run",
];

const PATHS: [(&str, &str); 3] = [("menu", "/answer"), ("act", "/act"), ("setup", "/setup")];

const PHONE: &[&str] = &["tap", "sheet", "tab", "send", "answer", "delta"];
const PHONE_P95_MS: u64 = 150;

type Res = (&'static str, &'static str, Vec<u8>);

fn out(status: &'static str, v: &impl Serialize) -> Res {
    (status, JSON, serde_json::to_vec(v).unwrap_or_default())
}

fn reply(status: &'static str, code: &str, message: impl Into<String>) -> Res {
    let (ok, code, message) = (code == "OK", code.into(), message.into());
    out(
        status,
        &Reply {
            ok,
            code,
            message,
            job: None,
        },
    )
}

fn client(x: &str) -> bool {
    x == "hook-rules" || x == "search" || super::rows::is(x)
}

fn hook_rules(ctx: &Ctx, f: &BTreeMap<String, String>) -> Res {
    let pick = |k: &str, or: &str| f.get(k).map_or(or, String::as_str).to_string();
    let (profile, fleet) = (pick("profile", "orchestrator"), pick("fleet", ""));
    let Ok(cfg) = Config::kept(ctx) else {
        return reply("500 Internal Server Error", "ERROR", "fleet.toml failed to load");
    };
    let rules = crate::hook::rules::of(&cfg, &fleet, &profile);
    let rules = (rules.into_iter())
        .map(|r| crate::api::HookRule {
            id: r.id,
            reason: r.reason,
            blocks: r.blocks,
        })
        .collect();
    out("200 OK", &crate::api::HookRules { profile, fleet, rules })
}

fn client_read(ctx: &Ctx, x: &str, f: &BTreeMap<String, String>) -> Res {
    if x == "hook-rules" {
        return hook_rules(ctx, f);
    }
    if x == "search" {
        return search_hits(ctx, f).map_or_else(|e| done(Err(e)), |v| out("200 OK", &v));
    }
    out("200 OK", &super::rows::get(ctx, x, f))
}

impl Server<'_> {
    fn plain_read(&self, ctx: &Ctx, r: &str) -> Res {
        match r {
            "load" => out("200 OK", &self.load(ctx)),
            _ => out("200 OK", &self.health(ctx)),
        }
    }

    pub(super) fn api(
        &self,
        ctx: &Ctx,
        head: &str,
        (method, p): (&str, &str),
        query: &str,
        body: &str,
        auth: &Auth,
    ) -> Res {
        let f = form(query);
        let (paired, lane) = (auth.is_ok(), p.strip_prefix("/api/v1/lane/"));
        match (method, p.strip_prefix("/api/v1/")) {
            ("POST", _) if self.addr.is_none() => reply("405 Method Not Allowed", "READ_ONLY", "GET only"),
            (_, Some(x)) if edge::ROUTES.contains(&(method, x)) => self.edge(ctx, head, (method, x), body, auth),
            ("GET", Some(x)) if client(x) && paired && self.allowed(ctx, head) => client_read(ctx, x, &f),
            ("GET", Some(x)) if client(x) => reply("401 Unauthorized", "UNPAIRED", "pair this device first"),
            _ if !self.allowed(ctx, head) => reply("403 Forbidden", "FORBIDDEN", "foreign Host or Origin"),
            (_, Some(x))
                if busy(auth)
                    && (lane.is_some() || ["needs", "lanes", "chat", "shed"].contains(&x) || paired_op(x)) =>
            {
                reply("503 Service Unavailable", "BUSY", "board busy, retrying")
            }
            ("GET", Some("lifeboat")) if !paired => ("401 Unauthorized", HTML, crate::lifeboat::hint().into_bytes()),
            ("GET", Some("lifeboat")) => {
                let lanes = Config::kept(ctx).ok().zip(working(&ctx.state).ok());
                let lanes = lanes.map_or_else(Vec::new, |(c, e)| self.lane_list(ctx, &c, &e, &e.states));
                let msg = f.get("msg").map_or("", String::as_str);
                ("200 OK", HTML, crate::lifeboat::page(ctx, &lanes, msg).into_bytes())
            }
            ("POST", Some("lifeboat")) if paired => {
                let (msg, later) = crate::orchestrator::deferred(|| crate::lifeboat::act(ctx, &self.r, &fields(body)));
                self.later(ctx, later);
                ("200 OK", HTML, crate::lifeboat::back(&super::enc(&msg)).into_bytes())
            }
            ("GET", Some("state")) => self.state(ctx).map_or_else(
                |e| reply("500 Internal Server Error", "ERROR", shown(&e)),
                |s| out("200 OK", &s),
            ),
            ("GET", Some(r @ ("health" | "load"))) => self.plain_read(ctx, r),
            ("GET", Some("config" | "shed" | "spend")) if !paired => {
                reply("401 Unauthorized", "UNPAIRED", "pair this device first")
            }
            ("GET", Some(x @ ("shed" | "spend"))) => self.shed_read(ctx, x, &f),
            ("GET", Some("config")) => settings(ctx, &self.r).map_or_else(|e| done(Err(e)), |v| out("200 OK", &v)),
            ("GET", Some("host")) => out("200 OK", &roots(ctx, self.host_tab(ctx))),
            ("GET", Some("queue")) => out("200 OK", &marked(ctx, self.queue_tab(ctx))),
            (_, Some(x)) if x == "desk/views" || x.starts_with("desk/views/") => desk_views(ctx, method, x, body, auth),
            ("GET", Some(x)) if DESK.iter().any(|d| x.starts_with(d)) => self.desk_api(ctx, x, &f),
            ("GET", Some("lessons")) => out("200 OK", &lessons(ctx)),
            ("GET", Some(x)) if x.starts_with("lessons/") && x.ends_with("/digest") => {
                let (fleet, days) = (
                    x[8..].strip_suffix("/digest").unwrap_or_default(),
                    f.get("days").and_then(|d| d.parse().ok()).unwrap_or(7),
                );
                let text =
                    Config::kept(ctx).and_then(|c| crate::lesson::digest(ctx, &c, &self.r, fleet, days).map(|d| d.0));
                text.map_or_else(
                    |e| reply("404 Not Found", "NOT_FOUND", format!("{e:#}")),
                    |text| {
                        out(
                            "200 OK",
                            &Digest {
                                fleet: fleet.into(),
                                days,
                                text,
                            },
                        )
                    },
                )
            }
            ("GET", Some("needs")) => out("200 OK", &pending_cards(ctx, self.needs_tab(ctx, paired))),
            ("GET", Some("lanes")) => out("200 OK", &self.unsaved(ctx, self.lanes_tab(ctx, paired))),
            ("GET", Some("chat")) => {
                let (mut c, ev) = (
                    self.chat_tab(ctx, paired && self.addr.is_some(), &f),
                    working(&ctx.state).unwrap_or_default(),
                );
                c.get_mut("threads")
                    .and_then(Value::as_array_mut)
                    .into_iter()
                    .flatten()
                    .for_each(|t| handoffs(&ev, &mut t["page"]));
                out("200 OK", &c)
            }
            ("GET", Some(x)) if x.starts_with("repo/") && x.ends_with("/threads") => {
                let fleet = x[5..].strip_suffix("/threads").unwrap_or_default();
                match Config::kept(ctx) {
                    Ok(c) if fleet == "all" || c.fleet.contains_key(fleet) => {
                        let ev = working(&ctx.state).unwrap_or_default();
                        out("200 OK", &repo(&ev, fleet))
                    }
                    _ => reply("404 Not Found", "NOT_FOUND", "no such repo"),
                }
            }
            ("GET", Some(t)) if t.starts_with("thread/") => {
                let ev = working(&ctx.state).unwrap_or_default();
                super::chat::older(ctx, &ev, &t[7..], &f).map_or_else(
                    || reply("404 Not Found", "NOT_FOUND", "no such thread"),
                    |p| {
                        let mut p = serde_json::json!(p);
                        handoffs(&ev, &mut p);
                        out("200 OK", &p)
                    },
                )
            }
            ("GET", Some("herd")) => self.herd(ctx, None).map_or_else(
                |e| reply("500 Internal Server Error", "ERROR", shown(&e)),
                |h| out("200 OK", &h),
            ),
            ("GET", Some("roles")) => roles(ctx, &self.r, f.get("fleet").map_or("", String::as_str)).map_or_else(
                |e| reply("404 Not Found", "NOT_FOUND", format!("{e:#}")),
                |r| out("200 OK", &r),
            ),
            ("GET", Some("events")) => out("200 OK", &events_read(ctx, &f)),
            ("GET", Some(x)) if (lane.is_some() || x.starts_with("job/")) && !paired => {
                reply("401 Unauthorized", "UNPAIRED", "pair this device first")
            }
            ("GET", Some(x)) if x.starts_with("job/") => self.job(&x[4..]).map_or_else(
                || reply("404 Not Found", "NOT_FOUND", "no such job"),
                |j| out("200 OK", &j),
            ),
            ("GET", _) if lane.is_some() => {
                let q = form(&format!("{query}&agent={}", lane.unwrap_or_default()));
                let t = self.transcript(ctx, &q);
                let t = t.and_then(|t| serde_json::from_str::<Chat>(&t).ok());
                t.map_or_else(
                    || reply("404 Not Found", "NOT_FOUND", "no such agent pane"),
                    |t| out("200 OK", &self.blocks(ctx, &q, t)),
                )
            }
            ("POST", Some(op)) if paired_op(op) && !paired => {
                reply("401 Unauthorized", "UNPAIRED", "pair this device first")
            }
            ("POST", Some("send")) => reply("404 Not Found", "NOT_FOUND", "use a thread"),
            ("POST", Some(op @ ("menu" | "act" | "setup" | "chat-about"))) => {
                let mut f = fields(body);
                if op == "chat-about" {
                    f = about(ctx, &f);
                }
                let path = PATHS.iter().find(|p| p.0 == op).map_or("/thread", |p| p.1);
                let (status, msg) = self.send(ctx, head, &f, path, &auth.clone().into());
                let refusal = msg.strip_prefix("REFUSED ").and_then(|m| m.split_once(": "));
                let code = match &status[..3] {
                    "200" => "OK",
                    "429" => "RATE_LIMIT",
                    _ => refusal.map_or("ERROR", |r| r.0),
                };
                let status = if code == "ERROR" { "400 Bad Request" } else { status };
                reply(status, code, refusal.map_or(msg.as_str(), |r| r.1))
            }
            ("POST", Some(op @ ("config-check" | "config-edit" | "config-propose"))) => {
                let c =
                    serde_json::from_str::<crate::propose::ConfigChange>(body).context("the body is no config change");
                match c.and_then(|c| Ok((c, Config::kept(ctx)?))) {
                    Ok((c, cfg)) if op == "config-check" => {
                        crate::propose::check(ctx, &cfg, &c).map_or_else(|e| done(Err(e)), |v| out("200 OK", &v))
                    }
                    r => done(r.and_then(|(c, cfg)| change(ctx, &cfg, &self.r, &c, op))),
                }
            }
            ("POST", Some("timings")) => self.timings(ctx.now, body),
            ("POST", Some("chat")) => done(self.chat_defaults(ctx, &fields(body))),
            ("POST", Some("close")) => done(self.close(ctx, &fields(body))),
            ("POST", Some("qset")) => done(qset(ctx, &fields(body))),
            ("POST", Some("lesson")) => {
                let by = auth.as_ref().map(|d| d.label.as_str()).unwrap_or_default();
                done(self.lesson(ctx, &fields(body), by))
            }
            ("POST", Some(op)) => {
                let f = fields(body).into_iter().chain([("op".into(), op.into())]).collect();
                match self.tap(ctx, &f) {
                    Some(Ok(j)) => out(
                        "202 Accepted",
                        &Reply {
                            ok: true,
                            code: "ACCEPTED".into(),
                            message: j.message,
                            job: Some(j.id),
                        },
                    ),
                    Some(Err(e)) => done(Err(e)),
                    None => done(self.op(ctx, &f)),
                }
            }
            _ => reply("404 Not Found", "NOT_FOUND", format!("no {method} {p} in API v1")),
        }
    }

    pub(super) fn op(&self, ctx: &Ctx, f: &BTreeMap<String, String>) -> Result<String> {
        if let Some(j) = self.tap(ctx, f) {
            return j.map(|j| format!("{} · job {}", j.message, j.id));
        }
        super::jobs::ready(ctx, f)?;
        let (res, later) = crate::orchestrator::deferred(|| self.work(ctx, f));
        self.later(ctx, later);
        if let Err(e) = &res {
            self.refused_tap(ctx, f, e);
        }
        res
    }

    fn lesson(&self, ctx: &Ctx, f: &BTreeMap<String, String>, by: &str) -> Result<String> {
        let cfg = Config::kept(ctx)?;
        let fleet = f.get("fleet").map_or("", String::as_str);
        crate::jobs::by_hand(ctx, &cfg, &self.r, (fleet, "lesson"), (by, "web"))
    }

    fn chat_defaults(&self, ctx: &Ctx, f: &BTreeMap<String, String>) -> Result<String> {
        if f.get("mtime").map(String::as_str) != Some(&super::mtime(ctx)) {
            return refused(
                "STALE",
                "fleet.toml changed since the page was rendered; reload and retry",
            );
        }
        let wanted: Vec<_> = ["harness", "model", "effort"]
            .into_iter()
            .filter_map(|k| Some((k, f.get(k).filter(|v| !v.is_empty())?.clone())))
            .collect();
        if wanted.is_empty() {
            return refused("BAD_VALUE", "set harness, model or effort");
        }
        let line = crate::orchestrator::chat(ctx, &self.r, &wanted)?;
        self.kick.store(true, super::Relaxed);
        Ok(line)
    }

    fn close(&self, ctx: &Ctx, f: &BTreeMap<String, String>) -> Result<String> {
        let (cfg, events) = (Config::kept(ctx)?, working(&ctx.state)?);
        let fleet = f.get("fleet").map_or("", String::as_str);
        let Some(fc) = cfg.fleet.get(fleet) else {
            return refused("BAD_VALUE", format!("no fleet `{fleet}`"));
        };
        let Some(n) = f.get("issue").and_then(|n| n.parse::<u64>().ok()) else {
            return refused("BAD_VALUE", "no issue number");
        };
        let st = events.states.clone();
        if st.contains_key(&(fleet.to_string(), n))
            || crate::queue::view(&events, &st, fleet).iter().any(|i| i.issue == n)
        {
            return refused(
                "NOT_BACKLOG",
                format!("#{n} is queued or has a lane: only a backlog issue closes here"),
            );
        }
        if let Err(e) = fc.tracker(ctx, &self.r).close(n, None, None) {
            match e.downcast_ref::<crate::runner::Failed>() {
                Some(f) => bail!("gh issue close #{n}: {}", f.stderr),
                None => return Err(e),
            }
        }
        let d = serde_json::json!({"why": "backlog", "via": "web"});
        crate::events::append(&ctx.state, &Event::new(ctx.now, fleet, Some(n), "closed", d))?;
        gh::backlog(ctx, &self.r, fc, fleet).ok();
        Ok(format!("closed #{n}"))
    }

    pub(super) fn blocks(&self, ctx: &Ctx, q: &BTreeMap<String, String>, chat: Chat) -> LaneChat {
        let num = |k: &str| q.get(k).and_then(|v| v.parse().ok());
        let acp = || {
            let agent = q.get("agent")?;
            let n = num("n").or_else(|| num("lines")).unwrap_or(200).min(200);
            let seq = q.get("before").and_then(|v| v.parse::<u64>().ok()).filter(|&s| s > 0);
            crate::session::transcript::page(&self.r, ctx, agent, seq, n)
        };
        let Some(ev) = self.export.is_none().then(acp).flatten() else {
            return LaneChat { chat, blocks: vec![] };
        };
        let first = ev.first().map_or(0, |e| e.seq);
        let chat = Chat {
            said: None,
            older: false,
            lines: vec![],
            live: 0,
            status: None,
            before: usize::try_from(first).unwrap_or_default(),
            more: first > 1,
            ..chat
        };
        LaneChat {
            chat,
            blocks: acp_blocks(&ev),
        }
    }

    pub(super) fn shed_rows(&self, ctx: &Ctx, cfg: &Config, events: &[Event]) -> Vec<crate::api::ShedRow> {
        let key = "shed others".to_string();
        let kept = lock(&self.cache).get(&key).cloned().unwrap_or_default();
        let mut rows: Vec<Value> = serde_json::from_str(kept.1.as_deref().unwrap_or("[]")).unwrap_or_default();
        if kept.1.is_none() || ctx.now >= kept.0 + 10 {
            let same = |a: &Value, b: &Value| ["host", "name", "state"].iter().all(|k| a[k] == b[k]);
            let mut now = crate::lanes::others(cfg, &self.r, events);
            for r in now.iter_mut().filter(|r| r.get("error").is_none()) {
                let was = rows.iter().find(|p| same(p, r)).and_then(|p| p["since"].as_u64());
                r["since"] = json!(was.unwrap_or(ctx.now));
            }
            rows = now;
            lock(&self.cache).insert(key, (ctx.now, Some(json!(rows).to_string())));
        }
        let row = |r: Value| {
            let age = r
                .at("since")
                .as_u64()
                .map(|t| crate::events::age(ctx.now.saturating_sub(t)));
            crate::api::ShedRow {
                age,
                ..serde_json::from_value(r).unwrap_or_default()
            }
        };
        rows.into_iter().map(row).collect()
    }

    pub(crate) fn lane_list(&self, ctx: &Ctx, cfg: &Config, events: &[Event], st: &States) -> Vec<Lane> {
        let all = self.lanes(ctx.now, cfg, events, st).unwrap_or_default();
        let waits = self.waits(ctx, cfg, events, &all);
        let lane = |l: &lanes::Lane| {
            let (title, tone, shown, _) = view(ctx, l, &waits);
            Lane {
                name: l.name.clone(),
                fleet: l.fleet.clone(),
                issue: l.issue,
                title,
                role: l.role.clone(),
                harness: l.harness.clone(),
                model: l.model.clone(),
                state: l.state.word(),
                note: l.session.as_ref().and_then(|x| x.note.clone()),
                shown,
                tone: tone.into(),
                since: l.since,
                runtime: l.runtime.clone(),
                host: l.at(),
                place: l.place.clone(),
            }
        };
        all.iter().map(lane).collect()
    }

    pub(super) fn state(&self, ctx: &Ctx) -> Result<State> {
        let (cfg, events) = (Config::kept(ctx)?, working(&ctx.state)?);
        let (st, r) = (&events.states, &self.cached(ctx.now, 60));
        let lanes = self.lane_list(ctx, &cfg, &events, st);
        let queued = |(f, i): (&String, crate::queue::Item)| Queued {
            fleet: f.clone(),
            issue: i.issue,
            title: crate::gh::cached_title(ctx, f, i.issue),
            state: st
                .get(&(f.clone(), i.issue))
                .map_or("queued".into(), |s| s.state.clone()),
            blocked_by: i.blocked_by,
            blocked_on: i
                .ext
                .iter()
                .map(|b| match b.split_once('#') {
                    Some((x, n)) if !x.contains('/') => {
                        cfg.fleet.get(x).map_or(b.clone(), |x| format!("{}#{n}", x.repo))
                    }
                    _ => b.clone(),
                })
                .collect(),
            pending: crate::pending::of(&events, f, i.issue).map(start),
            status: (st.get(&(f.clone(), i.issue)))
                .and_then(|s| crate::design::impl_held(&events, s))
                .or_else(|| crate::pending::of(&events, f, i.issue).and_then(|p| p.line(ctx.now)))
                .or_else(|| crate::pending::waits(&events, f, i.issue, cfg.fleet.get(f).is_some_and(|c| c.paused))),
        };
        let seen = crate::hosts::cached(ctx);
        let host = |(name, h): (String, Option<&crate::config::HostCfg>)| {
            let n = crate::hosts::lanes_on(&events, &name).len();
            let on = |s| crate::hosts::shown(&cfg.limits, h.is_none_or(|h| h.enabled), s, n, ctx.now);
            let (t, detail) = seen.get(&name).map_or(("g", "this host".into()), on);
            Row {
                name,
                tone: t.into(),
                detail,
                ..Row::default()
            }
        };
        let row = |(name, t, detail, fix): crate::timer::Row| Row {
            name,
            tone: t.into(),
            detail,
            fix,
        };
        let (t, d) = crate::timer::phone(ctx, Some(&cfg), &events);
        let fleet = |(f, fc): (&String, &crate::config::Fleet)| Fleet {
            name: f.clone(),
            repo: fc.repo.clone(),
            color: fc.color(f).into(),
            paused: fc.paused,
            base_red: crate::drive::red::open_episode(&events, f).map(|(since, parts)| BaseRed { since, parts }),
            code: crate::code::cached(ctx, f).map(|c| Code {
                sha: c.sha,
                total_lines: c.total_lines,
                by_language: c.by_language,
            }),
        };
        let snap = self.snapshot().1.ts;
        let queue = cfg
            .fleet
            .keys()
            .flat_map(|f| crate::queue::view(&events, st, f).into_iter().map(move |i| (f, i)));
        Ok(State {
            seq: events.last().map_or(0, |e| e.seq),
            now: ctx.now,
            tz: crate::usage::date(&self.r, ctx.now, "+%z")
                .parse::<i64>()
                .map_or(0, |z| z / 100 * 3600 + z % 100 * 60),
            age: (snap > 0).then(|| ctx.now.saturating_sub(snap)),
            mtime: super::mtime(ctx),
            theme: super::active(ctx),
            fleets: cfg.fleet.iter().map(fleet).collect(),
            queue: queue.map(queued).collect(),
            counts: counts(&lanes, None),
            lanes,
            asks: crate::events::open_asks(&events).into_iter().map(ask).collect(),
            hosts: crate::hosts::cards(&cfg, r).into_iter().map(host).collect(),
            services: crate::timer::services(ctx, &cfg, r, Some(board(ctx)))
                .into_iter()
                .map(row)
                .collect(),
            alerts: [row(("push".into(), t, d, String::new()))]
                .into_iter()
                .chain(slo_open(&events).map(|e| row(("api".into(), "r", plain(e), String::new()))))
                .collect(),
            sources: self.r.refreshed(),
        })
    }

    pub(super) fn warm(&self) {
        let ctx = &Ctx {
            now: crate::now(),
            ..self.ctx.clone()
        };
        crate::runner::request(|| {
            drop(self.state(ctx));
            drop(self.needs_tab(ctx, true));
            drop(self.lanes_tab(ctx, true));
            drop(self.host_tab(ctx));
            drop(self.queue_tab(ctx));
            drop(self.herd(ctx, None));
        });
    }

    fn health(&self, ctx: &Ctx) -> Health {
        let error = Config::loaded(ctx).err().map(|e| format!("{:#}", e.0));
        let (serve, routes) = (self.numbers(ctx.now, minutes(ctx)), lock(&self.timing).routes(ctx.now));
        Health {
            ok: error.is_none(),
            config: if error.is_some() { "invalid" } else { "ok" }.into(),
            error,
            routes,
            sources: self.r.refreshed(),
            serve,
            schemes: super::PAGE
                .get()
                .map_or_else(Vec::new, |p| (p.schemes)(&ctx.config.with_file_name(""))),
        }
    }

    fn numbers(&self, now: u64, mins: u64) -> ServeHealth {
        let ((groups, busy), slow) = {
            let t = lock(&self.timing);
            (t.minute(now), t.breach(now, 200, 5, |r| r.starts_with("/api/v1/")))
        };
        let (phone, phone_slow) = {
            let t = lock(&self.phone);
            let over = PHONE
                .iter()
                .filter_map(|k| t.breach(now, PHONE_P95_MS, mins, |r| r == *k));
            (t.last(now), over.max_by_key(|x| x.1))
        };
        ServeHealth {
            at: now,
            sha: crate::SHA.into(),
            started: super::STARTED.get().copied().unwrap_or_default(),
            rss_mb: self.rss.load(std::sync::atomic::Ordering::Relaxed),
            groups,
            busy,
            queued: lock(&self.running).values().flatten().map(|_| 1).sum(),
            slow: slow.map(|(r, p95)| format!("{r} p95 {p95} ms, over 200 ms for 5 min")),
            phone,
            phone_slow: phone_slow.map(|(k, p95)| format!("{k} p95 {p95} ms, over {PHONE_P95_MS} ms for {mins} min")),
            keys: self.hub.keys(),
        }
    }

    fn timings(&self, now: u64, body: &str) -> Res {
        let Ok(s) = serde_json::from_str::<Vec<(String, u64, u64, u64, u64)>>(body) else {
            return reply(
                "400 Bad Request",
                "BAD_TIMINGS",
                "[[kind, ms, network, parse, render], …]",
            );
        };
        let mut t = lock(&self.phone);
        for (k, ms, net, parse, render) in s.into_iter().filter(|x| PHONE.contains(&x.0.as_str())).take(500) {
            for (part, v) in [("", ms), ("/network", net), ("/parse", parse), ("/render", render)] {
                t.add(now, &format!("{k}{part}"), false, v);
            }
        }
        reply("200 OK", "OK", "")
    }

    /// `/api/v1` p95 over `slo_api_p95_ms` for `slo_api_minutes`: one `slo-api`; held again, `slo-api-ok`.
    pub fn slo(&self, now: u64) {
        let pid = crate::runner::pid().to_string();
        let kb = crate::host::rss_kb(&self.r, &pid);
        self.rss
            .store(kb.unwrap_or_default() / 1024, std::sync::atomic::Ordering::Relaxed);
        let h = serde_json::to_vec(&self.numbers(now, minutes(self.ctx))).unwrap_or_default();
        drop(std::fs::write(self.ctx.state.with_file_name("serve-health.json"), h));
        let (Ok(cfg), Ok(ev)) = (Config::kept(self.ctx), working(&self.ctx.state)) else {
            return;
        };
        let (limit, mins) = (cfg.limits.slo_api_p95_ms, cfg.limits.slo_api_minutes);
        let broken = lock(&self.timing).breach(now, limit, mins, |r| r.starts_with("/api/v1/"));
        let e = match (broken, slo_open(&ev).is_some()) {
            (Some((route, p95)), false) => {
                let why = format!("{route} p95 {p95} ms, over {limit} ms for {mins} min");
                let d = json!({"route": route, "p95_ms": p95, "reason": why});
                Event::new(now, "drover", None, "slo-api", d)
            }
            (None, true) => Event::new(now, "drover", None, "slo-api-ok", json!({})),
            _ => return,
        };
        drop(crate::events::emit(&self.ctx.state, &cfg, e));
    }
}

fn minutes(ctx: &Ctx) -> u64 {
    Config::kept(ctx).map_or_else(
        |_| crate::config::Limits::default().slo_api_minutes,
        |c| c.limits.slo_api_minutes,
    )
}

pub(super) fn slo_open(events: &[Event]) -> Option<&Event> {
    crate::events::of_kind(events, &["slo-api", "slo-api-ok"])
        .into_iter()
        .last()
        .filter(|e| e.kind == "slo-api")
}

fn marked(ctx: &Ctx, mut d: QueueTab) -> QueueTab {
    let ev = working(&ctx.state).unwrap_or_default();
    for c in &mut d.fleets {
        let q = crate::queue::replay(&ev, &c.name);
        for r in &c.rows {
            let Some(i) = q.iter().find(|i| i.issue == r.issue) else {
                continue;
            };
            let skip = r.notes.iter().find(|n| n.starts_with("verify skipped")).cloned();
            let marks = Marks {
                design: i.design,
                verify: i.verify.map(|v| if v { "on" } else { "off" }.into()),
                repro: i.repro,
                serial: r.groups.clone(),
                needs: i.needs.clone(),
                note: (r.state.starts_with("verify(")).then(|| r.state.clone()).or(skip),
            };
            c.marks.insert(r.issue.to_string(), marks);
        }
    }
    d
}

fn qset(ctx: &Ctx, f: &BTreeMap<String, String>) -> Result<String> {
    let g = |k: &str| f.get(k).map_or("", String::as_str);
    let (key, value) = (g("key"), g("value"));
    let n: u64 = g("issue").parse().context("no issue")?;
    anyhow::ensure!(
        ["design", "verify", "repro"].contains(&key),
        "key is design, verify or repro"
    );
    anyhow::ensure!(["on", "off"].contains(&value), "{key} is `on` or `off`");
    let mut d = crate::queue::op("set", &[n], false, None, None, None);
    d.put(key, serde_json::json!([value]));
    crate::queue_change(ctx, &Config::kept(ctx)?, g("fleet"), d, Some("web"))?;
    Ok(format!("#{n}: {key} {value}"))
}

fn issue(ctx: &Ctx, fleet: &str, n: u64) -> IssueView {
    let ev = crate::events::issue(&ctx.state, (fleet, n), &["spawn", "verdict", "why", "pending-action"])
        .unwrap_or_default();
    let mut shots: Vec<String> = crate::verify::served(&ev, (fleet, n), None)
        .into_iter()
        .map(|x| x.0)
        .collect();
    let verdict = |e: &Event| {
        let body = e.str("body").unwrap_or_default();
        let repro = e.str("repro").map(|kind| Repro {
            kind: kind.into(),
            text: crate::gate::repro_block(body)
                .map(|b| b.1.join("\n"))
                .unwrap_or_default(),
        });
        Verdict {
            role: e.str("stage").unwrap_or("rev").into(),
            round: e.data.get("round").and_then(Value::as_u64).unwrap_or_default(),
            sha: e.str("sha").unwrap_or_default().into(),
            verdict: e.str("verdict").unwrap_or_default().into(),
            ts: e.ts,
            findings: body.split_once('\n').map_or("", |b| b.1).trim().into(),
            shots: std::mem::take(&mut shots),
            repro,
        }
    };
    let verdicts = ev
        .iter()
        .rev()
        .filter(|e| e.is("verdict", fleet, n))
        .map(verdict)
        .collect();
    let why = ev.iter().rfind(|e| e.is("why", fleet, n)).map(|e| WhyNote {
        sha: e.str("sha").unwrap_or_default().into(),
        round: e.data.get("round").and_then(Value::as_u64).unwrap_or_default(),
        owner: e.str("owner").unwrap_or_default().into(),
    });
    IssueView {
        fleet: fleet.into(),
        issue: n,
        verdicts,
        why,
        pending: (working(&ctx.state).ok())
            .and_then(|w| crate::pending::of(&w, fleet, n))
            .map(start),
        sheet: None,
        pr: None,
        epic: None,
        wave: None,
    }
}

const DESK: [&str; 9] = [
    "issue/", "pr/", "commit/", "issues", "gates", "designs", "ops/", "code/", "desk/",
];

const KEPT: [&str; 3] = ["pipelines", "mirrors", "followups"];

fn unread(cfg: &Config, (part, fleet): (&str, &str), why: &str) -> Value {
    match part {
        "mirrors" => {
            let Some(f) = cfg.fleet.get(fleet) else {
                return Value::Array(vec![]);
            };
            let nightly = f.nightly_target().label();
            let release = f.release_mode().word();
            (f.mirror.iter())
                .map(|m| {
                    json!({"mirror": m.name, "url": m.url, "public": m.public, "watch": m.active_watches(f),
                    "publish_releases": m.publish_releases, "release": release,
                    "nightly": nightly, "refs": [], "pushing_since": null,
                    "unreachable": why, "pushed_at": null, "error": null, "error_at": null})
                })
                .collect()
        }
        "pipelines" => {
            json!({"fleet": fleet, "at": "", "pipelines": [], "check_hosts": [], "invalid": [], "error": why})
        }
        _ => json!({"fleet": fleet, "issue": null, "dropped": 0, "lines": [], "error": why}),
    }
}

impl Server<'_> {
    fn kept(&self, ctx: &Ctx, cfg: &Config, at: (&str, &str)) -> Value {
        let mut all = lock(&self.r.kept);
        let k = all.entry(format!("{}/{}", at.0, at.1)).or_default();
        k.asked = ctx.now;
        (k.read.clone()).unwrap_or_else(|| unread(cfg, at, "not read yet: the board reads it in the background"))
    }

    fn read_part(&self, cfg: &Config, (part, fleet): (&str, &str)) -> Value {
        let (ctx, r) = (self.ctx, &self.r);
        let read = match part {
            "mirrors" => crate::forge::mirror::standings(ctx, cfg, r, fleet).map(Value::Array),
            "pipelines" => crate::pipelines::cmd::listed(ctx, cfg, r, fleet)
                .map(|v| v.unwrap_or_else(|| unread(cfg, (part, fleet), "no pipeline home yet"))),
            _ => crate::digest::open_lines(ctx, cfg, r, fleet)
                .map(|v| v.unwrap_or_else(|| json!({"fleet": fleet, "issue": null, "dropped": 0, "lines": []}))),
        };
        read.unwrap_or_else(|e| unread(cfg, (part, fleet), &crate::lanes::mask(&format!("{e:#}"))))
    }

    pub(super) fn read_kept(&self, now: u64) {
        let Ok(cfg) = Config::kept(self.ctx) else { return };
        let due: Vec<String> = (lock(&self.r.kept).iter())
            .filter(|(_, k)| k.asked + 600 >= now && (k.read.is_none() || k.at + 30 <= now))
            .map(|(at, _)| at.clone())
            .collect();
        for at in due {
            let Some(part) = at.split_once('/') else { continue };
            let read = self.read_part(&cfg, part);
            if let Some(k) = lock(&self.r.kept).get_mut(&at) {
                if k.read.as_ref() != Some(&read) {
                    self.r.changes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                (k.read, k.at) = (Some(read), now);
            }
        }
        lock(&self.r.kept).retain(|_, k| k.asked + 600 >= now);
    }
}

pub(super) fn ops_part(
    s: &Server<'_>,
    ctx: &Ctx,
    cfg: &Config,
    (fleet, part): (&str, &str),
    q: &BTreeMap<String, String>,
) -> Result<Value> {
    Ok(match part {
        p if KEPT.contains(&p) => s.kept(ctx, cfg, (p, fleet)),
        "runs" => {
            let only = q.get("pipeline").map(String::as_str);
            serde_json::to_value(crate::pipelines::runs::list(ctx, fleet, only)?)?
        }
        "jobs" => serde_json::to_value(crate::jobs::listed(ctx, cfg, fleet)?)?,
        p => match p.strip_prefix("runs/").and_then(|n| n.parse().ok()) {
            Some(id) => crate::pipelines::cmd::shown(ctx, fleet, id)?,
            None => bail!("no Ops part `{p}`: pipelines, runs, runs/<id>, mirrors, jobs or followups"),
        },
    })
}

pub(super) fn search_hits(ctx: &Ctx, q: &BTreeMap<String, String>) -> Result<Vec<Value>> {
    let pick = |k: &str| q.get(k).filter(|v| !v.is_empty()).cloned();
    let a = crate::search::Args {
        query: vec![q.get("q").cloned().unwrap_or_default()],
        fleet: pick("fleet"),
        kind: pick("kind"),
        since: pick("since"),
        json: true,
    };
    crate::search::hits(ctx, &a)
}

fn at_fleet<'a>(cfg: Option<&'a Config>, at: &'a str) -> Option<(&'a crate::config::Fleet, &'a str)> {
    let (f, rest) = at.split_once('/')?;
    Some((cfg?.fleet.get(f)?, rest))
}

impl Server<'_> {
    fn desk_api(&self, ctx: &Ctx, x: &str, f: &BTreeMap<String, String>) -> Res {
        let cfg = Config::kept(ctx).ok();
        let fleet = |at| at_fleet(cfg.as_ref(), at);
        if let Some(rest) = x.strip_prefix("desk/") {
            return self.desk_layouts_api(ctx, cfg.as_ref(), rest, f);
        }
        if let Some((fc, at)) = x.strip_prefix("code/").and_then(fleet) {
            return self.code_api(ctx, cfg.as_ref(), fc, at, f);
        }
        let found = if x == "issues" {
            serde_json::to_value(super::screens::issues(ctx, f)).ok()
        } else if x == "gates" {
            serde_json::to_value(super::screens::gates(ctx, f)).ok()
        } else if let Some((fc, run)) = x.strip_prefix("gates/").and_then(fleet) {
            (run.parse().ok())
                .and_then(|id| super::screens::gate_run(ctx, &fc.name, id))
                .and_then(|v| serde_json::to_value(v).ok())
        } else if let Some((fc, part)) = x.strip_prefix("ops/").and_then(fleet) {
            let read = cfg.as_ref().map(|c| ops_part(self, ctx, c, (&fc.name, part), f));
            return match read {
                Some(Ok(v)) => out("200 OK", &v),
                Some(Err(e)) => done(Err(e)),
                None => reply("404 Not Found", "NOT_FOUND", format!("no {x}")),
            };
        } else if x == "designs" {
            serde_json::to_value(self.designs(ctx)).ok()
        } else if let Some((fc, folder)) = x.strip_prefix("designs/").and_then(fleet) {
            (self.design_renders(ctx, fc, folder, f.get("sha").map(String::as_str)))
                .and_then(|r| serde_json::to_value(r.0).ok())
        } else if let Some(at) = x.strip_prefix("issue/") {
            return self.issue_api(ctx, at);
        } else if let Some((fc, n)) = x.strip_prefix("pr/").and_then(fleet) {
            (n.parse().ok())
                .and_then(|n| self.pr_sheet(ctx, fc, n))
                .and_then(|p| serde_json::to_value(p).ok())
        } else {
            let at = x.strip_prefix("commit/").and_then(fleet);
            at.and_then(|(fc, sha)| super::diff::commit(ctx, &self.r, fc, sha))
                .and_then(|c| serde_json::to_value(c).ok())
        };
        found.map_or_else(
            || reply("404 Not Found", "NOT_FOUND", format!("no {x}")),
            |v| out("200 OK", &v),
        )
    }

    fn desk_layouts_api(&self, ctx: &Ctx, cfg: Option<&Config>, rest: &str, f: &BTreeMap<String, String>) -> Res {
        let Some(cfg) = cfg else {
            return reply("500 Internal Server Error", "ERROR", "fleet.toml failed to load");
        };
        let ev = working(&ctx.state).unwrap_or_default();
        let filter = super::screens::desk_model::Filter::from_q(f);
        match rest {
            "backlog" => {
                let lanes = self.lane_list(ctx, cfg, &ev, &ev.states);
                let items = super::screens::desk_model::collect(ctx, cfg, &ev, &lanes);
                out("200 OK", &super::screens::desk_model::backlog_api(&items, &filter))
            }
            "board" => {
                let lanes = self.lane_list(ctx, cfg, &ev, &ev.states);
                let items = super::screens::desk_model::collect(ctx, cfg, &ev, &lanes);
                out("200 OK", &super::screens::desk_model::board_api(&items, &filter))
            }
            "graph" => {
                let lanes = self.lane_list(ctx, cfg, &ev, &ev.states);
                let items = super::screens::desk_model::collect(ctx, cfg, &ev, &lanes);
                out(
                    "200 OK",
                    &super::screens::desk_graph::queue_graph(ctx, cfg, &ev, &items, &filter),
                )
            }
            p if p.starts_with("epics/") && p.ends_with("/graph") => epic_graph_api(ctx, cfg, &ev, p),
            p if (p.starts_with("issues/") || p.starts_with("issue/")) && p.ends_with("/graph") => {
                issue_graph_api(ctx, cfg, &ev, p)
            }
            _ => reply("404 Not Found", "NOT_FOUND", format!("no desk/{rest}")),
        }
    }

    fn issue_api(&self, ctx: &Ctx, at: &str) -> Res {
        let Some((fleet, n)) = at.split_once('/').and_then(|(f, n)| Some((f, n.parse().ok()?))) else {
            return reply("404 Not Found", "NOT_FOUND", "issue/<fleet>/<n>");
        };
        let cfg = Config::kept(ctx).ok();
        let fc = cfg.as_ref().and_then(|c| c.fleet.get(fleet));
        let pr = gh::cached_pr(ctx, fleet, n).at("number").as_u64();
        let log = working(&ctx.state).unwrap_or_default();
        let view = IssueView {
            sheet: fc.and_then(|f| super::screens::issue_data(ctx, f, n)),
            pr: pr.and_then(|p| self.pr_sheet(ctx, fc?, p)),
            epic: crate::epic::parent_of(&log, &log.states, fleet, n),
            wave: crate::bundle::link(&crate::bundle::read(&ctx.state), &log.states, fleet, n),
            ..issue(ctx, fleet, n)
        };
        out("200 OK", &view)
    }

    fn code_api(
        &self,
        ctx: &Ctx,
        cfg: Option<&Config>,
        fc: &crate::config::Fleet,
        at: &str,
        f: &BTreeMap<String, String>,
    ) -> Res {
        use super::screens::CodeMiss as Miss;
        let q = |k: &str| f.get(k).map_or("", String::as_str);
        let rf = Some(q("ref")).filter(|r| !r.is_empty()).unwrap_or(&fc.integration);
        let wire = |v: std::result::Result<Value, Miss>| match v {
            Ok(v) => out("200 OK", &v),
            Err(Miss::Bad(code, why)) => reply("400 Bad Request", code, why),
            Err(Miss::Gone(why)) => reply("404 Not Found", "NOT_FOUND", why),
        };
        match (at, cfg) {
            ("tree", _) => wire(self.code_tree(fc, rf, q("path")).map(val)),
            ("file", _) => wire(self.code_file(fc, rf, q("path")).map(val)),
            ("log", _) => wire(
                self.code_log(fc, rf, q("path"), q("skip").parse().unwrap_or_default())
                    .map(val),
            ),
            ("branches", _) => {
                let ev = working(&ctx.state).unwrap_or_default();
                wire(self.code_branches(fc, &ev.states).map(val))
            }
            ("why", Some(cfg)) => wire(self.code_why(ctx, cfg, fc, (rf, q("path"), q("line")))),
            (x, _) => match x.strip_prefix("commit/") {
                Some(sha) => wire(self.code_show(fc, sha).map(val)),
                None => reply("404 Not Found", "NOT_FOUND", format!("no code/{}/{x}", fc.name)),
            },
        }
    }
}

fn desk_views(ctx: &Ctx, method: &str, path: &str, body: &str, auth: &Auth) -> Res {
    if auth.is_err() {
        return reply("401 Unauthorized", "UNPAIRED", "pair this device first");
    }
    let owner = auth.as_ref().map_or("owner", |d| d.label.as_str());
    if method == "GET" && path == "desk/views" {
        return out(
            "200 OK",
            &json!({"owner": owner, "views": super::screens::desk_views::list(ctx, owner)}),
        );
    }
    if method != "POST" {
        return reply("405 Method Not Allowed", "BAD_METHOD", "GET or POST only");
    }
    let f = fields(body);
    let g = |k: &str| f.get(k).map_or("", String::as_str);
    match path {
        "desk/views" | "desk/views/save" => {
            let filter = super::screens::desk_model::Filter::from_q(&f);
            match super::screens::desk_views::save(ctx, owner, g("name"), &filter, "web") {
                Ok(v) => out("200 OK", &v),
                Err(e) => done(Err(e)),
            }
        }
        "desk/views/rename" => match super::screens::desk_views::rename(ctx, owner, g("id"), g("name"), "web") {
            Ok(v) => out("200 OK", &v),
            Err(e) => done(Err(e)),
        },
        "desk/views/delete" => match super::screens::desk_views::delete(ctx, owner, g("id"), "web") {
            Ok(old) => reply("200 OK", "OK", format!("deleted view {old}")),
            Err(e) => done(Err(e)),
        },
        _ => reply("404 Not Found", "NOT_FOUND", format!("no {path}")),
    }
}

fn val(v: impl Serialize) -> Value {
    serde_json::to_value(v).unwrap_or_default()
}

fn start(p: crate::pending::Pending) -> PendingStart {
    PendingStart {
        action: p.action,
        since: p.since,
        reason: p.reason,
    }
}

fn pending_cards(ctx: &Ctx, mut tab: NeedsTab) -> NeedsTab {
    let ev = working(&ctx.state).unwrap_or_default();
    let back = |f: &str, n| crate::pending::of(&ev, f, n).filter(|p| p.back(ctx.now));
    tab.issues
        .retain(|i| crate::pending::of(&ev, &i.fleet, i.issue).is_none() || back(&i.fleet, i.issue).is_some());
    let asked = crate::events::of_kind(&ev, &["pending-action"]);
    let keys: std::collections::BTreeSet<(String, u64)> =
        asked.iter().filter_map(|e| Some((e.fleet.clone(), e.issue?))).collect();
    let card =
        |(f, n): &&(String, u64)| back(f, *n).is_some() && !tab.issues.iter().any(|i| i.fleet == *f && i.issue == *n);
    let mut st: crate::events::States = (keys.iter().filter(card))
        .filter_map(|k| ev.states.get_key_value(k).map(|(k, v)| (k.clone(), v.clone())))
        .collect();
    for s in st.values_mut() {
        s.last_event = "extend-failed".into();
    }
    tab.issues
        .extend(Server::needs_human(ctx, Config::kept(ctx).ok().as_ref(), &ev, &st));
    for (i, p) in tab
        .issues
        .iter_mut()
        .filter_map(|i| back(&i.fleet, i.issue).map(|p| (i, p)))
    {
        (i.why, i.pending) = (p.why(ctx.now), false);
    }
    tab
}

fn lessons(ctx: &Ctx) -> Lessons {
    let (cfg, ev) = (
        Config::kept(ctx).unwrap_or_default(),
        working(&ctx.state).unwrap_or_default(),
    );
    let st = ev.states.clone();
    let fleet = |(name, fc): (&String, &crate::config::Fleet)| {
        let every = fc.jobs.get("lesson").map_or(0, |j| j.every);
        let off = every == 0;
        let spawn = |e: &&Event| e.kind == "spawn" && e.fleet == *name && e.str("role") == Some("lesson");
        let last = ev.iter().rfind(spawn).and_then(|e| {
            let n = e.issue?;
            let state = st.get(&(name.clone(), n)).map_or("queued".into(), |s| s.state.clone());
            Some(LessonRun {
                issue: n,
                ts: e.ts,
                state,
            })
        });
        LessonFleet {
            fleet: name.clone(),
            lessons: if off { "off" } else { "weekly" }.into(),
            last,
            next: (!off).then(|| crate::jobs::last(ctx, "lesson", name).map_or(ctx.now, |t| t + every)),
        }
    };
    Lessons {
        fleets: cfg.fleet.iter().map(fleet).collect(),
    }
}

fn fields(body: &str) -> BTreeMap<String, String> {
    fn flat(v: Value) -> String {
        match v {
            Value::String(s) => s,
            Value::Bool(b) => if b { "1" } else { "" }.into(),
            Value::Null => String::new(),
            Value::Array(a) => a.into_iter().map(flat).collect::<Vec<_>>().join(","),
            v => v.to_string(),
        }
    }
    serde_json::from_str::<serde_json::Map<String, Value>>(body.trim()).map_or_else(
        |_| form(body.trim()),
        |m| m.into_iter().map(|(k, v)| (k, flat(v))).collect(),
    )
}

fn paired_op(op: &str) -> bool {
    [PAIRED_OPS, LANE_OPS, V1_PAIRED, &writes::NAMES]
        .iter()
        .any(|l| l.contains(&op))
}

fn change(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn crate::runner::Runner,
    c: &crate::propose::ConfigChange,
    op: &str,
) -> Result<String> {
    if op == "config-edit" {
        return crate::propose::edit(ctx, cfg, r, c, "owner");
    }
    crate::propose::file(ctx, cfg, c, &crate::propose::repo_of(c), "web")
}

fn done(r: Result<String>) -> Res {
    r.map_or_else(
        |e| match e.downcast_ref::<Refusal>() {
            Some(r) => reply("409 Conflict", r.code, r.msg.clone()),
            None => reply("400 Bad Request", "ERROR", format!("{e:#}")),
        },
        |m| reply("200 OK", "OK", m),
    )
}

fn about(ctx: &Ctx, f: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let (fleet, n) = (
        f.get("fleet").cloned().unwrap_or_default(),
        f.get("issue").cloned().unwrap_or_default(),
    );
    let title = n.parse().ok().and_then(|n| gh::cached_title(ctx, &fleet, n));
    let text = format!(
        "Let's talk about #{n}{}",
        title.map_or(String::new(), |t| format!(": {t}"))
    );
    BTreeMap::from([
        ("op".into(), "new".into()),
        ("repo".into(), fleet),
        ("text".into(), text),
    ])
}

fn roles(ctx: &Ctx, r: &dyn crate::runner::Runner, fleet: &str) -> Result<Roles> {
    let (cfg, events) = (Config::kept(ctx)?, working(&ctx.state)?);
    let fc = cfg.fleet(fleet)?;
    let c = &cfg.chat;
    let harness = |h: &&str| Harness {
        name: (*h).into(),
        efforts: crate::providers::get(h)
            .efforts()
            .iter()
            .map(ToString::to_string)
            .collect(),
    };
    Ok(Roles {
        fleet: fleet.into(),
        config: super::config_sheet(
            ctx,
            (&cfg, &crate::shed::models::Seen::read(r)),
            fleet,
            fc,
            &events.states,
        ),
        chat: ChatDefaults {
            harness: c.harness.clone(),
            model: c.model.clone(),
            effort: c.effort.clone(),
            harnesses: crate::providers::lane_names().iter().map(harness).collect(),
        },
    })
}

pub(super) fn ask(a: &Event) -> Ask {
    Ask {
        id: a.str("id").unwrap_or_default().into(),
        fleet: a.fleet.clone(),
        issue: a.issue,
        question: a.str("question").unwrap_or_default().into(),
        options: serde_json::from_value(a.val("options").clone()).unwrap_or_default(),
        recommend: a.val("recommend").as_u64(),
        ts: a.ts,
        link: a.str("link").filter(|l| l.starts_with("/screens/")).map(Into::into),
    }
}

pub(super) fn events(ctx: &Ctx, since: u64, until: u64, cap: usize) -> Events {
    let after = crate::events::between(&ctx.state, (since, until), cap.saturating_add(1));
    feed(ctx, &after.unwrap_or_default(), cap)
}

fn events_read(ctx: &Ctx, f: &BTreeMap<String, String>) -> Events {
    if ["before", "n", "step", "fleet"].iter().any(|k| f.contains_key(*k)) {
        return super::screens::events_page(ctx, f);
    }
    let n = |k: &str| f.get(k).and_then(|n| n.parse().ok());
    events(ctx, n("since").unwrap_or(0), n("until").unwrap_or(u64::MAX), 500)
}

pub(super) fn feed(ctx: &Ctx, after: &[Event], cap: usize) -> Events {
    let cfg = Config::kept(ctx).ok();
    let (seq, refresh) = (crate::db::last_seq(&ctx.state), after.len() > cap);
    let mut prs = BTreeMap::new();
    let list = (after.iter().filter(|_| !refresh))
        .map(|e| {
            let fc = cfg.as_ref().and_then(|c| c.fleet.get(&e.fleet));
            let (glyph, tone, text, imp) = words(e, fc.map_or("serial", |f| f.serial_label()));
            let pr = e
                .data
                .get("pr")
                .and_then(|p| p.as_u64().or_else(|| p.as_str()?.parse().ok()));
            let (pr, run) = e.issue.filter(|_| fc.is_some()).map_or((None, None), |n| {
                let pr = pr.or_else(|| {
                    *prs.entry(n)
                        .or_insert_with(|| gh::cached_pr(ctx, &e.fleet, n).at("number").as_u64())
                });
                (pr, pr.is_none().then(|| gh::cached_run(ctx, &e.fleet, n)).flatten())
            });
            let act = match (e.kind.as_str(), tone) {
                ("spawn", _) if e.data.get("check") == Some(&serde_json::json!(true)) => "rev",
                ("spawn", _) => act(e.str("role").unwrap_or_default(), "working"),
                (_, "r") => "blocked",
                (_, "g") => "done",
                _ => "idle",
            };
            Ev {
                seq: e.seq,
                ts: e.ts,
                fleet: e.fleet.clone(),
                issue: e.issue,
                kind: e.kind.clone(),
                data: e.data.clone(),
                k: moment(e).map(String::from),
                glyph: glyph.into(),
                tone: tone.into(),
                text,
                imp,
                act: act.into(),
                coat: e.str("agent").filter(|a| !a.is_empty()).map_or(String::new(), coat),
                plain: plain(e),
                step: super::screens::step(&e.kind).map(String::from),
                opens: super::screens::opens(e, pr),
                pr,
                run,
            }
        })
        .collect();
    Events {
        seq,
        refresh,
        list,
        now: ctx.now,
        more: None,
    }
}

fn roots(ctx: &Ctx, mut tab: crate::api::HostTab) -> crate::api::HostTab {
    let seen = crate::hosts::cached(ctx);
    for c in &mut tab.hosts {
        for r in seen.get(&c.name).map_or(&[][..], |s| &s.roots[..]) {
            let i = usize::from(r.state != "active") + usize::from(r.state == "gone");
            let t = "gam".get(i..=i).unwrap_or("g");
            let free = r.free_gb.map(|g| format!("{g:.0} GB free"));
            c.rows.push(crate::api::Cell {
                k: "root".into(),
                t: t.into(),
                text: r.path.clone(),
                notes: [Some(r.state.clone()), free].into_iter().flatten().collect(),
                ..crate::api::Cell::default()
            });
        }
    }
    tab
}

fn spend(s: &crate::spend::Spend) -> crate::api::Spend {
    serde_json::from_value(json!(s)).unwrap_or_default()
}

impl Server<'_> {
    fn shed_read(&self, ctx: &Ctx, x: &str, f: &BTreeMap<String, String>) -> Res {
        let (cfg, ev) = (Config::kept(ctx), working(&ctx.state));
        match cfg.and_then(|c| Ok((c, ev?))) {
            Ok((c, ev)) if x == "shed" => out("200 OK", &self.shed_rows(ctx, &c, &ev)),
            Ok((c, _)) => {
                let days = f.get("days").and_then(|d| d.parse().ok()).unwrap_or(7);
                out("200 OK", &spend(&crate::spend::read(ctx, &c, &self.r, days)))
            }
            Err(e) => reply("500 Internal Server Error", "ERROR", format!("{e:#}")),
        }
    }
}

impl Server<'_> {
    fn unsaved(&self, ctx: &Ctx, mut tab: crate::api::LanesTab) -> crate::api::LanesTab {
        let events = working(&ctx.state).unwrap_or_default();
        let Ok(cfg) = Config::kept(ctx) else { return tab };
        let all = self.lanes(ctx.now, &cfg, &events, &events.states).unwrap_or_default();
        let r = self.cached(ctx.now, 30);
        let rows = tab
            .sections
            .iter_mut()
            .flat_map(|s| &mut s.repos)
            .flat_map(|g| &mut g.lanes);
        for row in rows {
            let Some(l) = all.iter().find(|l| l.name == row.name) else {
                continue;
            };
            let u = l.unsaved(&r);
            let more = [
                l.root.as_ref().map(|r| format!("root {r}")),
                crate::spawn::unsaved_text(u),
            ];
            for m in more.into_iter().flatten() {
                row.facts = [&row.facts[..], &m]
                    .into_iter()
                    .filter(|p| !p.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
            }
            let (root, dirty, unpushed) = (l.root.clone(), u.map(|u| u.0), u.map(|u| u.1));
            let name = row.name.clone();
            tab.unsaved.push(crate::api::LaneUnsaved {
                name,
                root,
                dirty,
                unpushed,
            });
        }
        tab
    }
}

fn handoffs(events: &[Event], page: &mut Value) {
    let (id, sent) = (
        page["id"].as_str().unwrap_or_default().to_string(),
        crate::orchestrator::forwarded(events),
    );
    let msgs = page["msgs"].as_array_mut().map(std::mem::take).unwrap_or_default();
    let want: std::collections::BTreeSet<_> = msgs.iter().filter_map(|m| m["seq"].as_u64()).collect();
    let at: BTreeMap<_, _> = events
        .iter()
        .filter(|e| want.contains(&e.seq))
        .map(|e| (e.seq, e))
        .collect();
    let got = |e: &Event| {
        let to = |h: &&Event| h.kind == "thread-handoff" && h.str("to") == Some(&id) && h.str("from") == e.str("from");
        events.iter().filter(|h| h.seq < e.seq).rfind(to).map(|h| {
            let is = |c: &&Event| c.kind == "needs-decision" && c.fleet == h.fleet && c.str("id") == h.str("ask");
            let mut h = handoff(events, events.iter().find(is).unwrap_or(h), false);
            h.state = (if sent.contains(&e.seq) {
                "forwarded"
            } else {
                "delivered"
            })
            .into();
            h
        })
    };
    let msgs = msgs.into_iter().map(|mut m| {
        let e = m.at("seq").as_u64().and_then(|s| at.get(&s).copied());
        let h = e.and_then(|e| match (m.at("kind").as_str().unwrap_or_default(), e.kind.as_str()) {
            ("handoff", "thread-handoff") if e.str("ask").is_none() => Some(handoff(events, e, true)),
            ("ask", "needs-decision") if e.data.get("handoff").is_some() => Some(handoff(events, e, true)),
            ("msg", "thread-msg") => got(e),
            _ => None,
        });
        if let Some(h) = h {
            m.put("handoff", serde_json::json!(h));
        }
        m
    });
    page["msgs"] = Value::Array(msgs.collect());
}

pub(super) fn handoff(events: &[Event], o: &Event, folded: bool) -> Handoff {
    let card = o.kind == "needs-decision";
    let (h, from, id) = (
        o.data.get("handoff").unwrap_or(&Value::Null),
        o.str("thread").unwrap_or_default(),
        o.str("id").unwrap_or_default(),
    );
    let s = |k: &str| (if card { h.get(k) } else { o.data.get(k) }).and_then(Value::as_str);
    let s = |k: &str| s(k).unwrap_or_default().to_string();
    let mine = |e: &&Event| e.fleet == o.fleet && e.str("id") == Some(id);
    let sent = |e: &&Event| e.kind == "thread-handoff" && e.str("thread") == Some(from) && e.str("ask") == Some(id);
    let (to, fail) = if card {
        let end = |e: &&Event| matches!(e.kind.as_str(), "decision" | "ask-failed") && mine(e);
        let fail = events.iter().rfind(end).filter(|e| e.kind == "ask-failed");
        let to = events.iter().rfind(sent).and_then(|e| e.str("to"));
        let closed = crate::events::closed(events, o).filter(|_| to.is_none() && fail.is_none());
        (to, fail.and_then(|e| e.str("reason")).or(closed))
    } else {
        (o.str("to"), None)
    };
    let state = match (to, fail) {
        (_, Some(_)) => "failed",
        (Some(_), None) => "delivered",
        (None, None) => "pending",
    };
    let state = if !card && crate::orchestrator::moved(events, o.seq).is_some() {
        "forwarded"
    } else {
        state
    };
    let opts = o.data.get("options").and_then(Value::as_array).into_iter().flatten();
    let rows = opts.zip(h["targets"].as_array().into_iter().flatten()).zip(1..);
    let choices = rows.filter(|_| state == "pending").map(|((t, to), n)| HandoffChoice {
        n,
        text: t.as_str().unwrap_or_default().into(),
        thread: to.as_str().unwrap_or_default().into(),
        op: "answer".into(),
        fleet: o.fleet.clone(),
        id: id.into(),
    });
    let text = s("text");
    Handoff {
        kind: "handoff".into(),
        id: o.seq,
        from: HandoffFrom {
            agent: "conductor".into(),
            thread: from.into(),
            repo: o.fleet.clone(),
        },
        to: to.map_or_else(
            || serde_json::json!({"repo": s("repo"), "pending": true}),
            |t| serde_json::json!(t),
        ),
        title: s("title"),
        summary: text.lines().next().unwrap_or_default().into(),
        text,
        state: state.into(),
        error: fail.map(Into::into),
        folded,
        choices: choices.collect(),
    }
}

fn repo(events: &[Event], fleet: &str) -> RepoThreads {
    use crate::orchestrator::{archived, of, title, unread};
    let ts = events.iter().filter(|t| t.kind == "thread-new" && t.fleet == fleet);
    let mut rows: Vec<_> = ts
        .map(|t| {
            let id = t.str("thread").unwrap_or_default();
            let msg = |e: &&Event| matches!(e.kind.as_str(), "thread-msg" | "needs-decision");
            let last = of(events, id).filter(msg).rfind(|e| e.str("from") != Some("system"));
            let line = last.map_or(String::new(), |e| {
                let who = if e.str("from") == Some("owner") {
                    "you"
                } else {
                    "conductor"
                };
                format!("{who}: {}", e.str("text").or(e.str("question")).unwrap_or_default())
            });
            let ts = last.map_or(t.ts, |e| e.ts);
            (
                id,
                LastLine {
                    line: line.lines().next().unwrap_or_default().into(),
                    ts,
                },
            )
        })
        .collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.1.ts));
    let mut ongoing = true;
    let desk = crate::thread::Registry::read(events);
    let desk = desk.desk(fleet);
    let threads = rows.into_iter().map(|(id, last)| {
        let archived = archived(events, id);
        let lane = of(events, id).rfind(|e| e.kind.starts_with("orchestrator-"));
        let newest = ongoing && !archived;
        ongoing &= !newest;
        RepoThread {
            id: id.into(),
            title: title(events, id).into(),
            last,
            unread: unread(events, id),
            awake: lane.is_some_and(|l| l.kind != "orchestrator-sleep"),
            archived,
            newest,
            desk: desk == Some(id),
        }
    });
    RepoThreads {
        repo: fleet.into(),
        threads: threads.collect(),
    }
}

fn acp_blocks(events: &[crate::shed::proto::Logged]) -> Vec<Block> {
    acp_numbered(events).into_iter().map(|b| b.1).collect()
}

pub(super) fn acp_numbered(events: &[crate::shed::proto::Logged]) -> Vec<(u64, Block)> {
    use crate::shed::proto::EventKind as E;
    let (mut out, mut at): (Vec<Block>, Vec<u64>) = (vec![], vec![]);
    let turn = |out: &[Block]| {
        out.iter()
            .rposition(|b| matches!(b, Block::Prompt { .. }))
            .map_or(0, |i| i + 1)
    };
    for e in events {
        match &e.kind {
            E::Turn { prompt, .. } => out.push(Block::Prompt { text: prompt.clone() }),
            E::Text { text, .. } => match out.last_mut() {
                Some(Block::Reply { markdown }) => markdown.push_str(text),
                _ => out.push(Block::Reply { markdown: text.clone() }),
            },
            E::Reply { text, .. } if !out.iter().skip(turn(&out)).any(|b| matches!(b, Block::Reply { .. })) => {
                out.push(Block::Reply { markdown: text.clone() });
            }
            E::ToolCall {
                id,
                title,
                status,
                kind,
                locations,
                raw_input,
                ..
            } => {
                let was = out
                    .iter_mut()
                    .find(|b| matches!(b, Block::Tool { id: i, .. } if i == id));
                let (old, done) = match &was {
                    Some(Block::Tool { kind, edits, .. }) => (kind.clone(), edits.clone()),
                    _ => (None, None),
                };
                let (title, status, kind) = (title.clone(), status.clone(), kind.clone().or(old));
                let edits = edits_of(kind.as_deref(), locations, raw_input.as_ref()).or(done);
                let t = Block::Tool {
                    id: id.clone(),
                    kind,
                    title_line: String::new(),
                    title,
                    status,
                    edits,
                };
                match was {
                    Some(b) => *b = t,
                    None => out.push(t),
                }
            }
            E::Plan { entries, .. } => {
                let at = turn(&out);
                let p = Block::Plan {
                    entries: entries.clone(),
                };
                match out.iter_mut().skip(at).find(|b| matches!(b, Block::Plan { .. })) {
                    Some(b) => *b = p,
                    None => out.push(p),
                }
            }
            E::ApprovalRequest { id, tool, options, .. } => out.push(Block::Approval {
                request: Some(id.clone()).filter(|i| !i.is_empty()),
                tool: tool.clone(),
                options: options
                    .iter()
                    .map(|o| ApprovalChoice {
                        id: o.id.clone(),
                        name: o.name.clone(),
                        kind: o.kind.clone(),
                    })
                    .collect(),
                answered: None,
            }),
            E::Approved { option, .. } => {
                let open = out.iter_mut().rev().find_map(|b| match b {
                    Block::Approval { answered: a @ None, .. } => Some(a),
                    _ => None,
                });
                if let Some(a) = open {
                    *a = Some(option.clone());
                }
            }
            _ => {}
        }
        at.resize(out.len(), e.seq);
    }
    for b in &mut out {
        match b {
            Block::Prompt { text: t } | Block::Reply { markdown: t } | Block::Approval { tool: t, .. } => {
                *t = lanes::mask(t);
            }
            Block::Tool {
                title,
                title_line,
                edits,
                ..
            } => {
                for e in edits.iter_mut().flatten() {
                    (e.before, e.after) = (lanes::mask(&e.before), lanes::mask(&e.after));
                }
                *title = lanes::mask(title);
                let first = title.lines().next().unwrap_or_default();
                *title_line = first.chars().take(TITLE_LINE).collect();
                if title_line.len() < title.len() {
                    title_line.push('…');
                }
            }
            Block::Plan { .. } => {}
        }
    }
    at.into_iter().zip(out).collect()
}

const TITLE_LINE: usize = 120;

fn edits_of(kind: Option<&str>, at: &[std::path::PathBuf], input: Option<&Value>) -> Option<Vec<Edit>> {
    let input = input.filter(|_| kind == Some("edit"))?;
    let text = |v: &Value, keys: &[&str]| keys.iter().find_map(|k| v.get(*k)?.as_str()).map(String::from);
    let path = text(input, &["file_path", "path"]).or_else(|| Some(at.first()?.display().to_string()))?;
    let one = |v: &Value| {
        Some(Edit {
            path: path.clone(),
            before: text(v, &["old_string", "oldText"]).unwrap_or_default(),
            after: text(v, &["new_string", "newText", "content"])?,
        })
    };
    let all: Vec<Edit> = match input.get("edits").and_then(Value::as_array) {
        Some(many) => many.iter().filter_map(one).collect(),
        None => one(input).into_iter().collect(),
    };
    (!all.is_empty()).then_some(all)
}

pub(crate) fn counts(lanes: &[Lane], only: Option<&str>) -> LaneCounts {
    let mine = |l: &&Lane| only.is_none_or(|f| l.fleet.as_deref() == Some(f));
    let n = |s: &[&str]| {
        lanes
            .iter()
            .filter(mine)
            .filter(|l| s.contains(&l.state.as_str()))
            .count()
    };
    LaneCounts {
        busy: n(&lanes::BUSY),
        waiting_approval: n(&["waiting-approval"]),
        waiting_owner: n(&["waiting-owner"]),
        rate_limited: n(&["rate-limited"]),
    }
}

fn epic_graph_api(ctx: &Ctx, cfg: &Config, ev: &crate::events::Log, p: &str) -> Res {
    let mid = p.trim_start_matches("epics/").trim_end_matches("/graph");
    let Some((fl, n)) = mid
        .split_once('/')
        .and_then(|(fl, n)| Some((fl, n.parse::<u64>().ok()?)))
    else {
        return reply("404 Not Found", "NOT_FOUND", "desk/epics/<fleet>/<parent>/graph");
    };
    if !cfg.fleet.contains_key(fl) {
        return reply("404 Not Found", "NOT_FOUND", format!("no fleet `{fl}`"));
    }
    let epics = crate::epic::open(ctx, ev, &ev.states, fl);
    let Some(epic) = epics.iter().find(|e| e.parent == n) else {
        return reply("404 Not Found", "NOT_FOUND", format!("no open epic #{n} in {fl}"));
    };
    out(
        "200 OK",
        &super::screens::desk_graph::epic_graph(ctx, cfg, ev, fl, epic),
    )
}

fn issue_graph_api(ctx: &Ctx, cfg: &Config, ev: &crate::events::Log, p: &str) -> Res {
    let mid = p
        .strip_prefix("issues/")
        .or_else(|| p.strip_prefix("issue/"))
        .unwrap_or_default()
        .trim_end_matches("/graph");
    let Some((fl, n)) = mid
        .split_once('/')
        .and_then(|(fl, n)| Some((fl, n.parse::<u64>().ok()?)))
    else {
        return reply("404 Not Found", "NOT_FOUND", "desk/issues/<fleet>/<n>/graph");
    };
    if !cfg.fleet.contains_key(fl) {
        return reply("404 Not Found", "NOT_FOUND", format!("no fleet `{fl}`"));
    }
    let graph =
        super::screens::desk_graph::issue_graph(ctx, cfg, ev, fl, n).unwrap_or(super::screens::desk_graph::DepGraph {
            title: format!("Dependencies · #{n}"),
            selected: None,
            nodes: vec![],
            edges: vec![],
            cycles: vec![],
        });
    out("200 OK", &graph)
}

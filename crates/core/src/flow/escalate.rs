use super::episode::{retry, Episode, Level};
use super::Step;
use crate::config::Config;
use crate::drive::Pass;
use crate::events::{append, emit, of_issue, open_asks, working, Event, IssueState};
use crate::runner::Runner;
use crate::thread::route::{routed_to, to_owner};
use anyhow::{Context, Result};
use serde_json::json;
use std::io::Write;

const LIMITS: [&str; 1] = ["STUCK"];

fn log(pass: &Pass, s: &IssueState, kind: &str, d: serde_json::Value) -> Result<()> {
    let e = Event::new(pass.ctx().now, &s.fleet, Some(s.issue), kind, d).passive();
    append(&pass.ctx().state, &e)
}

fn raw<'a>(events: &'a [Event], s: &IssueState, ep: &Episode) -> Option<&'a Event> {
    let mine = of_issue(events, &s.fleet, s.issue);
    (mine.into_iter().rev().take_while(|e| e.ts >= ep.began))
        .find(|e| e.kind == "needs-human" && e.str("row").is_none())
}

fn lane_ask(a: &Event) -> bool {
    a.val("ladder").as_bool() == Some(true)
}

fn card(
    events: &[Event],
    (s, ep, now): (&IssueState, &Episode, u64),
    limits: &crate::config::Limits,
    step: &Step,
    code: Option<&str>,
) -> (String, Vec<String>) {
    let mine = of_issue(events, &s.fleet, s.issue);
    let tried = mine.iter().filter(|e| e.ts >= ep.began && e.kind == "row-tried");
    let lines: Vec<String> = (tried.filter(|e| e.str("row") == Some(&step.row)))
        .map(|e| {
            let at = |k| e.str(k).unwrap_or_default();
            format!("try {} {}: {} {}", e.val("try"), at("action"), at("code"), at("why"))
        })
        .collect();
    let mut last = lines.get(lines.len().saturating_sub(3)..).unwrap_or_default().to_vec();
    if last.is_empty() {
        last.extend(raw(events, s, ep).and_then(|e| e.str("reason")).map(String::from));
    }
    if last.is_empty() {
        let ended = (mine.iter().rev().take_while(|e| e.ts >= ep.began)).find(|e| e.kind == "turn-end");
        let why = ended.and_then(|e| e.str("why")).filter(|w| !w.is_empty());
        last.extend(why.map(|w| code.map_or_else(|| w.to_string(), |c| format!("{c} {w}"))));
    }
    if last.is_empty() {
        last.extend(super::facts::outran(events, s, now, limits));
    }
    if let Some(h) = crate::cut::state::halt(events, &s.fleet, s.issue) {
        let opts = h.choices().into_iter().filter(|c| *c != "force resume");
        return (format!("{}: {}", step.row, h.why), opts.map(String::from).collect());
    }
    let mut opts = vec!["retry".to_string(), "park".to_string()];
    if code.is_some_and(|c| LIMITS.contains(&c)) {
        opts.push("one more round".into());
    }
    (format!("{}: {}", step.row, last.join("; ")), opts)
}

fn cause_of(events: &[Event], s: &IssueState, ep: &Episode, row: &str) -> String {
    let mine = of_issue(events, &s.fleet, s.issue);
    let last = (mine.into_iter().rev().take_while(|e| e.ts >= ep.began))
        .find(|e| e.kind == "row-tried" && e.str("row") == Some(row));
    let code = last.and_then(|e| e.str("code")).unwrap_or("TIMEOUT");
    format!("{row} {code} at {}", ep.head.as_deref().unwrap_or("no head"))
}

fn retried(events: &[Event], s: &IssueState, row: &str, cause: &str) -> bool {
    let asked = |e: &&Event| e.kind == "needs-decision" && e.str("row") == Some(row) && e.str("cause") == Some(cause);
    let answered = |a: &Event| {
        let d = crate::events::ask_event(events, "decision", &s.fleet, a.str("id")?);
        Some(retry(d?.str("choice")?))
    };
    (of_issue(events, &s.fleet, s.issue).into_iter())
        .filter(asked)
        .any(|a| answered(a) == Some(true))
}

/// Raises issue `s`'s row to the level `decide` put `step` at, `code` its last try's refusal: one ask with [retry] and [park] in the issue's orchestrator thread, an owner card only with no desk to reach; a host's refusal raises nothing. The level the issue is at after.
pub fn escalate(
    pass: &Pass,
    cfg: &Config,
    r: &dyn Runner,
    (s, ep): (&IssueState, &Episode),
    step: &Step,
    code: Option<&str>,
) -> Result<Level> {
    let held = code.is_some_and(|c| super::table::class(c) == "held");
    if step.level <= ep.level || held {
        return Ok(ep.level.clone());
    }
    let (_all, ctx, events) = (crate::view::whole(), pass.ctx(), working(&pass.ctx().state)?);
    let code = code.or_else(|| raw(&events, s, ep).and_then(|e| e.str("code")));
    let raw_nh = raw(&events, s, ep);
    if raw_nh.is_some_and(|e| e.str("routed").is_some()) {
        return Ok(ep.level.clone());
    }
    let home = crate::thread::route::first_hop(cfg, &events, (&s.fleet, Some(s.issue)));
    if (home.is_none() || raw_nh.is_some_and(|e| e.str("desk") == Some("owner"))) && raw_nh.is_some() {
        log(
            pass,
            s,
            "row-escalated",
            json!({"row": step.row, "level": "owner", "ask": null, "thread": null}),
        )?;
        return Ok(Level::Owner { card: String::new() });
    }
    let open = open_asks(&events);
    let mine = |e: &&&Event| e.fleet == s.fleet && e.issue == Some(s.issue);
    if open
        .iter()
        .find(mine)
        .is_some_and(|a| a.str("row").is_none() && !lane_ask(a))
    {
        return Ok(ep.level.clone());
    }
    let cause = cause_of(&events, s, ep, &step.row);
    let mine_open = open.iter().find(mine).copied();
    if ep.level == Level::Auto && mine_open.is_none() && retried(&events, s, &step.row, &cause) {
        log(
            pass,
            s,
            "row-retry",
            json!({"row": step.row, "by": "drive", "cause": cause}),
        )?;
        return Ok(Level::Auto);
    }
    let (q, opts) = card(&events, (s, ep, ctx.now), &cfg.limits, step, code);
    let to = home.filter(|_| matches!(step.level, Level::Orchestrator { .. }));
    let (ask, new) = ask_of(pass, cfg, (s, ep), step, mine_open, (&q, &opts, &to, &cause))?;
    let fresh = working(&ctx.state)?;
    let a = crate::events::ask_event(&fresh, "needs-decision", &s.fleet, &ask).context("card not logged")?;
    let at = routed_to(&fresh, a).map(String::from).or(to);
    let level = match reach(pass, cfg, r, step, (a, new, &fresh), at.as_deref(), &ask)? {
        Reach::Held(ask) => return Ok(Level::Orchestrator { ask }),
        Reach::At(level) => level,
    };
    if matches!(level, Level::Owner { .. }) {
        owner_card(pass, cfg, (s, ep, &fresh), (a, at.as_deref()), (code, &q, &step.row))?;
    }
    let d = json!({"row": step.row, "level": level.name(), "ask": ask, "thread": at});
    log(pass, s, "row-escalated", d)?;
    Ok(level)
}

enum Reach {
    At(Level),
    Held(String),
}

fn ask_msg_seq(events: &[Event], t: &str, a: &Event) -> Option<u64> {
    let id = a.str("id")?;
    events
        .iter()
        .rev()
        .find(|e| {
            e.kind == "thread-msg" && e.fleet == a.fleet && e.str("thread") == Some(t) && e.str("lane_ask") == Some(id)
        })
        .map(|e| e.seq)
}

fn ask_held(events: &[Event], t: &str, a: &Event) -> bool {
    let Some(seq) = ask_msg_seq(events, t, a) else {
        return false;
    };
    crate::orchestrator::pending(events, t).is_some_and(|h| h.val("held").as_u64() == Some(seq))
}

fn ask_continued(events: &[Event], t: &str, a: &Event) -> bool {
    let Some(seq) = ask_msg_seq(events, t, a) else {
        return false;
    };
    let held = events
        .iter()
        .rfind(|e| e.kind == "thread-msg" && e.str("thread") == Some(t) && e.val("held").as_u64() == Some(seq));
    let Some(h) = held else {
        return false;
    };
    events.iter().any(|e| {
        e.kind == "thread-continued"
            && e.str("thread") == Some(t)
            && e.val("held").as_u64() == Some(h.seq)
            && e.val("sent") == &json!(true)
    })
}

fn reach(
    pass: &Pass,
    cfg: &Config,
    r: &dyn Runner,
    step: &Step,
    (a, new, fresh): (&Event, bool, &[Event]),
    at: Option<&str>,
    ask: &str,
) -> Result<Reach> {
    let ctx = pass.ctx();
    let ask = ask.to_string();
    let already_sent = |t: &str| {
        if a.str("row").is_some() {
            ask_continued(fresh, t, a)
        } else {
            !new && routed_to(fresh, a).is_some() && !ask_held(fresh, t, a)
        }
    };
    let reached = match (&step.level, at) {
        (Level::Orchestrator { .. }, Some(t)) if already_sent(t) => Ok(()),
        (Level::Orchestrator { .. }, Some(t)) => crate::thread::route::lane_ask(ctx, cfg, r, t, a).map(drop),
        (Level::Orchestrator { .. }, None) => Err(anyhow::anyhow!("no orchestrator thread")),
        _ => Ok(()),
    };
    Ok(match reached {
        Ok(()) if matches!(step.level, Level::Orchestrator { .. }) => Reach::At(Level::Orchestrator { ask }),
        Ok(()) => Reach::At(Level::Owner { card: ask }),
        Err(e) if at.is_some() && crate::accounts::limit_hold(&e) => Reach::Held(ask),
        Err(e) => {
            if let Some(t) = at {
                to_owner(ctx, cfg, t, a, Some(1), &format!("orchestrator not reached: {e:#}"))?;
            }
            Reach::At(Level::Owner { card: ask })
        }
    })
}

fn ask_of(
    pass: &Pass,
    cfg: &Config,
    (s, ep): (&IssueState, &Episode),
    step: &Step,
    open: Option<&Event>,
    (q, opts, to, cause): (&str, &[String], &Option<String>, &str),
) -> Result<(String, bool)> {
    let ctx = pass.ctx();
    Ok(match (&ep.level, open) {
        (Level::Orchestrator { ask }, _) if !ask.is_empty() => (ask.clone(), false),
        (_, Some(a)) => (a.str("id").unwrap_or_default().to_string(), false),
        _ => {
            let d = json!({"question": q, "options": opts, "recommend": 1, "kind": "owner", "row": step.row, "routed": to, "cause": cause});
            let ev = Event::new(ctx.now, &s.fleet, Some(s.issue), "needs-decision", d);
            let key = format!("row:{}:{}:{}:{}", s.fleet, s.issue, step.row, ep.began);
            let ev = crate::events::ask(&ctx.state, cfg, vec![ev], Some(&key))?.pop();
            let id = ev.and_then(|e| e.str("id").map(String::from));
            (id.context("card not logged")?, true)
        }
    })
}

fn owner_card(
    pass: &Pass,
    cfg: &Config,
    (s, ep, fresh): (&IssueState, &Episode, &[Event]),
    (a, at): (&Event, Option<&str>),
    (code, q, row): (Option<&str>, &str, &str),
) -> Result<()> {
    let (ctx, ask) = (pass.ctx(), a.str("id").unwrap_or_default());
    let carded =
        (of_issue(fresh, &s.fleet, s.issue).iter()).any(|e| e.kind == "needs-human" && e.str("ask") == Some(ask));
    if carded {
        return Ok(());
    }
    if let (Some(t), Level::Orchestrator { .. }) = (at, &ep.level) {
        to_owner(ctx, cfg, t, a, (!lane_ask(a)).then_some(1), "escalate_minutes passed")?;
    }
    if lane_ask(a) {
        return Ok(());
    }
    let d = json!({"code": code.unwrap_or("ROW_ESCALATED"), "reason": q, "row": row, "ask": ask});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, &s.fleet, Some(s.issue), "needs-human", d),
    )
}

/// The answer `choice` by `by` to issue `s`'s card on row `row`: [retry] zeroes the row's tries and takes a needs-human issue back out, [one more round] extends (the desk's at any round), [park] parks, a halted release's [resume] or [abort] runs it (the owner's). Whether it applied.
pub fn settle(
    pass: &Pass,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    s: &IssueState,
    (row, choice, by): (&str, &str, &str),
) -> Result<bool> {
    let orchestrator = by.starts_with("orchestrator-");
    let ctx = pass.ctx();
    match choice {
        c if retry(c) => {
            log(pass, s, "row-retry", json!({"row": row, "by": by}))?;
            if s.state == "needs-human" && !crate::cut::state::is_bump_issue(&working(&ctx.state)?, &s.fleet, s.issue) {
                crate::gate::extend_ask(ctx, cfg, r, out, (&s.fleet, s.issue), (true, by))?;
            }
            Ok(true)
        }
        "park" if !orchestrator => {
            crate::gate::park(ctx, cfg, r, out, (&s.fleet, s.issue), by, Some(row)).map(|()| true)
        }
        c @ ("resume" | "abort") if !orchestrator => {
            crate::cut::answer(ctx, cfg, r, out, (&s.fleet, s.issue), (c, "")).map(|_| true)
        }
        "one more round" => crate::gate::extend_ask(ctx, cfg, r, out, (&s.fleet, s.issue), (true, by)).map(|()| true),
        _ => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::table::Owner;
    use crate::runner::Real;
    use crate::Ctx;

    const ROW: &str = "issue/build/lane-ended";

    struct Fx {
        dir: std::path::PathBuf,
        ctx: Ctx,
        cfg: Config,
        s: IssueState,
    }

    struct Stub;

    impl Runner for Stub {
        fn run(&self, _prog: &str, _args: &[String]) -> Result<crate::runner::Out> {
            Ok(crate::runner::Out::default())
        }
        fn run_in(&self, _prog: &str, _args: &[String], input: &str) -> Result<crate::runner::Out> {
            let mut out = String::new();
            for line in input.lines() {
                let req: serde_json::Value = serde_json::from_str(line).unwrap();
                let result = match req["method"].as_str().unwrap_or_default() {
                    "hello" => json!(crate::shed::ours()),
                    "get" => {
                        json!({"name": "orchestrator-t1", "cwd": "/x/f", "cmd": ["sh"], "keep": true, "state": "running", "flow": {"state": "running", "since": 0, "row": "T4"}, "exit": null, "pid": 7, "reported": {"state": "idle"}, "labels": {}})
                    }
                    _ => json!({"ok": true}),
                };
                out += &format!("{}\n", json!({"jsonrpc": "2.0", "id": req["id"], "result": result}));
            }
            Ok(crate::runner::Out {
                code: 0,
                stdout: out,
                stderr: String::new(),
            })
        }
        fn shed(&self) -> Option<crate::shed::Shed> {
            Some(crate::shed::Shed {
                wire: crate::shed::Wire::Connect,
                acp: None,
                policy: String::new(),
            })
        }
    }

    impl Fx {
        fn new(name: &str, thread: bool) -> Fx {
            let dir = std::env::temp_dir().join(format!("drover-escalate-{name}-{}", crate::runner::pid()));
            std::fs::remove_dir_all(&dir).ok();
            std::fs::create_dir_all(&dir).unwrap();
            let ctx = Ctx {
                config: dir.join("fleet.toml"),
                state: dir.join("events.jsonl"),
                worktrees: dir.join("w"),
                exe: "drover".into(),
                now: 10_000,
                home: dir.clone(),
            };
            let s = IssueState {
                fleet: "f".into(),
                issue: 7,
                state: "impl".into(),
                ..IssueState::default()
            };
            let cfg = if thread {
                Config::parse(
                    "[fleet.f]\nrepo = \"o/f\"\nlocal = \"/x/f\"\nintegration = \"staging\"\n\
                     [fleet.f.role.orchestrator]\nharness = \"fake\"\n",
                )
                .unwrap()
            } else {
                Config::default()
            };
            let fx = Fx { dir, ctx, cfg, s };
            if thread {
                fx.add(None, "thread-new", json!({"thread": "t1", "name": "desk"}));
                fx.add(
                    None,
                    "orchestrator-start",
                    json!({"thread": "t1", "agent": "orchestrator-t1"}),
                );
                fx.add(None, "queue", json!({"op": "add", "issues": [7], "thread": "t1"}));
            }
            fx.add(Some(7), "spawn", json!({"role": "impl"}));
            fx
        }

        fn add(&self, n: Option<u64>, kind: &str, d: serde_json::Value) {
            append(&self.ctx.state, &Event::new(self.ctx.now, "f", n, kind, d)).unwrap();
        }

        fn events(&self) -> Vec<Event> {
            working(&self.ctx.state).unwrap().to_vec()
        }

        fn ep(&self) -> Episode {
            Episode::of(&self.events(), &self.s)
        }

        fn up(&self, row: &str, level: Level, code: Option<&str>) -> Level {
            let step = Step {
                row: row.into(),
                owner: Owner::Drive,
                now: crate::flow::Now::Wait,
                tries: 4,
                deadline: crate::flow::Deadline::Holder,
                exit: crate::flow::Exit::Escalate(crate::flow::Rung::Owner),
                expired: false,
                level,
                say: String::new(),
                backoff: false,
            };
            let pass = Pass::test(&self.ctx, "f");
            escalate(&pass, &self.cfg, &Stub, (&self.s, &self.ep()), &step, code).unwrap()
        }

        fn count(&self, kind: &str) -> usize {
            self.events().iter().filter(|e| e.kind == kind).count()
        }

        fn last(&self, kind: &str) -> Event {
            self.events().into_iter().rfind(|e| e.kind == kind).unwrap()
        }
    }

    impl Drop for Fx {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    fn orch() -> Level {
        Level::Orchestrator { ask: String::new() }
    }

    fn owner() -> Level {
        Level::Owner { card: String::new() }
    }

    #[test]
    fn a_row_out_of_tries_goes_to_its_thread_once_then_to_the_owner_as_one_card() {
        let fx = Fx::new("ladder", true);
        let try_ =
            json!({"row": ROW, "try": 3, "action": "respawn", "outcome": "failed", "code": "EXIT", "why": "lane died"});
        fx.add(Some(7), "row-tried", try_);
        let at = fx.up(ROW, orch(), Some("EXIT"));
        let ask = fx.last("needs-decision");
        let id = ask.str("id").unwrap().to_string();
        assert_eq!(at, Level::Orchestrator { ask: id.clone() });
        assert_eq!((ask.str("routed"), ask.str("row")), (Some("t1"), Some(ROW)));
        assert_eq!(*ask.val("options"), json!(["retry", "park"]));
        assert!(ask
            .str("question")
            .unwrap()
            .starts_with("issue/build/lane-ended: try 3 respawn: EXIT lane died"));
        let msg = fx.last("thread-msg");
        assert_eq!(msg.str("thread"), Some("t1"));
        assert!(msg.str("text").unwrap().contains(&id));
        let e = fx.last("row-escalated");
        assert_eq!(
            (e.str("level"), e.str("ask"), e.str("thread")),
            (Some("orchestrator"), Some(id.as_str()), Some("t1"))
        );
        assert_eq!(fx.count("needs-human"), 0);

        assert_eq!(
            fx.up(ROW, orch(), Some("EXIT")),
            at,
            "the same level twice raises nothing"
        );
        assert_eq!((fx.count("needs-decision"), fx.count("row-escalated")), (1, 1));

        let card = fx.up(ROW, owner(), Some("EXIT"));
        assert_eq!(card, Level::Owner { card: id.clone() });
        assert_eq!(fx.count("needs-decision"), 1, "the thread's ask is the card");
        assert_eq!(fx.last("ask-owner").str("id"), Some(id.as_str()));
        let nh = fx.last("needs-human");
        assert_eq!((nh.str("row"), nh.str("code")), (Some(ROW), Some("EXIT")));
        assert_eq!(fx.last("row-escalated").str("level"), Some("owner"));
        assert_eq!(fx.up(ROW, owner(), Some("EXIT")), card);
        assert_eq!(
            (fx.count("needs-human"), fx.count("row-escalated")),
            (1, 2),
            "never a second card"
        );
    }

    #[test]
    fn with_no_orchestrator_thread_the_owner_gets_the_card_and_a_second_row_adds_to_it() {
        let fx = Fx::new("no-thread", false);
        let at = fx.up(ROW, orch(), Some("STUCK"));
        let ask = fx.last("needs-decision");
        let id = ask.str("id").unwrap().to_string();
        assert_eq!(at, Level::Owner { card: id.clone() });
        assert_eq!(ask.str("routed"), None);
        assert_eq!(*ask.val("options"), json!(["retry", "park", "one more round"]));
        assert_eq!(fx.last("needs-human").str("row"), Some(ROW));

        let other = "issue/build/pr-closed";
        let mut s = fx.s.clone();
        s.state = "impl".into();
        let step = Step {
            row: other.into(),
            owner: Owner::Drive,
            now: crate::flow::Now::Wait,
            tries: 4,
            deadline: crate::flow::Deadline::Holder,
            exit: crate::flow::Exit::Escalate(crate::flow::Rung::Owner),
            expired: false,
            level: owner(),
            say: String::new(),
            backoff: false,
        };
        let pass = Pass::test(&fx.ctx, "f");
        escalate(&pass, &fx.cfg, &Real, (&s, &Episode::default()), &step, None).unwrap();
        assert_eq!(
            (fx.count("needs-decision"), fx.count("needs-human")),
            (1, 1),
            "one open card per issue"
        );
        let e = fx.last("row-escalated");
        assert_eq!((e.str("row"), e.str("ask")), (Some(other), Some(id.as_str())));
    }

    #[test]
    fn a_routed_lane_blocked_ask_unanswered_past_escalate_minutes_rewakes_the_desk_once_and_never_the_owner() {
        let fx = Fx::new("rewake", true);
        let row = "issue/build/lane-blocked";
        let at = fx.up(row, orch(), Some("TURN_BLOCKED"));
        let ask = fx.last("needs-decision");
        let id = ask.str("id").unwrap().to_string();
        assert_eq!(at, Level::Orchestrator { ask: id.clone() });
        assert_eq!((ask.str("routed"), ask.str("row")), (Some("t1"), Some(row)));

        let wait = fx.cfg.limits.escalate_minutes * 60;
        let mut out = Vec::new();
        let early = Ctx {
            now: fx.ctx.now + wait - 1,
            ..fx.ctx.clone()
        };
        crate::thread::route::escalate_timeouts(&early, &fx.cfg, &Stub, &mut out, None).unwrap();
        assert_eq!(fx.count("desk-rewake"), 0, "not before escalate_minutes");

        let late = Ctx {
            now: fx.ctx.now + wait,
            ..fx.ctx.clone()
        };
        crate::thread::route::escalate_timeouts(&late, &fx.cfg, &Stub, &mut out, None).unwrap();
        let woke = fx.last("desk-rewake");
        assert_eq!(
            (woke.str("thread"), woke.str("key")),
            (Some("t1"), Some(format!("ask:{id}").as_str()))
        );
        assert!(fx
            .events()
            .iter()
            .any(|e| e.kind == "thread-msg" && e.str("text").is_some_and(|t| t.contains("reminder"))));

        let later = Ctx {
            now: fx.ctx.now + 3 * wait,
            ..fx.ctx.clone()
        };
        crate::thread::route::escalate_timeouts(&later, &fx.cfg, &Stub, &mut out, None).unwrap();
        assert_eq!(fx.count("desk-rewake"), 1, "reminded once");
        assert_eq!(fx.up(row, orch(), Some("TURN_BLOCKED")), at, "the row stays the desk's");
        for kind in ["ask-owner", "needs-human", "needs-human-owner"] {
            assert_eq!(fx.count(kind), 0, "{kind}: no owner card");
        }
    }

    #[test]
    fn a_lane_blocked_card_carries_the_lanes_why_and_code_on_the_thread_line_the_owner_card_and_the_ask() {
        let fx = Fx::new("blocked-why", true);
        let row = "issue/build/lane-blocked";
        let why = "needs a signing key the owner holds";
        fx.add(
            Some(7),
            "turn-end",
            json!({"state": "blocked", "why": why, "role": "impl"}),
        );
        fx.up(row, orch(), Some("TURN_BLOCKED"));
        let q = fx.last("needs-decision").str("question").unwrap().to_string();
        assert!(q.contains(why) && q.contains("TURN_BLOCKED"), "{q}");
        assert!(fx.last("thread-msg").str("text").unwrap().contains(why));
        fx.up(row, owner(), Some("TURN_BLOCKED"));
        let nh = fx.last("needs-human");
        assert!(nh.str("reason").unwrap().contains(why));
        assert_eq!(nh.str("code"), Some("TURN_BLOCKED"));
    }

    fn at(fx: &Fx, ts: u64, kind: &str, d: serde_json::Value) {
        append(&fx.ctx.state, &Event::new(ts, "f", Some(7), kind, d)).unwrap();
    }

    fn nudged_twice(name: &str) -> Fx {
        let mut fx = Fx::new(name, true);
        fx.s.build = Some("impl".into());
        fx.s.lanes.insert("impl".into(), "f-impl-7".into());
        at(&fx, 9000, "spawn", json!({"role": "impl", "agent": "f-impl-7"}));
        at(
            &fx,
            9100,
            "turn-end",
            json!({"state": "done", "role": "impl", "sha": null}),
        );
        at(
            &fx,
            9200,
            "turn-prompted",
            json!({"agent": "f-impl-7", "state": "done", "sent": true}),
        );
        at(
            &fx,
            9300,
            "turn-end",
            json!({"state": "done", "role": "impl", "sha": null}),
        );
        fx
    }

    #[test]
    fn a_lane_blocked_ask_with_no_turn_why_carries_the_turns_text_never_an_empty_reason() {
        let fx = nudged_twice("blocked-text");
        fx.up(crate::events::LANE_BLOCKED, orch(), None);
        let q = fx.last("needs-decision").str("question").unwrap().to_string();
        assert_eq!(q, "issue/build/lane-blocked: done again with nothing pushed");
    }

    #[test]
    fn a_passing_turn_done_at_a_pushed_head_supersedes_the_open_lane_blocked_ask_and_its_card() {
        let fx = nudged_twice("blocked-superseded");
        fx.up(crate::events::LANE_BLOCKED, orch(), None);
        let ask = fx.last("needs-decision");
        assert_eq!(crate::events::open_asks(&fx.events()).len(), 1);
        at(
            &fx,
            9400,
            "turn-end",
            json!({"state": "working", "role": "impl", "sha": null}),
        );
        assert_eq!(
            crate::events::open_asks(&fx.events()).len(),
            1,
            "a turn with no head ends nothing"
        );
        let head = "a".repeat(40);
        at(
            &fx,
            9500,
            "turn-end",
            json!({"state": "done", "role": "impl", "sha": head}),
        );
        let events = fx.events();
        assert!(crate::events::open_asks(&events).is_empty(), "the desk card clears");
        let ask = events.iter().find(|e| e.seq == ask.seq).unwrap();
        assert_eq!(crate::events::closed(&events, ask), Some("closed: superseded"));
    }

    #[test]
    fn a_start_the_host_refuses_raises_no_ask_no_thread_line_and_no_card() {
        let fx = Fx::new("held", true);
        assert_eq!(fx.up("issue/queued/start", owner(), Some("HOST_BUSY")), Level::Auto);
        for kind in [
            "needs-decision",
            "thread-msg",
            "needs-human",
            "row-escalated",
            "ask-owner",
        ] {
            assert_eq!(fx.count(kind), 0, "{kind}");
        }
    }

    #[test]
    fn the_desk_retries_and_extends_a_row_at_any_try_and_only_the_owner_parks() {
        let fx = Fx::new("retry", true);
        fx.add(
            Some(7),
            "row-tried",
            json!({"row": ROW, "try": 3, "outcome": "final", "code": "EXIT"}),
        );
        let pass = Pass::test(&fx.ctx, "f");
        let mut out = Vec::new();
        let mut go =
            |choice: &str, by: &str| settle(&pass, &fx.cfg, &Real, &mut out, &fx.s, (ROW, choice, by)).unwrap();
        assert!(go("retry", "orchestrator-t1"));
        assert_eq!(fx.ep().tries.get(ROW), None);
        assert!(go("retry", "orchestrator-t1"), "a second desk retry is the desk's too");
        assert_eq!(fx.count("row-retry"), 2);
        assert!(!go("park", "orchestrator-t1"), "parking stays the owner's");
        assert!(go("retry", "owner"));
        assert_eq!(fx.last("row-retry").str("by"), Some("owner"));
    }

    #[test]
    fn an_answered_retry_with_the_same_cause_at_the_same_head_files_no_new_ask() {
        let mut fx = Fx::new("retry-cause", true);
        let failed = |code: &str| json!({"row": ROW, "try": 3, "action": "record", "outcome": "failed", "code": code});
        fx.add(Some(7), "row-tried", failed("ERROR"));
        fx.up(ROW, orch(), Some("ERROR"));
        let id = fx.last("needs-decision").str("id").unwrap().to_string();
        fx.ctx.now += 60;
        fx.add(Some(7), "decision", json!({"id": id, "choice": "retry", "by": "owner"}));
        fx.add(Some(7), "row-retry", json!({"row": ROW, "by": "owner"}));
        fx.add(Some(7), "row-tried", failed("ERROR"));
        assert_eq!(fx.up(ROW, orch(), Some("ERROR")), Level::Auto);
        assert_eq!(
            fx.count("needs-decision"),
            1,
            "the same cause is retried, not asked again"
        );
        assert_eq!(fx.last("row-retry").str("by"), Some("drive"));
        fx.ctx.now += 60;
        fx.add(Some(7), "row-tried", failed("EXIT"));
        assert!(matches!(fx.up(ROW, orch(), Some("EXIT")), Level::Orchestrator { .. }));
        assert_eq!(fx.count("needs-decision"), 2, "a new cause is asked");
    }

    struct HoldStub {
        limited: std::sync::atomic::AtomicBool,
        sends: std::sync::atomic::AtomicUsize,
    }

    impl HoldStub {
        fn new() -> Self {
            Self {
                limited: std::sync::atomic::AtomicBool::new(true),
                sends: std::sync::atomic::AtomicUsize::new(0),
            }
        }
        fn sends(&self) -> usize {
            self.sends.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl Runner for HoldStub {
        fn run(&self, _prog: &str, _args: &[String]) -> Result<crate::runner::Out> {
            Ok(crate::runner::Out::default())
        }
        fn run_in(&self, _prog: &str, _args: &[String], input: &str) -> Result<crate::runner::Out> {
            let limited = self.limited.load(std::sync::atomic::Ordering::SeqCst);
            let mut out = String::new();
            for line in input.lines() {
                let req: serde_json::Value = serde_json::from_str(line).unwrap();
                let line_out = match req["method"].as_str().unwrap_or_default() {
                    "hello" => json!({"jsonrpc": "2.0", "id": req["id"], "result": crate::shed::ours()}),
                    "agents" => json!({
                        "jsonrpc": "2.0",
                        "id": req["id"],
                        "result": [{"id": "fake-acp", "provider": {"agent": "fake"}, "installed": {"version": "1", "cmd": ["fake-acp"]}}]
                    }),
                    "account.ls" => {
                        let accts = if limited {
                            json!([{"provider": "fake", "name": "work", "state": "limited", "flow": {"state": "at_limit", "since": 0, "row": "A4"}, "limited_until": 13300}])
                        } else {
                            json!([{"provider": "fake", "name": "work", "state": "ready", "flow": {"state": "signed_in", "since": 0, "row": "A1"}}])
                        };
                        json!({"jsonrpc": "2.0", "id": req["id"], "result": accts})
                    }
                    "get" => json!({
                        "jsonrpc": "2.0",
                        "id": req["id"],
                        "error": crate::shed::proto::RpcError::new(crate::shed::proto::ErrorCode::NoSuchTerminal, "orchestrator-t1")
                    }),
                    "read" => {
                        json!({"jsonrpc": "2.0", "id": req["id"], "result": {"text": "", "events": [], "cursor": {"seq": 0, "screen": 0}}})
                    }
                    "send" => {
                        self.sends.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        json!({"jsonrpc": "2.0", "id": req["id"], "result": {"ok": true}})
                    }
                    _ => json!({"jsonrpc": "2.0", "id": req["id"], "result": {"ok": true}}),
                };
                out += &format!("{line_out}\n");
            }
            Ok(crate::runner::Out {
                code: 0,
                stdout: out,
                stderr: String::new(),
            })
        }
        fn shed(&self) -> Option<crate::shed::Shed> {
            Some(crate::shed::Shed {
                wire: crate::shed::Wire::Connect,
                acp: Some("fake-acp".into()),
                policy: String::new(),
            })
        }
    }

    #[test]
    fn a_usage_limit_hold_on_the_desk_orchestrator_waits_and_delivers_when_cleared() {
        let mut fx = Fx::new("limit-hold", true);
        fx.cfg = Config::parse(&format!(
            "[runtime]\nkind = \"shed-acp\"\nacp = \"fake-acp\"\n\
             [fleet.f]\nrepo = \"o/f\"\nlocal = \"{}\"\nintegration = \"staging\"\naccount = \"work\"\n\
             [fleet.f.role.orchestrator]\nharness = \"fake\"\nagent = \"fake-acp\"\n",
            fx.dir.display()
        ))
        .unwrap();
        let stub = HoldStub::new();
        let step = Step {
            row: ROW.into(),
            owner: Owner::Drive,
            now: crate::flow::Now::Wait,
            tries: 4,
            deadline: crate::flow::Deadline::Holder,
            exit: crate::flow::Exit::Escalate(crate::flow::Rung::Owner),
            expired: false,
            level: orch(),
            say: String::new(),
            backoff: false,
        };
        let pass = Pass::test(&fx.ctx, "f");
        let at = escalate(&pass, &fx.cfg, &stub, (&fx.s, &fx.ep()), &step, Some("EXIT")).unwrap();
        let ask = fx.last("needs-decision");
        let id = ask.str("id").unwrap().to_string();
        assert_eq!(at, Level::Orchestrator { ask: id.clone() });
        assert_eq!(fx.count("ask-owner"), 0, "must not escalate to owner on usage limit");
        assert_eq!(fx.count("needs-human"), 0, "must not emit needs-human on usage limit");
        assert_eq!(stub.sends(), 0, "orchestrator did not receive message while limited");

        stub.limited.store(false, std::sync::atomic::Ordering::SeqCst);
        let at2 = escalate(&pass, &fx.cfg, &stub, (&fx.s, &fx.ep()), &step, Some("EXIT")).unwrap();
        assert_eq!(at2, Level::Orchestrator { ask: id.clone() });
        assert_eq!(stub.sends(), 1, "desk orchestrator receives ask once limit clears");
        assert_eq!(fx.count("ask-owner"), 0);
        assert_eq!(fx.count("needs-human"), 0);
        assert_eq!(fx.count("needs-decision"), 1);
        let routed: Vec<_> = fx
            .events()
            .into_iter()
            .filter(|e| e.kind == "thread-msg" && e.str("lane_ask") == Some(id.as_str()))
            .collect();
        assert_eq!(routed.len(), 1, "no duplicate lane_ask thread-msg: {routed:?}");
        assert_eq!(fx.last("row-escalated").str("level"), Some("orchestrator"));
    }
}

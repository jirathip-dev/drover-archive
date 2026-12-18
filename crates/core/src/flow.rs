pub mod act;
pub mod board;
pub mod chart;
pub mod decide;
pub mod episode;
pub mod escalate;
pub mod facts;
pub mod shadow;
pub mod table;

#[cfg(kani)]
mod laws;

pub use board::Board;
pub use decide::{decide, Clock, Deadline, Exit, Hold, Now, Release, Rung, Step};
pub use episode::Episode;
pub use facts::Cond;
pub use table::{table, Table};

/// `drover waiting --flow`'s line under issue `s`: its state, condition and row, and each fact's evidence.
pub fn line(seen: Option<&facts::Seen>, s: Option<&crate::events::IssueState>) -> anyhow::Result<String> {
    let (Some(seen), Some(s)) = (seen, s) else {
        return Ok(String::new());
    };
    let (cond, why) = seen.cond(s, &seen.episode(s));
    let name = s.state.split(['(', '+']).next().unwrap_or_default();
    let file = table()?
        .flow("issue")
        .and_then(|f| f.files.iter().find(|x| x.states.iter().any(|n| n == name)));
    let row = file.and_then(|f| f.row(&cond)).map_or("no row", |r| r.id.as_str());
    let step = seen.board().step(&s.fleet, s.issue);
    let tail = step.map_or(" · deadline none · exit none · hold none".into(), |st| {
        st.shown(seen.now())
    });
    Ok(format!("\n  flow: {name} · {cond} · {row} ({}){tail}", why.join("; ")))
}

pub(crate) const BASE_RED: &str = "BASE_RED";

fn known(cfg: &crate::config::Config, fleet: &str) -> bool {
    cfg.fleet.contains_key(fleet)
}

impl Step {
    /// The step as a waiting line: the row's text, then what holds it or who has it after the ladder.
    pub fn said(&self) -> String {
        let by = match &self.level {
            episode::Level::Auto => String::new(),
            l => format!(" · with the {}", l.name()),
        };
        match self.now.hold() {
            Some(h) if h.why.is_empty() => format!("{}: {}{by}", self.say, h.code),
            Some(h) => format!("{}: {} {}{by}", self.say, h.code, h.why),
            None => format!("{}{by}", self.say),
        }
    }

    /// A start waiting out its retry backoff: today's spawn path runs it, refused by the same backoff.
    pub fn backoff(&self) -> bool {
        self.backoff && self.now == Now::Wait
    }

    /// `Waiting.who` for the step's owner.
    pub fn who(&self) -> &'static str {
        if self.now.hold().is_some_and(|h| h.code == BASE_RED) {
            return "ci";
        }
        match self.owner {
            table::Owner::Ci if self.now.due().is_some() => "drive",
            table::Owner::Ci => "ci",
            table::Owner::Drive => "drive",
            table::Owner::Lane => "none",
            table::Owner::Orchestrator | table::Owner::Owner => "owner",
        }
    }
}

/// Each waiting row but a job lane's (drive runs those as today) takes its line from the issue's step (#2085): the row's text, its owner; a command only when drive's own next step is the one the row runs, or the owner holds both.
pub fn said(ctx: &crate::Ctx, cfg: &crate::config::Config, rows: &mut [crate::waiting::Waiting]) -> anyhow::Result<()> {
    if !rows.iter().any(|w| known(cfg, &w.fleet)) {
        return Ok(());
    }
    let seen = facts::Seen::load(ctx, cfg)?;
    let st = crate::events::fold(seen.events());
    for w in rows.iter_mut().filter(|w| known(cfg, &w.fleet)) {
        if crate::jobs::role(seen.events(), &w.fleet, w.issue).is_some() || shadow::blocked_by(w) {
            continue;
        }
        let Some(step) = seen.board().step(&w.fleet, w.issue) else {
            continue;
        };
        let s = st.get(&(w.fleet.clone(), w.issue));
        let today = said_head(&seen, s, step, w);
        let due = step.now.due().filter(|_| step.now.hold().is_none());
        said_refusals(&seen, s, step, w, due);
        said_tail(seen.events(), s, step, w, (due, &today));
        said_halt(seen.events(), w);
    }
    Ok(())
}

fn said_halt(events: &[crate::events::Event], w: &mut crate::waiting::Waiting) {
    let Some(h) = crate::cut::state::halt(events, &w.fleet, w.issue).filter(|h| h.code.is_some()) else {
        return;
    };
    w.next_cmd = Some(format!("drover release {} resume", w.fleet));
    w.what = format!("{}: {}", w.what, h.why);
}

fn said_head(
    seen: &facts::Seen<'_>,
    s: Option<&crate::events::IssueState>,
    step: &Step,
    w: &mut crate::waiting::Waiting,
) -> String {
    if step.who() != w.who || step.now.due().is_none() && w.who != "owner" && !step.backoff() {
        w.next_cmd = None;
    }
    if w.next_cmd.is_none() && step.who() == "drive" {
        let pass = || crate::promise::Say::Pass(String::new()).line();
        w.next_cmd = Some(check_spawn(seen, s, step).unwrap_or_else(pass));
    }
    let today = std::mem::take(&mut w.what);
    (w.who, w.what) = (step.who(), step.said());
    if let Some(h) = step.now.hold().filter(|h| h.why.is_empty()) {
        let mine = |e: &&crate::events::Event| e.is("driven", &w.fleet, w.issue) && e.str("code") == Some(&h.code);
        if let Some(r) = seen.events().iter().rev().find(mine).and_then(|e| e.str("result")) {
            w.what = format!("{} ({})", w.what, r.split_once(": ").map_or(r, |p| p.1));
        }
    }
    today
}

fn check_spawn(seen: &facts::Seen<'_>, s: Option<&crate::events::IssueState>, step: &Step) -> Option<String> {
    let tail = match step.now.due()? {
        table::Action::SpawnCheck => "",
        table::Action::RespawnCheck => " --supersede",
        _ => return None,
    };
    let s = s?;
    let role = seen.episode(s).roles.1;
    Some(format!("drover spawn {} {} {role}{tail}", s.fleet, s.issue))
}

fn said_refusals(
    seen: &facts::Seen<'_>,
    s: Option<&crate::events::IssueState>,
    step: &Step,
    w: &mut crate::waiting::Waiting,
    due: Option<table::Action>,
) {
    if let Some(r) = due.and_then(|a| refused(seen.events(), w, a)) {
        w.what = format!("{}: {r}", w.what);
    }
    if let Some(code) = s.and_then(|s| facts::refused(seen.events(), s)) {
        w.what = format!("{}: {code}", w.what);
    }
    let lane = s
        .and_then(|s| s.lane.as_deref())
        .and_then(|l| crate::events::last_spawn(seen.events(), l));
    let down = lane.and_then(|sp| crate::breaker::says(seen.events(), crate::breaker::host(sp)));
    if let Some(d) = down.filter(|_| due.is_some_and(table::Action::starts) || step.backoff()) {
        w.what = format!("{}: {d}", w.what);
    }
}

fn said_tail(
    events: &[crate::events::Event],
    s: Option<&crate::events::IssueState>,
    step: &Step,
    w: &mut crate::waiting::Waiting,
    (due, today): (Option<table::Action>, &str),
) {
    let target = s
        .and_then(|s| crate::waiting::open_wait(events, s))
        .and_then(|t| t.str("on"));
    let held = today.starts_with(crate::waiting::HELD_UNTIL);
    let handoff = due == Some(table::Action::HandOff) && today.starts_with(crate::design::HANDOFF);
    let failed = s
        .filter(|_| due == Some(table::Action::HandOff))
        .and_then(|s| crate::design::failed(events, s));
    let on = target.map(String::from).or(held.then(|| today.to_string()));
    if let Some(on) = on.filter(|_| due == Some(table::Action::AwaitTarget)) {
        w.what = format!("{}: {on}", w.what);
    } else if let Some(why) = failed {
        w.what = format!(
            "{}: {} failed, retried each pass: {why}",
            w.what,
            crate::design::HANDOFF
        );
    } else if handoff {
        w.what = format!("{}: {today}", w.what);
    } else if let Some(at) = (today.find(crate::heavy::HEAVY_SLOT))
        .or_else(|| today.find(&format!(" · {}", crate::pipelines::run::DISK_WAIT)))
        .filter(|_| step.who() == "ci")
    {
        w.what = format!("{}{}", w.what, &today[at..]);
    }
    if let Some(h) = crate::hang::tag(today) {
        w.what = w.what.replacen("working", h, 1);
    }
    if let Some(t) = crate::fast::tail(today) {
        w.what += t;
    }
}

fn refused(events: &[crate::events::Event], w: &crate::waiting::Waiting, a: table::Action) -> Option<String> {
    use table::Action;
    let steps: &[&str] = match a {
        Action::Merge => &["merge"],
        Action::Record | Action::Reconcile => &["verdict"],
        Action::SpawnCheck | Action::RespawnCheck | Action::NoChange => &["review"],
        Action::Start => &["start"],
        Action::SpawnBuild | Action::Respawn | Action::Move | Action::Repair => &["respawn", "fix"],
        Action::Update => &["conflict"],
        _ => return None,
    };
    let mine = |e: &&crate::events::Event| {
        ["driven", "spawn", "runtime-cleared"]
            .iter()
            .any(|k| e.is(k, &w.fleet, w.issue))
    };
    let slot = ["SPAWN_PENDING", "SPAWN_BACKOFF", "EXIT", "ERROR"];
    let e = (events.iter().filter(mine)).rfind(|e| !e.str("code").is_some_and(|c| slot.contains(&c)))?;
    let code = e
        .str("code")
        .filter(|_| e.str("step").is_some_and(|x| steps.contains(&x)))?;
    let why = e.str("result").unwrap_or_default();
    Some(
        format!("{code} {}", why.split_once(": ").map_or(why, |p| p.1))
            .trim_end()
            .into(),
    )
}

thread_local! {
    static BOARD: std::cell::RefCell<Option<(u64, Board)>> = const { std::cell::RefCell::new(None) };
}

/// `check` raises an issue alert only from its row (#2085): `stall` and `ready-unmerged` once the row's deadline passed, `orphan-issue` for an issue no row holds.
pub fn alert(ctx: &crate::Ctx, cfg: &crate::config::Config, s: &crate::events::IssueState) -> bool {
    if !known(cfg, &s.fleet) {
        return true;
    }
    BOARD.with_borrow_mut(|b| {
        if b.as_ref().is_none_or(|x| x.0 != ctx.now) {
            let board = facts::Seen::load(ctx, cfg).map(|seen| seen.board().clone());
            *b = Some((ctx.now, board.unwrap_or_default()));
        }
        let step = b.as_ref().and_then(|x| x.1.step(&s.fleet, s.issue));
        step.is_none_or(|st| st.expired)
    })
}

pub(crate) fn thread_first(cfg: &crate::config::Config, fleet: &str) -> bool {
    known(cfg, fleet)
}

pub(crate) fn threaded(state: &std::path::Path, cfg: &crate::config::Config, ev: &crate::events::Event) -> bool {
    thread_first(cfg, &ev.fleet)
        && crate::events::working(state)
            .is_ok_and(|events| crate::thread::route::first_hop(cfg, &events, (&ev.fleet, ev.issue)).is_some())
}

pub(crate) fn ruled(ctx: &crate::Ctx, cfg: &crate::config::Config, s: &crate::events::IssueState, kind: &str) -> bool {
    !matches!(kind, "stall" | "ready-unmerged" | "orphan") || alert(ctx, cfg, s)
}

/// `waiting::guarded`'s issues `check` may call orphaned: only those past their row's deadline.
pub fn guarded(
    ctx: &crate::Ctx,
    cfg: &crate::config::Config,
    events: &[crate::events::Event],
) -> Vec<crate::events::IssueState> {
    let mut all = crate::waiting::guarded(events, cfg);
    all.retain(|s| ruled(ctx, cfg, s, "orphan"));
    all
}

/// `drover waiting`'s rows of `fleet` (all fleets: none), each with its step's line.
pub fn rows(
    ctx: &crate::Ctx,
    cfg: &crate::config::Config,
    rows: &mut Vec<crate::waiting::Waiting>,
    fleet: Option<&str>,
) -> anyhow::Result<()> {
    crate::fast::rows(ctx, cfg, rows)?;
    rows.retain(|w| fleet.is_none_or(|f| f == w.fleet));
    said(ctx, cfg, rows)
}

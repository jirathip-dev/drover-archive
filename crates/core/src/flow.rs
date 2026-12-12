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

fn on(cfg: &crate::config::Config, fleet: &str) -> bool {
    cfg.fleet
        .get(fleet)
        .is_some_and(|f| f.engine == crate::config::Engine::On)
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

/// Under `flow = "on"` each waiting row but a job lane's (drive runs those as today) takes its line from the issue's step (#2085): the row's text, its owner; a command only when drive's own next step is the one the row runs, or the owner holds both.
pub fn said(ctx: &crate::Ctx, cfg: &crate::config::Config, rows: &mut [crate::waiting::Waiting]) -> anyhow::Result<()> {
    if !rows.iter().any(|w| on(cfg, &w.fleet)) {
        return Ok(());
    }
    let seen = facts::Seen::load(ctx, cfg)?;
    for w in rows.iter_mut().filter(|w| on(cfg, &w.fleet)) {
        if crate::jobs::role(seen.events(), &w.fleet, w.issue).is_some() {
            continue;
        }
        let Some(step) = seen.board().step(&w.fleet, w.issue) else {
            continue;
        };
        if step.who() != w.who || step.now.due().is_none() && w.who != "owner" {
            w.next_cmd = None;
        }
        (w.who, w.what) = (step.who(), step.said());
    }
    Ok(())
}

thread_local! {
    static BOARD: std::cell::RefCell<Option<(u64, Board)>> = const { std::cell::RefCell::new(None) };
}

/// Under `flow = "on"` `check` raises an issue alert only from its row (#2085): `stall` and `ready-unmerged` once the row's deadline passed, `orphan-issue` for an issue no row holds; other engines as before.
pub fn alert(ctx: &crate::Ctx, cfg: &crate::config::Config, s: &crate::events::IssueState) -> bool {
    if !on(cfg, &s.fleet) {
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
    on(cfg, fleet)
}

pub(crate) fn threaded(state: &std::path::Path, cfg: &crate::config::Config, ev: &crate::events::Event) -> bool {
    thread_first(cfg, &ev.fleet)
        && crate::events::working(state)
            .is_ok_and(|events| crate::thread::route::first_hop(cfg, &events, (&ev.fleet, ev.issue)).is_some())
}

pub(crate) fn ruled(ctx: &crate::Ctx, cfg: &crate::config::Config, s: &crate::events::IssueState, kind: &str) -> bool {
    !matches!(kind, "stall" | "ready-unmerged" | "orphan") || alert(ctx, cfg, s)
}

/// `waiting::guarded`'s issues `check` may call orphaned: under `flow = "on"` only those past their row's deadline.
pub fn guarded(
    ctx: &crate::Ctx,
    cfg: &crate::config::Config,
    events: &[crate::events::Event],
) -> Vec<crate::events::IssueState> {
    let mut all = crate::waiting::guarded(events, cfg);
    all.retain(|s| ruled(ctx, cfg, s, "orphan"));
    all
}

/// `drover waiting`'s rows of `fleet` (all fleets: none), each under `flow = "on"` with its step's line.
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

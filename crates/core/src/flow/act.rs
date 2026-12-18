use super::episode::Episode;
use super::table::Action;
use super::{Exit, Step};
use crate::drive::Pass;
use crate::events::{Event, IssueState};
use anyhow::Result;

/// What an action came back with: done, behind others, held by a host or slot, a spent try, or the end of its tries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Queued(String),
    Held(String),
    Failed(String),
    Final(String),
}

impl Outcome {
    /// The outcome of refusal `code` (none: it happened), as `outcomes.toml` and the code files class it.
    pub fn of(code: Option<&str>) -> Outcome {
        let Some(c) = code else { return Outcome::Done };
        match super::table::class(c) {
            "queued" => Outcome::Queued(c.into()),
            "held" => Outcome::Held(c.into()),
            "final" => Outcome::Final(c.into()),
            _ => Outcome::Failed(c.into()),
        }
    }

    /// Its refusal code, if it has one.
    pub fn code(&self) -> Option<&str> {
        match self {
            Outcome::Done => None,
            Outcome::Queued(c) | Outcome::Held(c) | Outcome::Failed(c) | Outcome::Final(c) => Some(c),
        }
    }
}

/// One open issue the table drives this pass: its state, step, episode and lane.
#[derive(Debug, Clone)]
pub struct Item {
    pub s: IssueState,
    pub step: Step,
    pub ep: Episode,
}

/// The effects drive lends `act`: each runs one of today's verbs or prompts and returns its refusal code.
pub trait Effects {
    fn run(&mut self, s: &IssueState, step: &str, args: &[&str]) -> Result<Option<&'static str>>;
    fn tell(&mut self, s: &IssueState, lane: &str, text: &str) -> Result<Option<&'static str>>;
    fn nudge(&mut self, s: &IssueState, lane: &str, text: &str) -> Result<Option<&'static str>>;
    fn ci_fail(&mut self, s: &IssueState) -> Result<Option<&'static str>>;
    fn unstick(&mut self, s: &IssueState) -> Result<Option<&'static str>>;
    fn outside(&mut self, s: &IssueState) -> Result<Option<&'static str>>;
    fn await_target(&mut self, s: &IssueState) -> Result<Option<&'static str>>;
    fn start(&mut self, s: &IssueState) -> Result<Option<&'static str>>;
    fn apply(&mut self, it: &Item) -> Result<Option<&'static str>>;
}

/// The actions a row makes due that today's drive runs, never `effect`: each logs its own outcome (`hand-off` its act, `deliver` and `remind` the answer's events, `clean` a `clean`).
pub const TODAY: [Action; 4] = [Action::HandOff, Action::Deliver, Action::Remind, Action::Clean];

fn rank(a: Option<Action>) -> u8 {
    match a {
        Some(Action::Record | Action::RecordMerge | Action::Merge | Action::Reconcile) => 0,
        Some(Action::Nudge | Action::TellCheck | Action::Deliver | Action::ContinueAtReset | Action::HandOff) => 1,
        Some(a) if a.starts() => 3,
        _ => 2,
    }
}

/// The steps in the order drive acts on them: records and merges, then prompts, then the rest, then spawns; one issue's wait never holds another's action.
pub fn order(mut items: Vec<Item>) -> Vec<Item> {
    items.sort_by_key(|it| rank(it.step.now.due()));
    items
}

fn lane(s: &IssueState, check: bool) -> Option<&str> {
    let l = if check { s.check_lane() } else { s.lane.as_ref() };
    l.map(String::as_str)
}

fn last<'a>(events: &'a [Event], s: &IssueState, kind: &str) -> Option<&'a Event> {
    crate::events::of_issue(events, &s.fleet, s.issue)
        .into_iter()
        .rfind(|e| e.kind == kind)
}

fn record(events: &[Event], s: &IssueState) -> Option<Vec<String>> {
    let seen = last(events, s, "verdict-seen")?;
    let role = seen.str("lane")?.rsplit(':').next()?;
    let sp = crate::events::last_spawn(events, s.lanes.get(role)?)?;
    let file = format!("{}/verdict.md", sp.str("worktree")?);
    let (v, head) = (seen.str("first")?, seen.str("head").or(sp.str("sha"))?);
    let n = s.issue.to_string();
    Some(
        ["verdict", &s.fleet, &n, v, "--sha", head, "--file", &file]
            .map(String::from)
            .to_vec(),
    )
}

fn refused(events: &[Event], s: &IssueState) -> String {
    let e = last(events, s, "verdict-refused");
    let at = |k| e.and_then(|e| e.str(k)).unwrap_or_default();
    format!(
        "drover verdict refused your verdict.md: REFUSED {}: {}. Fix it, check it with `drover verdict check`, then run `drover verdict` again.",
        at("code"),
        at("why")
    )
}

fn nudge(step: &Step) -> String {
    let (flow, row) = step.row.rsplit_once('/').unwrap_or_default();
    let told = match (flow, row) {
        ("issue/review", _) => Some(crate::stall::VERDICT_NUDGE),
        (_, "lane-ended" | "working" | "working-loaded") => Some(crate::stall::PUSH_NUDGE),
        (_, "lane-ended-working") => Some(crate::drive::TOLD_GO_ON),
        (_, "done-no-pr") => Some(crate::drive::TOLD_DONE),
        (_, "need-input") => Some(crate::drive::TOLD_ASK),
        _ => None,
    };
    told.map_or_else(
        || {
            format!(
                "drover: {}. Carry on, then end your turn with `drover turn done|blocked|waiting|need-input|working`.",
                step.say
            )
        },
        String::from,
    )
}

/// Runs `it`'s due action through `fx`, its effect being one of today's verbs: the only place a row's action becomes an effect.
pub fn act(pass: &Pass, events: &[Event], it: &Item, fx: &mut dyn Effects) -> Result<Outcome> {
    let Some(a) = it.step.now.due() else {
        return Ok(Outcome::Done);
    };
    let code = match spawn(pass.fleet(), it, a) {
        Some((step, args)) => run(fx, &it.s, step, &args)?,
        None => effect(pass.fleet(), events, it, a, fx)?,
    };
    Ok(Outcome::of(code))
}

fn spawn(f: &str, it: &Item, a: Action) -> Option<(&'static str, Vec<String>)> {
    let s = &it.s;
    let (build, check) = (it.ep.roles.0.as_str(), it.ep.roles.1.as_str());
    let own = (s.lanes.iter())
        .find(|(_, l)| Some(*l) == s.lane.as_ref())
        .map(|(r, _)| r.as_str());
    let role = own.unwrap_or(if s.state.starts_with("review") { check } else { build });
    let (step, r, tail): (&'static str, &str, &[&str]) = match a {
        Action::Repair if matches!(it.step.exit, Exit::Retry(Action::Respawn | Action::Move)) => {
            ("respawn", role, &["--supersede"])
        }
        Action::Repair if matches!(it.step.exit, Exit::Retry(Action::Start)) => return None,
        Action::SpawnBuild | Action::Repair => ("respawn", build, &[]),
        Action::SpawnCheck => ("review", check, &[]),
        Action::Respawn | Action::Move => ("respawn", role, &["--supersede"]),
        Action::RespawnCheck | Action::NoChange => ("review", check, &["--supersede"]),
        Action::Update => ("conflict", build, &["--supersede", "--update"]),
        _ => return None,
    };
    let n = s.issue.to_string();
    let args = [&["spawn", f, &n, r][..], tail].concat();
    Some((step, args.into_iter().map(String::from).collect()))
}

fn effect(f: &str, events: &[Event], it: &Item, a: Action, fx: &mut dyn Effects) -> Result<Option<&'static str>> {
    let s = &it.s;
    Ok(match a {
        Action::Start | Action::Repair => fx.start(s)?,
        Action::Nudge => match lane(s, s.state.starts_with("review")) {
            Some(l) => fx.nudge(s, l, &nudge(&it.step))?,
            None => Some("NO_LANE"),
        },
        Action::ContinueAtReset => match lane(s, s.state.starts_with("review")) {
            Some(l) => fx.tell(s, l, crate::limit::CONTINUE)?,
            None => Some("NO_LANE"),
        },
        Action::TellCheck => match lane(s, true) {
            Some(l) => fx.tell(s, l, &refused(events, s))?,
            None => Some("NO_LANE"),
        },
        Action::Record => match record(events, s) {
            Some(args) => run(fx, s, "verdict", &args)?,
            None => Some("NO_VERDICT"),
        },
        Action::Reconcile => match record(events, s) {
            Some(args) => run(fx, s, "verdict", &args)?,
            None => None,
        },
        Action::CiFail => fx.ci_fail(s)?,
        Action::UnstickCi => fx.unstick(s)?,
        Action::Merge => run(fx, s, "merge", &["merge".into(), f.into(), s.issue.to_string()])?,
        Action::RecordMerge => fx.outside(s)?,
        Action::AwaitTarget => fx.await_target(s)?,
        Action::ApplyDecision => fx.apply(it)?,
        _ => None,
    })
}

fn run(fx: &mut dyn Effects, s: &IssueState, step: &str, args: &[String]) -> Result<Option<&'static str>> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    fx.run(s, step, &args)
}

/// Applies the owner's or the thread's answer to issue `s`'s row card ([retry], [park], [one more round]), then marks its answers applied so the row moves on; an answer to any other ask applied itself when it was given. Why it did not apply, if it did not.
pub fn apply(
    pass: &Pass,
    cfg: &crate::config::Config,
    (r, out): (&dyn crate::runner::Runner, &mut dyn std::io::Write),
    events: &[Event],
    it: &Item,
) -> Result<Option<String>> {
    let s = &it.s;
    let d = last(events, s, "decision");
    let ask = d.and_then(|d| crate::events::ask_event(events, "needs-decision", &s.fleet, d.str("id")?));
    let card = d.zip(ask.and_then(|a| a.str("row")));
    if let Some((d, row)) = card {
        let (choice, by) = (d.str("choice").unwrap_or_default(), d.str("by").unwrap_or("owner"));
        if !super::escalate::settle(pass, cfg, r, out, s, (row, choice, by))? {
            return Ok(Some(format!(
                "the answer {choice:?} is no action of its row card {row}: answer it again with one of its options"
            )));
        }
    }
    let ctx = pass.ctx();
    let answers: Vec<&Event> = (crate::undelivered(events, &s.fleet).into_iter())
        .filter(|u| u.issue == Some(s.issue))
        .collect();
    if answers.is_empty() && card.is_none() {
        return Ok(Some(format!("#{} has no undelivered answer to apply", s.issue)));
    }
    for u in answers {
        let e = Event::new(
            ctx.now,
            &s.fleet,
            Some(s.issue),
            "answer-applied",
            serde_json::json!({"id": u.str("id")}),
        );
        crate::events::append(&ctx.state, &e.passive())?;
    }
    Ok(None)
}

pub(crate) fn raise(
    pass: &Pass,
    cfg: &crate::config::Config,
    r: &dyn crate::runner::Runner,
    (s, ep): (&IssueState, &Episode),
    step: &Step,
    code: Option<&str>,
) -> Result<super::episode::Level> {
    super::escalate::escalate(pass, cfg, r, (s, ep), step, code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::{Deadline, Exit, Now};
    use serde_json::json;

    #[derive(Default)]
    struct Seen(Vec<&'static str>);

    impl Effects for Seen {
        fn run(&mut self, _: &IssueState, _: &str, _: &[&str]) -> Result<Option<&'static str>> {
            self.0.push("run");
            Ok(None)
        }
        fn tell(&mut self, _: &IssueState, _: &str, _: &str) -> Result<Option<&'static str>> {
            self.0.push("tell");
            Ok(None)
        }
        fn nudge(&mut self, _: &IssueState, _: &str, _: &str) -> Result<Option<&'static str>> {
            self.0.push("nudge");
            Ok(None)
        }
        fn ci_fail(&mut self, _: &IssueState) -> Result<Option<&'static str>> {
            self.0.push("ci_fail");
            Ok(None)
        }
        fn unstick(&mut self, _: &IssueState) -> Result<Option<&'static str>> {
            self.0.push("unstick");
            Ok(None)
        }
        fn outside(&mut self, _: &IssueState) -> Result<Option<&'static str>> {
            self.0.push("outside");
            Ok(None)
        }
        fn await_target(&mut self, _: &IssueState) -> Result<Option<&'static str>> {
            self.0.push("await_target");
            Ok(None)
        }
        fn start(&mut self, _: &IssueState) -> Result<Option<&'static str>> {
            self.0.push("start");
            Ok(None)
        }
        fn apply(&mut self, _: &Item) -> Result<Option<&'static str>> {
            self.0.push("apply");
            Ok(None)
        }
    }

    fn item(a: Action) -> Item {
        let mut s = IssueState {
            fleet: "f".into(),
            issue: 1,
            state: "review(1)".into(),
            lane: Some("f-rev-1".into()),
            check: Some("rev".into()),
            ..IssueState::default()
        };
        s.lanes.insert("rev".into(), "f-rev-1".into());
        let step = Step {
            row: "issue/review/x".into(),
            owner: crate::flow::table::Owner::Drive,
            now: Now::Due(a),
            tries: 1,
            deadline: Deadline::Holder,
            exit: Exit::Retry(a),
            expired: false,
            level: crate::flow::episode::Level::Auto,
            say: String::new(),
            backoff: false,
        };
        Item {
            s,
            step,
            ep: Episode::default(),
        }
    }

    #[test]
    fn every_action_an_issue_row_makes_due_has_an_effect_or_is_todays() {
        let events = [
            Event::new(
                1,
                "f",
                Some(1),
                "spawn",
                json!({"agent": "f-rev-1", "role": "rev", "worktree": "/w", "sha": "a"}),
            ),
            Event::new(
                2,
                "f",
                Some(1),
                "verdict-seen",
                json!({"lane": "f:1:rev", "first": "PASS", "head": "a"}),
            ),
        ];
        let t = crate::flow::table().unwrap();
        let rows = t.flow("issue").unwrap().files.iter().flat_map(|f| &f.rows);
        let due = rows.flat_map(|r| std::iter::once((r, r.act)).chain(r.then.iter().map(move |a| (r, *a))));
        let mut silent = vec![];
        for (r, a) in due.filter(|(_, a)| !matches!(a, Action::Wait | Action::RaiseCard)) {
            let it = item(a);
            let mut fx = Seen::default();
            let spawned = spawn("f", &it, a).is_some();
            let code = if spawned {
                None
            } else {
                effect("f", &events, &it, a, &mut fx).unwrap()
            };
            if !spawned && fx.0.is_empty() && code.is_none() && !TODAY.contains(&a) {
                silent.push(format!("{}: {}", r.id, a.name()));
            }
        }
        assert_eq!(silent, Vec::<String>::new(), "no effect and not on TODAY");
    }
}

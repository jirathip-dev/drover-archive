use crate::config::Limits;
use crate::events::{age, last_spawn, Event, IssueState};
use serde_json::json;
use std::collections::BTreeMap;

const HEADS: [&str; 4] = ["turn-end", "verdict", "verdict-seen", "verdict-refused"];

fn head_of(e: &Event) -> Option<&str> {
    HEADS
        .contains(&e.kind.as_str())
        .then(|| e.str("sha").or_else(|| e.str("head")))?
}

/// Who holds the issue's row now.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    #[default]
    Auto,
    Orchestrator {
        ask: String,
    },
    Owner {
        card: String,
    },
}

impl Level {
    pub fn name(&self) -> &'static str {
        match self {
            Level::Auto => "auto",
            Level::Orchestrator { .. } => "orchestrator",
            Level::Owner { .. } => "owner",
        }
    }
}

/// The issue's episode as the log has it: what began it, this round's spawn, each row's failed tries, the row it is in and who holds it.
#[derive(Debug, Clone, Default)]
pub struct Episode {
    pub state: String,
    pub head: Option<String>,
    pub began: u64,
    pub spawn: Option<Event>,
    pub tries: BTreeMap<String, u8>,
    pub last: BTreeMap<String, u64>,
    pub ran: BTreeMap<String, u8>,
    pub entered: Option<(String, u64)>,
    pub level: Level,
    pub escalated: Option<(String, u64)>,
    pub roles: (String, String),
    pub starts: BTreeMap<String, Starts>,
    pub respawns: (usize, u64),
    pub rechecks: usize,
}

impl Episode {
    /// Issue `s`'s episode: it begins at a new PR head, a move to another working state (a spawn) or the owner's decision.
    pub fn of(events: &[Event], s: &IssueState) -> Episode {
        let mine = crate::events::of_issue(events, &s.fleet, s.issue);
        Self::of_mine(events, &mine, s)
    }

    pub(crate) fn of_mine(events: &[Event], mine: &[&Event], s: &IssueState) -> Episode {
        let head = mine.iter().rev().find_map(|e| head_of(e)).map(String::from);
        let at = begins_at(mine, head.as_deref());
        let began = mine.get(at).map_or(0, |e| e.ts);
        let mut ep = Episode {
            state: s.state.clone(),
            head,
            began,
            spawn: spawn_of(events, mine, s),
            ..Episode::default()
        };
        if !crate::events::has_any_kind(
            events,
            &[
                "row-tried",
                "row-entered",
                "row-escalated",
                "row-retry",
                "limit-continued",
            ],
        ) {
            return ep;
        }
        let limited = limited_row(s);
        let agent = ep.spawn.as_ref().and_then(|sp| sp.str("agent")).map(String::from);
        for e in mine.iter().skip(at) {
            ep.fold_row(e, agent.as_deref(), limited);
        }
        ep
    }

    fn fold_row(&mut self, e: &Event, agent: Option<&str>, limited: &str) {
        match e.kind.as_str() {
            "row-tried" => self.tried(e),
            "verdict-seen" => {
                self.tries.remove("issue/review/record");
                self.last.remove("issue/review/record");
                self.ran.remove("issue/review/record");
            }
            "limit-continued" if e.val("sent") == &json!(true) && agent.is_some_and(|a| e.str("agent") == Some(a)) => {
                self.ran.insert(limited.to_string(), 1);
                self.last.insert(limited.to_string(), e.ts);
            }
            "row-entered" => self.entered = Some((e.str("row").unwrap_or_default().to_string(), e.ts)),
            "row-escalated" => self.escalate(e),
            "row-retry" if by_orchestrator(e) => {
                let row = e.str("row").unwrap_or_default().to_string();
                self.tries.remove(&row);
                self.level = Level::Auto;
                self.escalated = None;
            }
            "decision" if self.retried(e) => {
                if let Some((row, _)) = self.escalated.take() {
                    self.tries.remove(&row);
                }
                self.level = Level::Auto;
            }
            _ => {}
        }
    }

    fn retried(&self, e: &Event) -> bool {
        let answers = matches!(&self.level, Level::Orchestrator { ask } if e.str("id") == Some(ask.as_str()));
        answers && retry(e.str("choice").unwrap_or_default())
    }

    fn tried(&mut self, e: &Event) {
        let row = e.str("row").unwrap_or_default().to_string();
        let n = self.tries.entry(row.clone()).or_default();
        match e.str("outcome") {
            Some("failed") => *n += 1,
            Some("final") => *n = 3,
            Some("done") => {
                let t = e.val("try").as_u64().and_then(|t| u8::try_from(t).ok());
                *n = (*n).max(t.unwrap_or(1).saturating_sub(1));
                self.ran.extend(t.map(|t| (row.clone(), t)));
            }
            _ => {}
        }
        self.last.insert(row, e.ts);
    }

    fn escalate(&mut self, e: &Event) {
        let row = e.str("row").unwrap_or_default().to_string();
        let ask = e.str("ask").unwrap_or_default().to_string();
        self.level = match e.str("level") {
            Some("owner") => Level::Owner { card: ask },
            _ => Level::Orchestrator { ask },
        };
        self.escalated = Some((row, e.ts));
    }
}

pub(crate) fn retry(choice: &str) -> bool {
    choice.split(':').next().is_some_and(|c| c.trim() == "retry")
}

fn by_orchestrator(e: &Event) -> bool {
    e.str("by").is_some_and(|b| b.starts_with("orchestrator-"))
}

fn begins_at(mine: &[&Event], head: Option<&str>) -> usize {
    let begins = |(i, e): (usize, &&Event)| match e.kind.as_str() {
        "spawn" | "round-extended" | "unparked" | "cut-resumed" => Some(i),
        "decision" | "row-retry" => (!by_orchestrator(e)).then_some(i),
        _ => head_of(e).filter(|h| Some(*h) != head).map(|_| i + 1),
    };
    mine.iter().enumerate().rev().find_map(begins).unwrap_or(0)
}

fn spawn_of(events: &[Event], mine: &[&Event], s: &IssueState) -> Option<Event> {
    (s.active_lane().map(|l| l.1))
        .or(s.lane.as_deref().filter(|_| s.state == "design"))
        .and_then(|l| last_spawn(events, l))
        .filter(|sp| s.state.starts_with("review") || !mine.iter().any(|e| e.kind == "verdict" && e.seq > sp.seq))
        .cloned()
}

fn limited_row(s: &IssueState) -> &'static str {
    if s.state == "design" {
        "issue/design/limited"
    } else if s.state.starts_with("review") {
        "issue/review/limited"
    } else {
        "issue/build/limited"
    }
}

/// One role's start count (#1997), read from the log: its failed starts since the last push, turn end or cleared runtime, and the repair or hold that stands.
#[derive(Debug, Clone, Default)]
pub struct Starts {
    pub failed: Vec<(u64, String)>,
    pub repaired: Option<usize>,
    pub held: Option<Event>,
    pub host: String,
}

/// What the start count says before the next start.
#[derive(Debug, Clone)]
pub enum Count {
    Clear,
    Repair(String),
    Hold(String),
    Held(Event),
}

fn role_matches(e: &Event, role: &str, tag: &mut Option<String>) -> bool {
    e.str("role") == Some(role)
        || e.str("role").is_none()
            && e.str("action_id").is_some_and(|a| {
                let t = tag.get_or_insert_with(|| format!("@{role}@"));
                a.contains(t.as_str())
            })
}

impl Starts {
    /// `role`'s start count of `fleet` #`issue`: a host's fault never counts, nor a supersede of the live lane it replaced.
    pub fn of(events: &[Event], (fleet, issue, role): (&str, u64, &str)) -> Starts {
        let iter = crate::events::issue_with_kinds(events, fleet, issue, &["runtime-down", "runtime-up"]).into_iter();
        Self::fold(iter, (fleet, issue, role))
    }

    pub(crate) fn of_mine(events: &[Event], mine: &[&Event], key: (&str, u64, &str)) -> Starts {
        if crate::events::has_any_kind(events, &["runtime-down", "runtime-up"]) {
            return Self::of(events, key);
        }
        Self::fold(mine.iter().copied(), key)
    }

    fn fold<'a>(iter: impl Iterator<Item = &'a Event>, (fleet, issue, role): (&str, u64, &str)) -> Starts {
        let (mut v, mut agent, mut host, mut logged) = (vec![], None, "local", false);
        let (mut mark, mut down, mut tag): (Option<(&Event, usize)>, Vec<&str>, Option<String>) = (None, vec![], None);
        let fail = |v: &mut Vec<(u64, Option<String>)>, why: &str| {
            if let Some(s) = v.last_mut().filter(|s| s.1.is_none()) {
                s.1 = Some(why.to_string());
            }
        };
        for e in iter {
            match e.kind.as_str() {
                "runtime-down" => down.extend(e.str("host")),
                "runtime-up" => down.retain(|h| e.str("host") != Some(h)),
                _ if e.fleet != fleet || e.issue != Some(issue) => {}
                "spawn" if role_matches(e, role, &mut tag) => {
                    (agent, host, logged) = (e.str("agent"), crate::breaker::host(e), false);
                    let unlanded = e.data.get("confirmed") == Some(&json!(false)) && !down.contains(&host);
                    v.push((e.ts, unlanded.then(|| "prompt never landed".to_string())));
                }
                "pushed" | "verdict" => (v, mark) = (vec![], None),
                "turn-end" if role_matches(e, role, &mut tag) => (v, mark) = (vec![], None),
                "runtime-cleared" => (v, mark) = (vec![], mark.map(|m| (m.0, 0))),
                "lane-dead"
                    if !down.contains(&host)
                        && e.val("wave").is_null()
                        && agent.is_some_and(|a| e.str("key").is_some_and(|k| k.ends_with(&format!(":{a}")))) =>
                {
                    fail(&mut v, "lane died");
                }
                "supersede"
                    if role_matches(e, role, &mut tag)
                        && agent.is_some_and(|a| e.val("killed").as_array().is_some_and(|k| k.contains(&json!(a)))) => {
                }
                "supersede" | "lane-killed" if role_matches(e, role, &mut tag) => fail(&mut v, "killed"),
                "repaired" if role_matches(e, role, &mut tag) && e.val("failed_start") == &json!(true) => {
                    fail(&mut v, "never started");
                }
                "spawn-error" if std::mem::take(&mut logged) => {}
                "failed" | "spawn-error" if role_matches(e, role, &mut tag) && crate::drive::failed_start(e) => {
                    logged = e.kind == "failed";
                    if !down.contains(&host) && !e.str("error").is_some_and(crate::respawn::host_wide) {
                        v.push((e.ts, e.str("error").map(String::from)));
                    }
                }
                "start-repaired" | "start-held" | "start-released" if role_matches(e, role, &mut tag) => {
                    mark = Some((e, v.len()));
                }
                _ => {}
            }
        }
        let failed_before = |i: usize| v.iter().take(i).filter(|s| s.1.is_some()).count();
        Starts {
            repaired: mark.filter(|m| m.0.kind != "start-held").map(|m| failed_before(m.1)),
            held: mark.filter(|m| m.0.kind == "start-held").map(|m| m.0.clone()),
            failed: v.iter().filter_map(|s| Some((s.0, s.1.clone()?))).collect(),
            host: host.to_string(),
        }
    }

    /// The count's word at `now`: clear, repair at `respawn_max` failed starts in the window, hold a failure after the repair, or the standing hold.
    pub fn count(&self, l: &Limits, now: u64, role: &str) -> Count {
        if let Some(e) = &self.held {
            return Count::Held(e.clone());
        }
        if let Some(k) = self.repaired {
            return self
                .failed
                .get(k..)
                .and_then(<[_]>::last)
                .map_or(Count::Clear, |f| Count::Hold(f.1.clone()));
        }
        let since = now.saturating_sub(l.respawn_window_minutes * 60);
        let recent: Vec<String> = (self.failed.iter())
            .filter(|s| s.0 >= since)
            .map(|s| format!("{} ago: {}", age(now.saturating_sub(s.0)), s.1))
            .collect();
        if recent.len() < usize::try_from(l.respawn_max).unwrap_or(usize::MAX) {
            return Count::Clear;
        }
        Count::Repair(format!(
            "{} failed {role} starts within {} min ({})",
            recent.len(),
            l.respawn_window_minutes,
            recent.join("; ")
        ))
    }

    pub(crate) fn next_at(&self, l: &Limits) -> Option<u64> {
        let since = self.failed.get(self.repaired.unwrap_or(0)..).unwrap_or_default();
        let last = since.last()?;
        Some(
            last.0
                .saturating_add(crate::breaker::backoff_secs(l.fast_secs, l.stall_minutes, since.len())),
        )
    }
}

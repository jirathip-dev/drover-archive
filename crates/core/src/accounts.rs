use crate::config::{Account, Config};
use crate::events::{emit, last_spawn, working, Json};
use crate::runner::Runner;
use crate::session::Session;
use crate::shed::proto::flow::{account::State as AccountFlow, Flow};
use crate::shed::proto::{self, Drift};
use crate::Ctx;
use crate::{gate::refused, Event};
use anyhow::Result;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

/// Whether shed's account flow says `x` is signed in and not drifted.
pub fn ready(x: &proto::Account) -> bool {
    x.drift != Some(Drift::Drifted) && x.flow.as_ref().is_some_and(|f| f.state == AccountFlow::SignedIn)
}

fn set_flow(x: &mut proto::Account, state: AccountFlow) {
    match &mut x.flow {
        Some(f) => f.state = state,
        None => {
            x.flow = Some(Flow {
                state,
                since: 0,
                row: String::new(),
                stuck: None,
            });
        }
    }
}

/// Why an ACP start on the main host cannot run on its account.
#[derive(Clone, Debug, PartialEq)]
pub enum Why {
    Missing,
    SignedOut,
    Drifted,
    Limited(Option<u64>),
    Setup(String),
    Reserve(String, u32, Option<u64>),
    Extra(Option<u64>),
}

/// An agent's account that holds its starts: `name` is the one to sign in, none when shed has no account to name; `skipped`, each account `auto` passed over and why.
#[derive(Clone, Debug, PartialEq)]
pub struct Hold {
    pub agent: String,
    pub name: Option<String>,
    pub why: Why,
    pub skipped: Vec<(String, Why)>,
}

impl Hold {
    /// The hold in words, each account's fix last.
    pub fn line(&self, r: &dyn Runner) -> String {
        let a = &self.agent;
        match (self.skipped.as_slice(), self.name.as_deref()) {
            ([], None) => format!("no named {a} account in shed → shed account add {a} work"),
            ([], Some(n)) => one(r, a, n, &self.why),
            ([(n, why)], _) => one(r, a, n, why),
            (all, _) => {
                let each: Vec<_> = all.iter().map(|(n, why)| one(r, a, n, why)).collect();
                format!("no {a} account is ready: {}", each.join("; "))
            }
        }
    }
    /// The `agent/name` a [sign in] passes to `account.login`.
    pub fn signin(&self) -> Option<String> {
        let n = (self.name.as_ref()).filter(|_| matches!(self.why, Why::SignedOut | Why::Drifted))?;
        Some(format!("{}/{n}", self.agent))
    }
}

fn one(r: &dyn Runner, a: &str, n: &str, why: &Why) -> String {
    match why {
        Why::Missing => format!("no signed-in {a} account {n} in shed → shed account add {a} {n}"),
        Why::SignedOut => format!("{a} account {n} is signed out → sign in (shed account login {a} {n})"),
        Why::Drifted => format!("{a} account {n} drifted → sign in again (shed account login {a} {n})"),
        Why::Limited(at) => {
            let until = at.map_or("its reset".into(), |at| crate::usage::date(r, at, "+%a %H:%M"));
            format!("{a} account {n} hit its usage limit until {until}")
        }
        Why::Reserve(w, pct, at) => {
            format!(
                "{a} account {n} used {pct}% of its {w} window, past the reserve, until {}",
                reset(r, *at)
            )
        }
        Why::Extra(at) => format!(
            "{a} account {n} draws paid extra usage until {} → allow it on the board (Hosts → logins) or wait",
            reset(r, *at)
        ),
        Why::Setup(f) => {
            format!("{a} account {n} holds a setup ({f}): its run would not load drover's profile → remove those from its folder")
        }
    }
}

fn reset(r: &dyn Runner, at: Option<u64>) -> String {
    at.map_or("its reset".into(), |at| crate::usage::date(r, at, "+%a %H:%M"))
}

/// The owner's extra-usage allows still open at `now`: each `agent/name` and the reset it runs until.
pub fn allowed(events: &[Event], now: u64) -> BTreeMap<String, u64> {
    let allows = events.iter().filter(|e| e.kind == "usage-allowed");
    let each = allows.filter_map(|e| Some((e.str("account")?.to_string(), e.val("until").as_u64()?)));
    each.filter(|(_, until)| *until > now).collect()
}

/// A login's usage windows not yet reset at `now`, fullest first.
pub fn windows(x: &proto::Account, now: u64) -> Vec<&proto::Window> {
    let u = x.usage.iter().flat_map(|u| &u.windows);
    let mut open: Vec<_> = u.filter(|w| w.resets_at.is_none_or(|at| at > now)).collect();
    open.sort_by_key(|w| (std::cmp::Reverse(w.used_pct), std::cmp::Reverse(w.resets_at)));
    open
}

/// Login `x`'s usage on one line, its windows as shed names them: `5h 40% · 7d 12% · resets Mon 14:00`; none with no reading.
pub fn usage_line(r: &dyn Runner, x: &proto::Account, now: u64) -> Option<String> {
    let u = x.usage.as_ref().filter(|u| !u.windows.is_empty())?;
    let mut parts: Vec<_> = u.windows.iter().map(|w| format!("{} {}%", w.id, w.used_pct)).collect();
    let next = windows(x, now).first().and_then(|w| w.resets_at);
    parts.extend(next.map(|at| format!("resets {}", crate::usage::date(r, at, "+%a %H:%M"))));
    Some(parts.join(" · "))
}

/// Whether login `x` draws paid extra usage now, as shed's reading says.
pub fn extra(x: &proto::Account) -> bool {
    x.usage.as_ref().and_then(|u| u.extra) == Some(true)
}

/// A ready login's usage hold at `now`: paid extra usage the owner has not allowed, or a window at `reserve` percent or more; none with no reading.
pub fn usage(x: &proto::Account, reserve: u32, now: u64, allowed: &BTreeMap<String, u64>) -> Option<Why> {
    if allowed.contains_key(&format!("{}/{}", x.provider, x.name)) {
        return None;
    }
    let open = windows(x, now);
    let full = open.first();
    if extra(x) {
        return Some(Why::Extra(full.and_then(|w| w.resets_at)));
    }
    let w = full.filter(|w| w.used_pct >= reserve)?;
    Some(Why::Reserve(w.id.clone(), w.used_pct, w.resets_at))
}

fn usage_hold(
    cfg: &Config,
    all: &[proto::Account],
    (agent, a): (&str, &Account),
    now: u64,
    events: &[Event],
) -> Option<Hold> {
    let allowed = allowed(events, now);
    let held = |x: &proto::Account| usage(x, cfg.limits.usage_reserve_pct, now, &allowed);
    let mine = all.iter().filter(|x| x.provider == agent);
    let held_on = |x: &proto::Account, why| Hold {
        agent: agent.into(),
        name: Some(x.name.clone()),
        why,
        skipped: vec![],
    };
    if let Account::Named(n) = a {
        let x = mine.clone().find(|x| x.name == *n)?;
        return held(x).map(|why| held_on(x, why));
    }
    let ready: Vec<_> = mine.filter(|x| x.name != "default" && ready(x)).collect();
    let each: Vec<_> = ready.iter().map(|x| Some((*x, held(x)?))).collect::<Option<_>>()?;
    let at = |why: &Why| match why {
        Why::Reserve(_, _, at) | Why::Extra(at) => at.unwrap_or(u64::MAX),
        _ => u64::MAX,
    };
    let (x, why) = each.into_iter().min_by_key(|(_, why)| at(why))?;
    Some(Hold {
        skipped: vec![(x.name.clone(), why.clone())],
        ..held_on(x, why)
    })
}

/// The main host's shed accounts: as its live `changes` stream left them (`crate::changes::known`), else read once from `account.ls`; none when it does not answer, so nothing is held on it.
pub fn ls(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> Option<Vec<proto::Account>> {
    let w = r.shed().or_else(|| cfg.shed())?.wire;
    if let Some(k) = crate::changes::known(ctx) {
        return Some(k.accounts);
    }
    crate::shed::accounts(r, &w).ok()
}

/// The hold on agent `agent` starting on `a`, from `all`: a named account missing, out, limited or holding a setup; for `auto`, no named one ready.
pub fn of(all: &[proto::Account], agent: &str, a: &Account) -> Option<Hold> {
    let mine = all.iter().filter(|x| x.provider == agent);
    let hold = |name: Option<&str>, why, skipped| {
        Some(Hold {
            agent: agent.into(),
            name: name.map(String::from),
            why,
            skipped,
        })
    };
    let state = |x: &proto::Account| match x.flow.as_ref().map(|f| f.state) {
        _ if !x.setup.is_empty() => Some(Why::Setup(x.setup.join(", "))),
        _ if x.drift == Some(Drift::Drifted) => Some(Why::Drifted),
        Some(AccountFlow::SignedIn) => None,
        Some(AccountFlow::AtLimit | AccountFlow::Switched) => Some(Why::Limited(x.limited_until)),
        Some(AccountFlow::SignedOut) | None => Some(Why::SignedOut),
    };
    if let Account::Named(n) = a {
        return match mine.clone().find(|x| x.name == *n) {
            None => hold(Some(n), Why::Missing, vec![]),
            Some(x) => hold(Some(n), state(x)?, vec![]),
        };
    }
    let named = mine.filter(|x| x.name != "default");
    let skipped = named.map(|x| Some((x, state(x)?))).collect::<Option<Vec<_>>>()?;
    let open: Vec<_> = skipped.iter().filter(|x| !matches!(x.1, Why::Setup(_))).collect();
    let limited = open.iter().filter(|x| matches!(x.1, Why::Limited(_)));
    let soonest = limited.min_by_key(|x| x.0.limited_until.unwrap_or(u64::MAX));
    let all = skipped.iter().map(|(x, why)| (x.name.clone(), why.clone())).collect();
    match soonest.or_else(|| open.first()) {
        Some((x, why)) => hold(Some(&x.name), why.clone(), all),
        None => hold(None, Why::Missing, all),
    }
}

/// `spawn` on the main host: the account its start runs on (`pick`); `ACP_UNGUARDED` for an account holding a setup, `LOGIN_NEEDED` while none can run it or its usage holds it.
pub fn admit(ctx: &Ctx, cfg: &Config, r: &dyn Runner, agent: &str, a: &Account) -> Result<Account> {
    let kinds = ["signed-out", "setup", "usage-allowed", "usage-limit", "host-on"];
    let events = crate::events::since(&ctx.state, &kinds, 0)?;
    let Some(all) = ls(ctx, cfg, r) else {
        return Ok(a.clone());
    };
    let all = limited(all, &events, ctx.now);
    let to = pick(&all, &events, agent, a).and_then(|to| {
        let all = marked(all.clone(), &events);
        let to = match a {
            Account::Auto => room(cfg, &all, agent, ctx.now, &events).unwrap_or(to),
            Account::Named(_) => to,
        };
        usage_hold(cfg, &all, (agent, &to), ctx.now, &events).map_or(Ok(to), Err)
    });
    match to {
        Ok(to) => Ok(to),
        Err(h) if matches!(h.why, Why::Setup(_)) => {
            refused("ACP_UNGUARDED", format!("{}; the lane does not start", h.line(r)))
        }
        Err(h) => refused(
            "LOGIN_NEEDED",
            format!(
                "{}; new lanes on it wait (`shed account ls` lists the accounts)",
                h.line(r)
            ),
        ),
    }
}

fn room(cfg: &Config, all: &[proto::Account], agent: &str, now: u64, events: &[Event]) -> Option<Account> {
    let allowed = allowed(events, now);
    let ready = all
        .iter()
        .filter(|x| x.provider == agent && x.name != "default" && ready(x) && x.setup.is_empty());
    let open = ready.filter(|x| usage(x, cfg.limits.usage_reserve_pct, now, &allowed).is_none());
    let used = |x: &proto::Account| windows(x, now).first().map_or(0, |w| w.used_pct);
    let best = open.min_by_key(|x| (!x.preferred, used(x)));
    best.map(|x| Account::Named(x.name.clone()))
}

fn limits(events: &[Event], now: u64) -> BTreeMap<String, u64> {
    let since = crate::hosts::held_since(events);
    let hits = events.iter().filter(|e| e.kind == "usage-limit" && e.ts >= since);
    let each = hits.filter_map(|e| Some((e.str("account")?.to_string(), e.val("until").as_u64()?)));
    each.filter(|(_, until)| *until > now).collect()
}

/// `all` with each login a lane hit the usage limit on (since the last `host-on`, until its reset) marked limited.
pub fn limited(mut all: Vec<proto::Account>, events: &[Event], now: u64) -> Vec<proto::Account> {
    let hit = limits(events, now);
    for x in all.iter_mut().filter(|x| ready(x)) {
        if let Some(until) = hit.get(&login(x)) {
            set_flow(x, AccountFlow::AtLimit);
            x.limited_until = Some(*until);
        }
    }
    all
}

fn hit_on(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    all: &[proto::Account],
    (agent, sp): (&str, &Event),
    a: &Session,
) -> Result<Option<String>> {
    let Some(n) = a.account.as_deref().or(sp.str("account")).filter(|n| *n != "auto") else {
        return Ok(None);
    };
    let until = all
        .iter()
        .find(|x| x.provider == agent && x.name == n)
        .and_then(|x| x.limited_until);
    crate::hosts::hold_limit_at(ctx, cfg, r, (sp, Some(n)), a.note.as_deref().unwrap_or_default(), until)?;
    let at = format!("{agent}/{n}");
    Ok(limits(&working(&ctx.state)?, ctx.now).contains_key(&at).then_some(at))
}

fn login(x: &proto::Account) -> String {
    format!("{}/{}", x.provider, x.name)
}

fn seen_out(all: &[proto::Account], events: &[Event]) -> BTreeSet<String> {
    let seen = events
        .iter()
        .filter(|e| e.kind == "signed-out" && e.data.get("seen").is_some());
    seen.filter_map(|e| {
        let at = e.str("account")?;
        let signed_in = (events.iter()).any(|s| s.kind == "setup" && s.str("name") == Some(at) && s.ts > e.ts);
        let checked = |x: &proto::Account| x.checked_at.is_some_and(|c| c > e.ts);
        let ready = (all.iter()).any(|x| login(x) == at && ready(x) && checked(x));
        (!signed_in && !ready).then(|| at.to_string())
    })
    .collect()
}

/// `all` with each account a lane saw signed out (since its last sign-in, until shed lists it ready from a later check) marked signed out.
pub fn marked(mut all: Vec<proto::Account>, events: &[Event]) -> Vec<proto::Account> {
    let out = seen_out(&all, events);
    for x in all.iter_mut().filter(|x| out.contains(&login(x))) {
        set_flow(x, AccountFlow::SignedOut);
    }
    all
}

/// The account a start of agent `agent` asking for `a` runs on: `a`, or a ready named one (shed's preferred first) when `a` is signed out or a lane saw one `auto` could take signed out; the hold when none can run it.
pub fn pick(all: &[proto::Account], events: &[Event], agent: &str, a: &Account) -> Result<Account, Hold> {
    let seen = seen_out(all, events);
    let all = marked(all.to_vec(), events);
    let ready = (all.iter())
        .filter(|x| x.provider == agent && x.name != "default" && ready(x) && x.setup.is_empty())
        .min_by_key(|x| !x.preferred)
        .map(|x| Account::Named(x.name.clone()));
    let mine = seen
        .iter()
        .any(|at| at.split_once('/').is_some_and(|(p, _)| p == agent));
    match of(&all, agent, a) {
        Some(h) if matches!(h.why, Why::SignedOut | Why::Drifted) => ready.ok_or(h),
        Some(h) => Err(h),
        None if *a == Account::Auto && mine => Ok(ready.unwrap_or(Account::Auto)),
        None => Ok(a.clone()),
    }
}

/// Run `a` of agent `agent` shows the sign-in prompt on its shed account: that account's `agent/name`, alerted `signed-out` once per episode (until a sign-in) naming where its runs go; none off an account or without the prompt.
pub fn saw(
    ctx: &Ctx,
    cfg: &Config,
    all: &[proto::Account],
    events: &[Event],
    agent: &str,
    a: &Session,
) -> Result<Option<String>> {
    let Some(n) = a.account.as_deref().filter(|_| a.signed_out()) else {
        return Ok(None);
    };
    let at = format!("{agent}/{n}");
    let tried = events.iter().rfind(|e| e.kind == "setup" && e.str("name") == Some(&at));
    let key = format!("account:{at}:{:?}:{}", Why::SignedOut, tried.map_or(0, |e| e.ts));
    if events
        .iter()
        .any(|e| e.kind == "signed-out" && e.str("key") == Some(&key))
    {
        return Ok(Some(at));
    }
    let mut d = json!({"key": key, "account": at, "seen": a.name, "signin": at});
    let mut ev = events.to_vec();
    ev.push(Event::new(ctx.now, "drover", None, "signed-out", d.clone()));
    let head = format!(
        "{agent} account {n} is signed out ({} shows the sign-in prompt)",
        a.name
    );
    let fix = format!("sign in (shed account login {agent} {n})");
    let reason = match pick(all, &ev, agent, &Account::Auto) {
        Ok(to) => format!("{head}; its lanes move to {} → {fix}", to.word()),
        Err(_) => format!("{head}; no {agent} account is ready, its lanes wait → {fix}"),
    };
    d.put("reason", json!(reason));
    emit(&ctx.state, cfg, Event::new(ctx.now, "drover", None, "signed-out", d))?;
    Ok(Some(at))
}

/// Drive: each live lane showing the sign-in prompt (alerted by `saw`) or its usage limit on a shed account, while a ready account with room can take its role, is respawned there (its unsaved work saved to `wip/` first), logged `lane-moved` from and to; with none it waits.
pub fn moves(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) -> Result<()> {
    let Some(all) = ls(ctx, cfg, r).filter(|_| r.shed().is_some()) else {
        return Ok(());
    };
    for a in crate::session::live_on(r)?
        .iter()
        .filter(|a| a.signed_out() || a.limit_hit() || a.status() == Some(crate::session::Status::Limited))
    {
        let events = working(&ctx.state)?;
        let active = |s: &crate::events::IssueState| {
            let l = s.active_lane().filter(|l| l.1 == a.name && !s.done())?;
            Some((s.fleet.clone(), s.issue, l.0.to_string()))
        };
        let lane = crate::events::with_states(&events, |st| st.values().find_map(active));
        let sp = last_spawn(&events, &a.name).filter(|sp| crate::hosts::on_account(sp));
        let (Some((fleet, issue, role)), Some((sp, harness))) =
            (lane, sp.and_then(|sp| Some((sp, sp.str("harness")?))))
        else {
            continue;
        };
        let (from, why) = if a.signed_out() {
            (saw(ctx, cfg, &all, &events, harness, a)?, "signed out")
        } else {
            let hit = hit_on(ctx, cfg, r, &all, (harness, sp), a)?;
            if !a.limit_hit() {
                continue;
            }
            (hit, "usage limit")
        };
        let Some(from) = from else {
            continue;
        };
        if admit(ctx, cfg, r, harness, &cfg.account(&fleet, &role)).is_err() {
            continue;
        }
        let o = crate::spawn::Opts {
            supersede: true,
            why: Some(format!("{why} on {from}: move to a ready account")),
            ..Default::default()
        };
        let res = {
            let _all = crate::view::whole();
            crate::spawn::spawn(ctx, cfg, r, out, (&fleet, issue, &role), &o)
        };
        if let Err(e) = res {
            writeln!(out, "{}: move off {from} failed: {e:#}", a.name)?;
            continue;
        }
        let now = working(&ctx.state)?;
        let to = last_spawn(&now, &a.name)
            .and_then(|e| e.str("account"))
            .map(|n| format!("{harness}/{n}"));
        let d = json!({"agent": a.name, "from": from, "to": to, "why": why});
        emit(
            &ctx.state,
            cfg,
            Event::new(ctx.now, &fleet, Some(issue), "lane-moved", d),
        )?;
    }
    Ok(())
}

fn used(cfg: &Config) -> BTreeSet<(String, Account)> {
    let acp = cfg.fleet.iter().filter(|(n, _)| cfg.shed_for(n).is_some());
    let roles = acp.flat_map(|(n, f)| {
        let chat = cfg
            .chat
            .harness
            .iter()
            .map(|h| (h.clone(), cfg.account(n, "orchestrator")));
        let roles = f.role.iter().map(|(r, x)| (x.harness.clone(), cfg.account(n, r)));
        roles.chain(chat).collect::<Vec<_>>()
    });
    roles
        .filter(|(h, _)| crate::providers::get(h).acp().is_some())
        .collect()
}

/// The owner's allow of paid extra usage on login `account` (`agent/name`) until its fullest window resets: logged `usage-allowed` by `by`, its line back.
pub fn allow(ctx: &Ctx, cfg: &Config, r: &dyn Runner, account: &str, by: &str) -> Result<String> {
    let all = ls(ctx, cfg, r).unwrap_or_default();
    let x = all.iter().find(|x| format!("{}/{}", x.provider, x.name) == account);
    let Some(x) = x.filter(|x| extra(x)) else {
        return refused("NOT_EXTRA", format!("{account} draws no paid extra usage now"));
    };
    let Some(until) = windows(x, ctx.now).first().and_then(|w| w.resets_at) else {
        return refused("NO_RESET", format!("{account} has no window reset time from shed"));
    };
    let d = json!({"account": account, "until": until, "by": by});
    crate::events::append(&ctx.state, &Event::new(ctx.now, "drover", None, "usage-allowed", d))?;
    Ok(format!(
        "{account} may draw extra usage until {}",
        reset(r, Some(until))
    ))
}

/// `check`'s alerts: one `signed-out` or `usage-limit` per account and episode (until a sign-in, or a limit's end), with the [sign in] it offers, and one pushed `extra-usage` per login and window.
pub fn alerts(ctx: &Ctx, cfg: &Config, r: &dyn Runner, events: &[Event]) -> Vec<Event> {
    let now = ctx.now;
    let Some(all) = ls(ctx, cfg, r).map(|all| marked(all, events)) else {
        return vec![];
    };
    let agents: BTreeSet<String> = used(cfg).into_iter().map(|(h, _)| h).collect();
    let open = allowed(events, now);
    let drawing = all
        .iter()
        .filter(|x| x.name != "default" && agents.contains(&x.provider) && extra(x));
    let extra: Vec<_> = drawing
        .map(|x| (format!("{}/{}", x.provider, x.name), x))
        .filter(|(at, _)| !open.contains_key(at))
        .map(|(at, x)| {
            let reset = windows(x, now).first().and_then(|w| w.resets_at);
            let line = one(r, &x.provider, &x.name, &Why::Extra(reset));
            let key = format!("usage:{at}:{}", reset.unwrap_or_default());
            let d = json!({"key": key, "account": at, "reason": line});
            Event::new(now, "drover", None, "extra-usage", d).push()
        })
        .collect();
    let holds = used(cfg).into_iter().filter_map(|(h, a)| of(&all, &h, &a));
    let holds: std::collections::BTreeMap<_, _> = holds
        .filter(|h| !matches!(h.why, Why::Setup(_)))
        .map(|h| (format!("{}/{}", h.agent, h.name.as_deref().unwrap_or_default()), h))
        .collect();
    let alert = |(at, h): (String, Hold)| {
        let tried = events.iter().rfind(|e| e.kind == "setup" && e.str("name") == Some(&at));
        let kind = if matches!(h.why, Why::Limited(_)) {
            "usage-limit"
        } else {
            "signed-out"
        };
        let key = format!("account:{at}:{:?}:{}", h.why, tried.map_or(0, |e| e.ts));
        let mut d = json!({"key": key, "account": at, "reason": h.line(r), "signin": h.signin()});
        if let Why::Limited(Some(until)) = h.why {
            d.put("until", json!(until));
        }
        Event::new(now, "drover", None, kind, d)
    };
    holds.into_iter().map(alert).chain(extra).collect()
}

thread_local! {
    static PASS: std::cell::RefCell<Option<Vec<proto::Account>>> = const { std::cell::RefCell::new(None) };
}

pub(crate) struct Scope(Option<Vec<proto::Account>>);

impl Drop for Scope {
    fn drop(&mut self) {
        PASS.set(self.0.take());
    }
}

pub(crate) fn scope(ctx: &Ctx, cfg: &Config, r: &dyn Runner) -> Scope {
    Scope(PASS.replace(ls(ctx, cfg, r)))
}

pub(crate) fn cached(ctx: &Ctx) -> Option<Vec<proto::Account>> {
    if let Some(k) = crate::changes::known(ctx) {
        return Some(k.accounts);
    }
    PASS.with_borrow(Clone::clone)
}

pub(crate) fn limit_hold(e: &anyhow::Error) -> bool {
    let msg = format!("{e:#}");
    msg.contains("LOGIN_NEEDED")
        && (msg.contains("usage limit") || msg.contains("past the reserve") || msg.contains("paid extra usage"))
}

fn lane_provider(cfg: &Config, sp: &Event) -> Option<String> {
    if let Some(h) = sp.str("harness").filter(|h| !h.is_empty()) {
        return Some(h.to_string());
    }
    if let Some(a) = sp
        .val("runs_on")
        .get("agent")
        .and_then(serde_json::Value::as_str)
        .filter(|a| !a.is_empty())
    {
        return Some(crate::providers::of_agent(a).unwrap_or(a).to_string());
    }
    let role = sp.str("role").unwrap_or_default();
    let r = cfg.fleet.get(&sp.fleet)?.role.get(role)?;
    if !r.harness.is_empty() {
        return Some(r.harness.clone());
    }
    r.agent
        .as_deref()
        .map(|a| crate::providers::of_agent(a).unwrap_or(a).to_string())
}

fn lane_account(cfg: &Config, sp: &Event, session: Option<&Session>) -> Option<(String, Account)> {
    let provider = lane_provider(cfg, sp)?;
    let named = session
        .and_then(|s| s.account.as_deref())
        .or_else(|| sp.str("account"))
        .filter(|n| !n.is_empty() && *n != "auto");
    let acct = match named {
        Some(n) => Account::Named(n.to_string()),
        None => cfg.account(&sp.fleet, sp.str("role").unwrap_or_default()),
    };
    Some((provider, acct))
}

pub(crate) fn lane_limited(
    ctx: &Ctx,
    cfg: &Config,
    r: Option<&dyn Runner>,
    events: &[Event],
    sp: &Event,
    session: Option<&Session>,
) -> bool {
    let Some((provider, acct)) = lane_account(cfg, sp, session) else {
        return false;
    };
    let all = cached(ctx).or_else(|| r.and_then(|r| ls(ctx, cfg, r)));
    if let Some(all) = all {
        let all = limited(all, events, ctx.now);
        match &acct {
            Account::Named(n) => {
                if let Some(x) = all.iter().find(|x| x.provider == provider && x.name == *n) {
                    let at_limit = x
                        .flow
                        .as_ref()
                        .is_some_and(|f| matches!(f.state, AccountFlow::AtLimit | AccountFlow::Switched));
                    return at_limit && x.limited_until.is_none_or(|u| ctx.now < u);
                }
            }
            Account::Auto => {
                return matches!(of(&all, &provider, &Account::Auto).map(|h| h.why), Some(Why::Limited(u)) if u.is_none_or(|t| ctx.now < t));
            }
        }
    }
    let since = crate::hosts::held_since(events);
    let key = match &acct {
        Account::Named(n) => Some(format!("{provider}/{n}")),
        Account::Auto => None,
    };
    let agent = sp.str("agent");
    events
        .iter()
        .rev()
        .filter(|e| e.kind == "usage-limit" && e.ts >= since)
        .filter(|e| {
            key.as_deref().is_some_and(|k| e.str("account") == Some(k))
                || (e.ts >= sp.ts && agent.is_some_and(|a| e.str("agent") == Some(a)))
        })
        .any(|e| e.val("until").as_u64().is_some_and(|u| u > ctx.now))
}

pub(crate) fn lane_is_limited(
    ctx: &Ctx,
    cfg: &Config,
    r: Option<&dyn Runner>,
    events: &[Event],
    agents: &[Session],
    lane: &str,
) -> bool {
    let Some(sp) = last_spawn(events, lane) else {
        return false;
    };
    let session = agents.iter().find(|a| a.name == lane);
    lane_limited(ctx, cfg, r, events, sp, session)
}

pub(crate) fn lane_reset(
    ctx: &Ctx,
    cfg: &Config,
    events: &[Event],
    sp: &Event,
    session: Option<&Session>,
) -> Option<u64> {
    let (provider, acct) = lane_account(cfg, sp, session)?;
    if let Some(all) = cached(ctx) {
        let from_shed = match &acct {
            Account::Named(n) => all
                .iter()
                .find(|x| x.provider == provider && x.name == *n)
                .and_then(|x| x.limited_until),
            Account::Auto => of(&all, &provider, &Account::Auto).and_then(|h| match h.why {
                Why::Limited(u) => u,
                _ => None,
            }),
        };
        if let Some(u) = from_shed.filter(|u| *u >= sp.ts) {
            return Some(u);
        }
    }
    let since = crate::hosts::held_since(events);
    let key = match &acct {
        Account::Named(n) => Some(format!("{provider}/{n}")),
        Account::Auto => None,
    };
    let agent = sp.str("agent");
    events
        .iter()
        .rev()
        .filter(|e| e.kind == "usage-limit" && e.ts >= since)
        .filter(|e| {
            key.as_deref().is_some_and(|k| e.str("account") == Some(k))
                || (e.ts >= sp.ts && agent.is_some_and(|a| e.str("agent") == Some(a)))
        })
        .find_map(|e| e.val("until").as_u64().filter(|u| *u >= sp.ts))
}

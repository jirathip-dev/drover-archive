use crate::{
    config::Config,
    events::{self, Event},
    gate::{refuse, refused},
    runner::Runner,
    Ctx,
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Write,
    path::Path,
};

#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(value_parser=["reserve","renew","release","submit","approve","revise","revoke","status","list"])]
    action: String,
    #[arg(value_name = "FLEET#N")]
    targets: Vec<String>,
    #[arg(long)]
    by: Option<String>,
    #[arg(long,default_value_t=240,value_parser=clap::value_parser!(u64).range(1..=1440))]
    minutes: u64,
    #[arg(long)]
    head: Option<String>,
    #[arg(long)]
    evidence: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
struct Draft {
    by: String,
    until: u64,
    head: String,
    evidence: String,
    phase: String,
}

#[derive(Serialize)]
struct StatusRow {
    #[serde(flatten)]
    draft: Draft,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_head: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    head_matches: Option<bool>,
}

fn is_impl_role(role: &str) -> bool {
    !matches!(role, "design" | "architect" | "rev" | "verify" | "orchestrator")
}

fn drafts(ev: &[Event], now: u64) -> BTreeMap<String, Draft> {
    let mut map = BTreeMap::new();
    for e in events::of_kind(ev, &["interactive"]) {
        if let Some(items) = e.data.get("items").and_then(serde_json::Value::as_object) {
            for (key, value) in items {
                if let Ok(d) = serde_json::from_value::<Draft>(value.clone()) {
                    map.insert(key.clone(), (e.seq, d));
                }
            }
        }
    }
    map.into_iter()
        .filter_map(|(key, (seq, d))| {
            let (fleet, num) = key.split_once('#')?;
            let n: u64 = num.parse().ok()?;
            let mine = events::of_issue(ev, fleet, n);
            let ended = |e: &&Event| {
                e.seq > seq && matches!(e.kind.as_str(), "merged" | "closed" | "closed-other" | "closed-dup")
            };
            if mine.iter().any(ended) {
                return None;
            }
            match d.phase.as_str() {
                "approved" => {
                    let started =
                        |e: &&Event| e.seq > seq && e.kind == "spawn" && e.str("role").is_some_and(is_impl_role);
                    if mine.iter().any(started) {
                        return None;
                    }
                }
                "review" | "invalidated" => {}
                "reserved" if d.until > now => {}
                _ => return None,
            }
            Some((key, d))
        })
        .collect()
}

pub(crate) fn pending(ev: &[Event], now: u64, fleet: &str, n: u64) -> bool {
    drafts(ev, now).contains_key(&format!("{fleet}#{n}"))
}

pub(crate) fn holds(ev: &[Event], now: u64) -> BTreeMap<String, String> {
    drafts(ev, now)
        .into_iter()
        .filter(|(_, d)| d.phase != "approved")
        .map(|(k, d)| (k, format!("interactive {} by {}", d.phase, d.by)))
        .collect()
}

fn lock(ctx: &Ctx, key: &str) -> Result<File> {
    let dir = ctx.state.with_file_name("interactive-locks");
    std::fs::create_dir_all(&dir)?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(crate::devices::sha256(key.as_bytes())))?;
    file.try_lock().map_err(|_| {
        refuse(
            "INTERACTIVE_BUSY",
            format!("{key} is busy with another reservation or lane start; retry shortly"),
        )
    })?;
    Ok(file)
}

fn head_opt(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, n: u64) -> Result<Option<String>> {
    let branch = crate::gate::branch_of(crate::gate::issue_state(ctx, fleet, n)?.as_ref(), n);
    Ok(cfg.fleet(fleet)?.forge(ctx, r).branch_head(&branch).ok())
}

fn invalidate(ctx: &Ctx, key: &str, mut d: Draft, observed: Option<&str>) -> Result<()> {
    d.phase = "invalidated".into();
    let mut items = BTreeMap::new();
    items.insert(key, d);
    let data = serde_json::json!({
        "items": items,
        "action": "invalidate",
        "by": "drover",
        "observed_head": observed,
    });
    events::append(
        &ctx.state,
        &Event::new(ctx.now, "all", None, "interactive", data).passive(),
    )
}

fn approved(ctx: &Ctx, fleet: &str, n: u64) -> Result<Option<Draft>> {
    let ev = events::working(&ctx.state)?;
    let key = format!("{fleet}#{n}");
    let Some(d) = drafts(&ev, ctx.now).remove(&key) else {
        return Ok(None);
    };
    if d.phase != "approved" {
        return refused(
            "RESERVED",
            format!(
                "{key} is in interactive {} by {}; release, approve or revoke first",
                d.phase, d.by
            ),
        );
    }
    Ok(Some(d))
}

pub(crate) fn admit(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    fleet: &str,
    n: u64,
    dry_run: bool,
) -> Result<Option<File>> {
    crate::recovery::check(&events::working(&ctx.state)?, fleet, n)?;
    if n == 0 || cfg.fleet(fleet)?.forge_dir().is_none() {
        return Ok(None);
    }
    let key = format!("{fleet}#{n}");
    let guard = lock(ctx, &key)?;
    if let Some(d) = approved(ctx, fleet, n)? {
        let actual = head_opt(ctx, cfg, r, fleet, n)?;
        if actual.as_deref() != Some(d.head.as_str()) {
            let expected = d.head.clone();
            if !dry_run {
                invalidate(ctx, &key, d, actual.as_deref())?;
            }
            return refused(
                "DRAFT_CHANGED",
                format!(
                    "{key} approved commit {expected} no longer matches branch head {}; run `drover interactive revise {key}` or `revoke {key}`",
                    actual.as_deref().unwrap_or("missing")
                ),
            );
        }
    }
    Ok(Some(guard))
}

pub(crate) fn verify_base(
    ctx: &Ctx,
    r: &dyn Runner,
    (fleet, n): (&str, u64),
    dir: &Path,
    base: &str,
    dry_run: bool,
) -> Result<()> {
    if let Some(d) = approved(ctx, fleet, n)? {
        let resolved = crate::forge::git::resolve(r, dir, base)
            .ok()
            .map(crate::forge::git::Oid::into_string);
        if resolved.as_deref() != Some(d.head.as_str()) {
            let key = format!("{fleet}#{n}");
            let expected = d.head.clone();
            if !dry_run {
                invalidate(ctx, &key, d, resolved.as_deref())?;
            }
            return refused(
                "DRAFT_CHANGED",
                format!(
                    "{key} fetched {base} ({}) does not match approved commit {expected}; run `drover interactive revise {key}` or `revoke {key}`",
                    resolved.as_deref().unwrap_or("missing")
                ),
            );
        }
    }
    Ok(())
}

fn valid_by(who: &str) -> bool {
    !who.is_empty()
        && who.len() <= 64
        && !who.contains(char::is_control)
        && !matches!(who, "owner" | "drive" | "drover" | "lane")
        && !who.starts_with("orchestrator-")
        && !crate::callers::is_agent(who)
}

fn parse_target(cfg: &Config, key: &str) -> Result<(String, u64)> {
    let Some((fleet, num)) = key.split_once('#') else {
        return refused("BAD_VALUE", format!("expected FLEET#N, got `{key}`"));
    };
    let Ok(n) = num.parse::<u64>() else {
        return refused("BAD_VALUE", format!("expected FLEET#N with numeric issue, got `{key}`"));
    };
    if n == 0 || num != n.to_string() {
        return refused("BAD_VALUE", format!("expected positive canonical issue in `{key}`"));
    }
    let f = cfg
        .fleet
        .get(fleet)
        .ok_or_else(|| refuse("BAD_VALUE", format!("unknown fleet `{fleet}` in `{key}`")))?;
    if f.forge_dir().is_none() {
        return refused(
            "BAD_VALUE",
            format!("fleet `{fleet}` is not a local forge: interactive drafts require a local forge"),
        );
    }
    Ok((fleet.to_string(), n))
}

fn transition(a: &Args, old: Option<Draft>, now: u64, actual: Option<&str>, actor: &str) -> Result<Draft> {
    let expires = now.saturating_add(a.minutes.saturating_mul(60));
    let who = a.by.as_deref().unwrap_or_default().trim();
    if a.action == "reserve" {
        if let Some(d) = old {
            return refused(
                "RESERVED",
                format!("already in interactive {} by {}; use renew or release", d.phase, d.by),
            );
        }
        if !valid_by(who) {
            return refused(
                "BAD_VALUE",
                "supply a valid --by session label (1-64 non-control chars, not owner/drive/orchestrator-/mcp-)",
            );
        }
        return Ok(Draft {
            by: who.into(),
            until: expires,
            phase: "reserved".into(),
            ..Draft::default()
        });
    }
    let Some(mut d) = old else {
        return refused("NO_RESERVATION", "no active interactive reservation for this issue");
    };
    let owner = matches!(a.action.as_str(), "approve" | "revoke" | "revise");
    if owner {
        if actor != "owner" || a.by.is_some() {
            return refused("OWNER_ONLY", "owner decision requires the host owner without --by");
        }
    } else if who != d.by {
        return refused(
            "RESERVED",
            format!("held by `{}`; matching --by is required (or owner `revoke`)", d.by),
        );
    }
    match a.action.as_str() {
        "renew" if d.phase == "reserved" => d.until = expires,
        "submit" if d.phase == "reserved" => {
            let Some(head) = a.head.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                return refused("BAD_VALUE", "supply --head with the pushed full commit sha");
            };
            if actual != Some(head) {
                return refused(
                    "DRAFT_CHANGED",
                    format!(
                        "branch head {} does not match --head {head}; push the draft first",
                        actual.unwrap_or("missing")
                    ),
                );
            }
            let Some(ev) = a
                .evidence
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 4096)
            else {
                return refused("BAD_VALUE", "supply non-empty --evidence (at most 4096 bytes)");
            };
            d.evidence = ev.into();
            d.head = head.into();
            d.phase = "review".into();
        }
        "approve" if d.phase == "review" => {
            let Some(head) = a.head.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                return refused("BAD_VALUE", "supply --head with the exact submitted commit sha");
            };
            if actual != Some(head) || d.head != head {
                return refused(
                    "DRAFT_CHANGED",
                    format!(
                        "submitted head {} and branch head {} must both match --head {head}; revise and resubmit",
                        d.head,
                        actual.unwrap_or("missing")
                    ),
                );
            }
            d.phase = "approved".into();
        }
        "revise" if d.phase != "reserved" => {
            d.phase = "reserved".into();
            d.until = expires;
            d.head.clear();
            d.evidence.clear();
        }
        "release" if d.phase == "reserved" => d.phase = "released".into(),
        "revoke" => d.phase = "released".into(),
        _ => {
            return refused(
                "BAD_TRANSITION",
                format!("cannot `{}` from interactive phase `{}`", a.action, d.phase),
            );
        }
    }
    Ok(d)
}

fn status_rows(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    ev: &[Event],
    targets: &[String],
) -> Result<BTreeMap<String, StatusRow>> {
    let mut filter = BTreeSet::new();
    for key in targets {
        parse_target(cfg, key)?;
        filter.insert(key.clone());
    }
    let mut out = BTreeMap::new();
    for (key, draft) in drafts(ev, ctx.now) {
        if !filter.is_empty() && !filter.contains(&key) {
            continue;
        }
        let (current_head, head_matches) = if draft.head.is_empty() {
            (None, None)
        } else if let Some((fleet, num)) = key.split_once('#') {
            let current = num
                .parse::<u64>()
                .ok()
                .filter(|_| cfg.fleet.get(fleet).is_some_and(|f| f.forge_dir().is_some()))
                .and_then(|n| head_opt(ctx, cfg, r, fleet, n).ok().flatten());
            let matches = current.as_deref() == Some(draft.head.as_str());
            (current, Some(matches))
        } else {
            (None, Some(false))
        };
        out.insert(
            key,
            StatusRow {
                draft,
                current_head,
                head_matches,
            },
        );
    }
    Ok(out)
}

pub(crate) fn command(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: &Args) -> Result<()> {
    command_as(ctx, cfg, r, out, a, &crate::orchestrator::actor())
}

fn command_as(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: &Args, actor: &str) -> Result<()> {
    if matches!(a.action.as_str(), "list" | "status") {
        let ev = events::working(&ctx.state)?;
        let rows = status_rows(ctx, cfg, r, &ev, &a.targets)?;
        writeln!(out, "{}", serde_json::to_string(&rows)?)?;
        return Ok(());
    }
    if actor != "owner" {
        return refused(
            "OWNER_ONLY",
            "interactive reservations are host-only, never inside a lane or orchestrator",
        );
    }
    if a.targets.is_empty() {
        return refused("BAD_VALUE", "expected at least one FLEET#N target");
    }
    if a.targets.len() > 1 && !matches!(a.action.as_str(), "reserve" | "renew" | "release" | "revoke") {
        return refused("BAD_VALUE", format!("`{}` takes one FLEET#N target", a.action));
    }
    let mut parsed = Vec::with_capacity(a.targets.len());
    let mut seen = BTreeSet::new();
    for key in &a.targets {
        let (fleet, n) = parse_target(cfg, key)?;
        if !seen.insert(key.clone()) {
            return refused("BAD_VALUE", format!("duplicate target `{key}`"));
        }
        parsed.push((key.clone(), fleet, n));
    }
    let mut guards = Vec::with_capacity(seen.len());
    for key in &seen {
        guards.push(lock(ctx, key)?);
    }
    let ev = events::working(&ctx.state)?;
    let mut active = drafts(&ev, ctx.now);
    let mut changes = BTreeMap::new();
    for (key, fleet, n) in &parsed {
        if !matches!(a.action.as_str(), "revoke" | "release") {
            let queued = crate::queue::replay(&ev, fleet).iter().any(|i| i.issue == *n);
            let state = ev.states.get(&(fleet.clone(), *n));
            let idle = state.is_none_or(|s| s.state == "queued" && s.lane.is_none() && s.active_lane().is_none());
            let starting = crate::queue::starting(ctx, &ev, fleet).contains(n);
            if !queued || !idle || starting {
                return refused(
                    "NOT_QUEUED",
                    format!("{key} is not an idle queued issue; active or starting work cannot be reserved"),
                );
            }
        }
        let actual = if matches!(a.action.as_str(), "submit" | "approve") {
            head_opt(ctx, cfg, r, fleet, *n)?
        } else {
            None
        };
        changes.insert(
            key.clone(),
            transition(a, active.remove(key), ctx.now, actual.as_deref(), actor)?,
        );
    }
    let data = serde_json::json!({"items": changes, "action": a.action, "by": a.by.as_deref().unwrap_or("owner")});
    events::append(
        &ctx.state,
        &Event::new(ctx.now, "all", None, "interactive", data.clone()).passive(),
    )?;
    drop(guards);
    writeln!(out, "{data}")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::Refusal;
    use crate::runner::Real;
    use std::path::PathBuf;

    struct TempDir(PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    fn args(action: &str) -> Args {
        Args {
            action: action.into(),
            targets: vec!["app#4".into()],
            by: Some("session-a".into()),
            minutes: 3,
            head: None,
            evidence: None,
        }
    }

    fn code(res: Result<Draft>) -> &'static str {
        res.unwrap_err().downcast_ref::<Refusal>().unwrap().code
    }

    #[test]
    fn expires_but_submitted_work_needs_exact_owner_decision() -> Result<()> {
        let mut a = args("reserve");
        let held = transition(&a, None, 10, None, "owner")?;
        let event = |d: Draft| {
            Event::new(
                10,
                "all",
                None,
                "interactive",
                serde_json::json!({"items": {"app#4": d}}),
            )
            .passive()
        };
        assert!(holds(&[event(held.clone())], 190).is_empty());
        a.action = "submit".into();
        a.head = Some("aa".into());
        a.evidence = Some("tests passed".into());
        let review = transition(&a, Some(held), 12, Some("aa"), "owner")?;
        assert!(holds(&[event(review.clone())], 999).contains_key("app#4"));
        a.action = "approve".into();
        assert_eq!(
            code(transition(&a, Some(review.clone()), 999, Some("aa"), "owner")),
            "OWNER_ONLY"
        );
        a.by = None;
        assert_eq!(
            code(transition(&a, Some(review.clone()), 999, Some("aa"), "lane-1")),
            "OWNER_ONLY"
        );
        assert_eq!(
            code(transition(&a, Some(review.clone()), 999, Some("bb"), "owner")),
            "DRAFT_CHANGED"
        );
        a.head = Some("bb".into());
        assert_eq!(
            code(transition(&a, Some(review.clone()), 999, Some("bb"), "owner")),
            "DRAFT_CHANGED"
        );
        a.head = Some("aa".into());
        assert_eq!(
            transition(&a, Some(review), 999, Some("aa"), "owner")?.phase,
            "approved"
        );
        Ok(())
    }

    #[test]
    fn batch_and_spawn_are_mutually_exclusive() -> Result<()> {
        let tmp = TempDir(std::env::temp_dir().join(format!(
            "interactive-test-{}-{}",
            crate::runner::pid(),
            crate::clock::nanos()
        )));
        std::fs::create_dir_all(&tmp.0)?;
        let ctx = Ctx {
            config: tmp.0.join("fleet.toml"),
            state: tmp.0.join("events.jsonl"),
            home: tmp.0.clone(),
            worktrees: tmp.0.join("work"),
            exe: "drover".into(),
            now: 1_000,
        };
        let mut raw = String::new();
        for f in ["app", "lib"] {
            raw.push_str(&format!("[fleet.{f}]\nrepo='o/{f}'\nlocal='/tmp/{f}'\nintegration='staging'\nforge='local'\nforge_path='/tmp/{f}.git'\nlocal_check='true'\nissue_start=1\n"));
            events::append(
                &ctx.state,
                &Event::new(
                    ctx.now,
                    f,
                    None,
                    "queue",
                    crate::queue::op("add", &[4, 5], false, None, None, None),
                ),
            )?;
        }
        let cfg = Config::parse(&raw)?;
        let mut a = args("reserve");
        a.targets.push("lib#4".into());
        let issue = |a: &Args| command_as(&ctx, &cfg, &Real, &mut Vec::new(), a, "owner");
        assert_eq!(
            command_as(&ctx, &cfg, &Real, &mut Vec::new(), &a, "drover-impl-3340")
                .unwrap_err()
                .downcast_ref::<Refusal>()
                .unwrap()
                .code,
            "OWNER_ONLY"
        );
        let guard = admit(&ctx, &cfg, &Real, "lib", 4, false)?;
        assert_eq!(
            issue(&a).unwrap_err().downcast_ref::<Refusal>().unwrap().code,
            "INTERACTIVE_BUSY"
        );
        assert!(drafts(&events::working(&ctx.state)?, ctx.now).is_empty());
        drop(guard);
        issue(&a)?;
        assert_eq!(
            issue(&a).unwrap_err().downcast_ref::<Refusal>().unwrap().code,
            "RESERVED"
        );
        assert_eq!(
            admit(&ctx, &cfg, &Real, "lib", 4, false)
                .unwrap_err()
                .downcast_ref::<Refusal>()
                .unwrap()
                .code,
            "RESERVED"
        );
        let (_view, log) = crate::view::open(&ctx.state)?;
        assert_eq!(crate::queue::next_at(&log, "app", ctx.now).1, "5");
        assert_eq!(crate::queue::next_at(&log, "lib", ctx.now).1, "5");
        a.action = "release".into();
        issue(&a)?;
        assert_eq!(
            crate::queue::next_at(&events::working(&ctx.state)?, "lib", ctx.now).1,
            "4"
        );
        Ok(())
    }
}

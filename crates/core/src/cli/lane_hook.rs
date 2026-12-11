use super::lane_event;
use crate::config::Config;
use crate::events::Json;
use crate::hook;
use crate::runner::{self, Runner};
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::io::{Read, Write};

pub(super) fn run_hook(
    ctx: &Ctx,
    r: &dyn Runner,
    out: &mut dyn Write,
    stdin: &mut dyn Read,
    reviewer: bool,
) -> Result<()> {
    let mut buf = String::new();
    stdin.read_to_string(&mut buf)?;
    let lane = crate::config::env_os("DROVER_LANE").or_else(|| crate::config::env_os("FLEET_LANE"));
    let Some(lane) = lane.filter(|v| !v.is_empty()).map(|v| v.to_string_lossy().into_owned()) else {
        return Ok(());
    };
    let Ok(input) = serde_json::from_str::<serde_json::Value>(&buf) else {
        return fail_closed(ctx, out, &serde_json::Value::Null, "its input is not JSON");
    };
    let both = crate::config::env("DROVER_GUARD").as_deref() == Some("both");
    if both && (hook::after(&input) || !hook::pre_call(&input)) {
        return Ok(());
    }
    let term = crate::config::env("SHED").filter(|_| !both);
    if let (Some(name), Some(state)) = (term, hook::reported(&input)) {
        let w = r
            .shed()
            .map_or_else(|| crate::shed::Wire::Socket(crate::shed::default_socket()), |b| b.wire);
        let report = crate::shed::proto::Reported {
            state: state.into(),
            ..Default::default()
        };
        if let Err(e) = crate::shed::call(
            r,
            &w,
            crate::shed::proto::Method::State,
            json!(crate::shed::proto::StateParams { name, report }),
        ) {
            crate::stderr!("drover hook: shed state: {e:#}");
        }
    }
    let mark = hook::turn_mark(&ctx.state, &lane);
    let turned = || std::fs::read_to_string(&mark).is_ok_and(|m| m == "turn");
    if let Some(why) = hook::kick_why(&input).filter(|w| *w != "stop" || !turned()) {
        let lane = crate::config::env("DROVER_LANE").unwrap_or_default();
        let mut it = lane.split(':');
        if let (Some(f), Some(n)) = (it.next(), it.next().and_then(|n| n.parse().ok())) {
            let id = input.at("tool_use_id").as_str().filter(|_| why == "push");
            crate::drive::kick_once(ctx, r, (f, n), why, id);
        }
    }
    let builds = || hook::lane_rules(ctx, &lane).is_ok_and(|r| r.builds);
    if let Some(v) = hook::turn_end(&input, &mark, builds) {
        writeln!(out, "{v}")?;
        return Ok(());
    }
    let thread = crate::config::env("DROVER_THREAD").unwrap_or_default();
    if let Some(text) = hook::issue_filed(&input).filter(|_| !thread.is_empty()) {
        if let Err(e) = Config::load(&ctx.config).and_then(|c| crate::propose::filed(ctx, &c, &thread, &text, &input)) {
            crate::stderr!("drover hook: {e:#}");
        }
    }
    if hook::after(&input) {
        return Ok(());
    }
    if input.at("tool_name").as_str().is_none_or(str::is_empty) {
        if hook::pre_call(&input) {
            return fail_closed(ctx, out, &input, "its input has no tool name");
        }
        return Ok(());
    }
    let (mut policy, heavy) = match hook::policy(ctx, r, &lane, reviewer, input.at("cwd").as_str()) {
        Ok(p) => p,
        Err(cause) => return fail_closed(ctx, out, &input, &cause),
    };
    policy.held = crate::callers::held(ctx, (policy.orchestrator, &thread), &input);
    let git = |d: &str, a: &[&str]| {
        runner::ok(r, "git", &[&["-C", d][..], a].concat())
            .ok()
            .map(|s| s.trim().to_string())
    };
    if let Some(reason) = hook::decide(&hook::call(&input), &policy, &git) {
        if policy.deny.iter().any(|d| d.reason() == reason) {
            lane_event(ctx, "hook-denied", json!({"rule": reason}));
        }
        writeln!(out, "{}", hook::deny_json(&input, &reason))?;
        return Ok(());
    }
    if both {
        return Ok(());
    }
    if let Some(v) = heavy.and_then(|h| hook::heavy(&input, &h, &ctx.exe)) {
        writeln!(out, "{v}")?;
        return Ok(());
    }
    if let Some(dir) = hook::push_dir(&input) {
        coauthor_warn(ctx, r, &dir, "HEAD");
    }
    if let Some(cmd) = hook::fleet_cmd(&input).filter(|_| !thread.is_empty()) {
        let mut d = json!({"thread": thread, "cmd": cmd});
        if let Some(g) = hook::group_of(cmd) {
            d.put("group", json!(g));
        }
        lane_event(ctx, "thread-cmd", d);
    }
    Ok(())
}

pub(super) fn run_acp(
    ctx: &Ctx,
    r: &dyn Runner,
    out: &mut dyn Write,
    stdin: &mut dyn Read,
    judge: &crate::acp::Judge,
) -> Result<()> {
    let mut buf = String::new();
    let got = stdin
        .read_to_string(&mut buf)
        .map_err(|e| format!("its input is unreadable ({e})"));
    let reason = match got.and_then(|_| crate::acp::answer(ctx, r, &buf, judge)) {
        Ok(reason) => reason,
        Err(cause) => {
            lane_event(ctx, "hook-failed-closed", json!({"cause": cause}));
            Some(format!("REFUSED HOOK_FAILED_CLOSED: {cause}; fix it, or ask the owner"))
        }
    };
    if let Some(why) = reason.as_ref().filter(|_| judge.probe.is_none()) {
        lane_event(ctx, "hook-denied", json!({"rule": why, "acp": true}));
    }
    writeln!(out, "{}", json!(crate::acp::Verdict::of(reason)))?;
    Ok(())
}

fn fail_closed(ctx: &Ctx, out: &mut dyn Write, input: &serde_json::Value, cause: &str) -> Result<()> {
    lane_event(ctx, "hook-failed-closed", json!({"cause": cause}));
    let reason = format!("REFUSED HOOK_FAILED_CLOSED: {cause}; fix it, or ask the owner");
    writeln!(out, "{}", hook::deny_json(input, &reason))?;
    Ok(())
}

fn coauthor_warn(ctx: &Ctx, r: &dyn Runner, dir: &str, rev: &str) {
    let msgs = runner::ok(r, "git", &["-C", dir, "log", rev, "--not", "--remotes", "--format=%B"]);
    let Some(trailer) = msgs.as_deref().ok().and_then(hook::ai_coauthor) else {
        return;
    };
    crate::stderr!("drover: warning: a pushed commit carries `{trailer}`; lanes add no AI co-author trailers");
    lane_event(ctx, "coauthor-trailer", json!({"line": trailer}));
}

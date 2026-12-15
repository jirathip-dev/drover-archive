use crate::config::Config;
use crate::devices::sha256;
use crate::events::{emit, working, Event, Json};
use crate::gate::refused;
use crate::runner::{argv, Runner};
use crate::{orchestrator, Ctx};
use anyhow::Result;
use serde_json::{json, Value};

mod send;
pub use send::{send_to_desk, sent_state};

pub(crate) fn run_cmd(ctx: &Ctx, cfg: &Config, r: &dyn Runner, cmd: crate::cli::CardCmd) -> Result<String> {
    use crate::cli::CardCmd;
    match cmd {
        CardCmd::Post {
            thread,
            command,
            why,
            blast,
            dir,
            timeout,
        } => {
            let c = Card {
                cmd: &command,
                why: &why,
                blast: &blast,
                dir: &dir,
                timeout,
            };
            post(ctx, cfg, r, &thread, &c)
        }
        CardCmd::Approve { id, sha } => settle(ctx, cfg, r, &id, true, sha.as_deref()),
        CardCmd::Deny { id } => settle(ctx, cfg, r, &id, false, None),
        CardCmd::Send { id, note } => Ok(send_to_desk(ctx, cfg, r, &id, note.as_deref(), "cli")?.1),
        CardCmd::Run { id } => run(ctx, cfg, r, &id),
    }
}

/// An approval's window: 15 min from the card's post.
pub const TTL: u64 = 900;

/// What a card asks to run: the command, why, what it touches, its folder and timeout (s).
pub struct Card<'a> {
    pub cmd: &'a str,
    pub why: &'a str,
    pub blast: &'a str,
    pub dir: &'a str,
    pub timeout: u64,
}

/// The hard no `cmd` is, even on an approved card, if any: a pattern guard over its lowercased words.
pub fn forbidden(cmd: &str) -> Option<&'static str> {
    let c = cmd.to_lowercase();
    let w: Vec<&str> = c
        .split(|ch: char| ch.is_whitespace() || "'\";|&()`".contains(ch))
        .filter(|w| !w.is_empty())
        .collect();
    let has = |x: &str| w.contains(&x);
    let any = |f: &dyn Fn(&str) -> bool| w.iter().any(|x| f(x));
    let secret = [
        "find-generic-password",
        "find-internet-password",
        "printenv",
        "tokens.env",
    ]
    .iter()
    .any(|x| has(x))
        || (has(crate::forge::gh::CLI) && has("auth") && has("token"))
        || (has("secret-tool") && has("lookup"))
        || any(&|x| x.contains('$') && ["token", "secret", "password", "key"].iter().any(|k| x.contains(k)));
    if secret {
        return Some("prints or sends a secret's value");
    }
    let prod = |x: &str| {
        x.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|p| p == "prod" || p == "production")
    };
    let wipe = ["rm", "delete", "drop", "destroy", "truncate", "purge"]
        .iter()
        .any(|x| has(x));
    if (has("terraform") && has("destroy")) || c.contains("drop database") || (wipe && any(&prod)) {
        return Some("deletes production data");
    }
    if has("filter-branch") || has("filter-repo") || force_push(&c) {
        return Some("force-pushes or rewrites history");
    }
    let del = has("delete") || has("-xdelete") || has("--method=delete");
    let cli = any(&|x| {
        let b = x.rsplit('/').next().unwrap_or(x);
        matches!(b, "drover" | "herdsman" | "fleet")
    });
    let force_promote = cli && has("promote") && any(&|x| x == "--force" || x.starts_with("--force="));
    let force_release = cli && has("release") && any(&|x| x == "--force" || x.starts_with("--force="));
    if (del && any(&|x| x.contains("protection") || x.contains("rulesets")))
        || has("--no-verify")
        || (has("drover") && has("timer") && has("remove"))
        || force_promote
        || force_release
    {
        return Some("turns off branch protection or drover's gates");
    }
    None
}

/// An owner override a card may run: `drover promote <fleet> --force --reason <why>` or `drover release <fleet> resume --force --reason <why>`.
pub struct Override {
    pub release: bool,
    pub fleet: String,
    pub reason: Option<String>,
}

/// `cmd` as an owner override, if it is exactly one of the two forms in plain words; a missing `--reason` is `None`.
pub fn override_of(cmd: &str) -> Option<Override> {
    let w = plain_words(cmd)?;
    let (cli, rest) = w.split_first()?;
    if cli.rsplit('/').next() != Some("drover") {
        return None;
    }
    let (release, fleet, flags) = match rest {
        [v, f, flags @ ..] if v == "promote" => (false, f, flags),
        [v, f, s, flags @ ..] if v == "release" && s == "resume" => (true, f, flags),
        _ => return None,
    };
    let (mut force, mut reason, mut it) = (false, None, flags.iter());
    while let Some(x) = it.next() {
        match x.as_str() {
            "--force" if !force => force = true,
            "--reason" if reason.is_none() => reason = Some(it.next().cloned().unwrap_or_default()),
            _ => return None,
        }
    }
    (force && !fleet.starts_with('-')).then(|| Override {
        release,
        fleet: fleet.clone(),
        reason,
    })
}

fn plain_words(cmd: &str) -> Option<Vec<String>> {
    if cmd.contains(['$', '`', '\\', '\n', '\r']) {
        return None;
    }
    let (mut words, mut w, mut quote, mut quoted) = (vec![], String::new(), None, false);
    for ch in cmd.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            None if ch == '\'' || ch == '"' => (quote, quoted) = (Some(ch), true),
            None if ch.is_whitespace() => {
                if quoted || !w.is_empty() {
                    words.push(std::mem::take(&mut w));
                }
                quoted = false;
            }
            None if ";|&()<>#*?[]{}~!".contains(ch) => return None,
            _ => w.push(ch),
        }
    }
    if quoted || !w.is_empty() {
        words.push(w);
    }
    quote.is_none().then_some(words)
}

/// Why no run card may run `cmd`, if so: a hard no, or a drover `--force` other than an owner override.
pub fn card_refusal(cmd: &str) -> Option<&'static str> {
    if override_of(cmd).is_some() {
        return None;
    }
    let c = cmd.to_lowercase();
    let w: Vec<&str> = c
        .split(|ch: char| ch.is_whitespace() || "'\";|&()`".contains(ch))
        .collect();
    let drover_force = w.iter().any(|x| x.rsplit('/').next() == Some("drover"))
        && w.iter().any(|x| *x == "--force" || x.starts_with("--force="));
    forbidden(cmd).or_else(|| {
        drover_force.then_some(
            "bypasses a guard with --force; only `drover promote <fleet> --force --reason <why>` or `drover release <fleet> resume --force --reason <why>` may be a card",
        )
    })
}

/// Who runs this command: the owner, or the owner through the approved run card it runs under.
pub fn by() -> String {
    crate::config::env("DROVER_CARD")
        .filter(|c| !c.is_empty())
        .map_or_else(|| "owner".into(), |c| format!("owner (card {c})"))
}

fn bypassed(ctx: &Ctx, cfg: &Config, r: &dyn Runner, events: &[Event], o: &Override) -> Option<String> {
    if !o.release {
        return crate::promote::blocked(ctx, cfg, r, &o.fleet);
    }
    match crate::cut::state::active(events, &o.fleet)?.phase {
        crate::cut::state::Phase::Failed { code, reason, .. } if code.starts_with("PROMOTE_") => {
            Some(format!("{code}: {reason}"))
        }
        _ => None,
    }
}

fn force_push(c: &str) -> bool {
    let force = |x: &String| {
        ["-f", "-d", "--delete", "--mirror"].contains(&x.as_str())
            || x.starts_with("--force")
            || x.starts_with(['+', ':'])
    };
    segments(c).iter().any(|s| {
        s.iter()
            .skip_while(|x| *x != "git")
            .skip_while(|x| *x != "push")
            .skip(1)
            .any(force)
            || s.iter().any(|w| w.contains(char::is_whitespace) && force_push(w))
    })
}

fn segments(c: &str) -> Vec<Vec<String>> {
    let (mut segs, mut seg, mut word, mut quote) = (vec![], vec![], String::new(), None);
    for ch in c.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None if ch.is_whitespace() || ";|&()`".contains(ch) => {
                if !word.is_empty() {
                    seg.push(std::mem::take(&mut word));
                }
                if ch == '\n' || !ch.is_whitespace() {
                    segs.push(std::mem::take(&mut seg));
                }
            }
            _ => word.push(ch),
        }
    }
    if !word.is_empty() {
        seg.push(word);
    }
    segs.push(seg);
    segs
}

/// `drover card post`: log card `r<n>` in `thread`; its id.
pub fn post(ctx: &Ctx, cfg: &Config, r: &dyn Runner, thread: &str, c: &Card) -> Result<String> {
    if let Some(w) = card_refusal(c.cmd) {
        return refused("CARD_FORBIDDEN", format!("this command {w}; no run card may"));
    }
    let over = override_of(c.cmd);
    let reason = over.as_ref().map(|o| o.reason.as_deref().unwrap_or_default().trim());
    if reason.is_some_and(str::is_empty) {
        return refused(
            "BAD_VALUE",
            "an override card needs a non-empty --reason: `drover promote <fleet> --force --reason <why>`",
        );
    }
    if [c.cmd, c.why, c.blast, c.dir].iter().any(|s| s.trim().is_empty()) || c.timeout == 0 {
        return refused(
            "BAD_VALUE",
            "a run card needs --cmd, --why, --blast, --dir and a timeout",
        );
    }
    let events = working(&ctx.state)?;
    let fleet = orchestrator::fleet_of(&events, thread)?;
    let id = format!("r{}", events.iter().filter(|e| e.kind == "run-card").count() + 1);
    let dir = std::path::absolute(c.dir)?.display().to_string();
    let mut d = json!({"thread": thread, "id": id, "cmd": c.cmd, "why": c.why, "blast": c.blast, "dir": dir,
        "host": "main", "timeout": c.timeout, "sha": sha256(c.cmd.as_bytes())});
    if let (Some(o), Some(why)) = (&over, reason) {
        d.put(
            "override",
            json!({"reason": why, "guard": bypassed(ctx, cfg, r, &events, o)}),
        );
    }
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, None, "run-card", d))?;
    Ok(id)
}

/// Card `id`'s `run-settled`, if any.
pub fn settled<'a>(events: &'a [Event], id: &str) -> Option<&'a Event> {
    let settled = crate::events::of_kind(events, &["run-settled"]);
    settled.into_iter().find(|e| e.str("id") == Some(id))
}

/// The owner's [approve] (`sha`: the prefix of the command's sha the owner saw, if the tap carries it) or [deny] on card `id`; the line the thread records.
pub fn settle(ctx: &Ctx, cfg: &Config, r: &dyn Runner, id: &str, approve: bool, sha: Option<&str>) -> Result<String> {
    settle_via(ctx, cfg, r, id, approve, sha, None)
}

/// `settle`, its `run-settled` logged `via` the surface the tap came from (the lifeboat's `lifeboat`).
pub fn settle_via(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    id: &str,
    approve: bool,
    sha: Option<&str>,
    via: Option<&str>,
) -> Result<String> {
    let events = working(&ctx.state)?;
    let Some(c) = events.iter().find(|e| e.kind == "run-card" && e.str("id") == Some(id)) else {
        return refused("NO_SUCH_CARD", format!("no run card {id}"));
    };
    if let Some(s) = settled(&events, id) {
        let how = if s.val("approved") == true {
            "ran already"
        } else {
            "was denied"
        };
        return refused("ALREADY_SETTLED", format!("{id} {how}; a new run needs a new card"));
    }
    let [thread, cmd, dir, sum] = ["thread", "cmd", "dir", "sha"].map(|k| c.str(k).unwrap_or_default());
    if approve && ctx.now > c.ts + TTL {
        return refused(
            "EXPIRED",
            format!("{id} expired 15 min after it was posted; post a new card"),
        );
    }
    if approve && (sha256(cmd.as_bytes()) != sum || sha.is_some_and(|s| s.is_empty() || !sum.starts_with(s))) {
        return refused(
            "CARD_CHANGED",
            format!("{id}'s command is not the one approved; post a new card"),
        );
    }
    if let Some(w) = card_refusal(cmd).filter(|_| approve) {
        return refused("CARD_FORBIDDEN", format!("{id}'s command {w}"));
    }
    let mut d = json!({"thread": thread, "id": id, "sha": sum, "by": "owner", "approved": approve});
    if let Some(v) = via {
        d.put("via", json!(v));
    }
    emit(&ctx.state, cfg, Event::new(ctx.now, &c.fleet, None, "run-settled", d))?;
    let line = if approve {
        let log = ctx.state.with_file_name(format!("run-{id}.log"));
        r.detach(&ctx.exe, &argv(&["card", "run", id]), &log)?;
        format!("run {id} approved by owner, running in {dir}…")
    } else {
        format!("run {id} denied by owner; nothing ran")
    };
    crate::thread::route::tell(ctx, cfg, r, thread, &line);
    Ok(line)
}

/// Run approved card `id` once, detached, up to its --timeout; log and post its exit code and output tail.
pub fn run(ctx: &Ctx, cfg: &Config, r: &dyn Runner, id: &str) -> Result<String> {
    let events = working(&ctx.state)?;
    let Some(c) = events.iter().find(|e| e.kind == "run-card" && e.str("id") == Some(id)) else {
        return refused("NO_SUCH_CARD", format!("no run card {id}"));
    };
    if settled(&events, id).is_none_or(|s| s.val("approved") != true) {
        return refused("NOT_APPROVED", format!("{id} is not approved; nothing ran"));
    }
    let ran = |e: &Event| matches!(e.kind.as_str(), "run-started" | "run-done") && e.str("id") == Some(id);
    if events.iter().any(ran) {
        return refused("ALREADY_SETTLED", format!("{id} ran already; post a new card"));
    }
    let [thread, cmd, dir, sum] = ["thread", "cmd", "dir", "sha"].map(|k| c.str(k).unwrap_or_default());
    let (pid, start) = (crate::runner::pid(), crate::now());
    let secs = c.val("timeout").as_u64().unwrap_or(600);
    let d = json!({"thread": thread, "id": id, "sha": sum, "pid": pid});
    emit(&ctx.state, cfg, Event::new(ctx.now, &c.fleet, None, "run-started", d))?;
    let out = ctx.state.with_file_name(format!("run-{id}.out"));
    let (sh, path) = (
        "exec >\"$3\" 2>&1; export DROVER_CARD=\"$4\"; cd -- \"$1\" && eval \"$2\"",
        out.display(),
    );
    let args = argv(&["-c", sh, "sh", dir, cmd, &path.to_string(), id]);
    let o = r.run_for("sh", &args, "", std::time::Duration::from_secs(secs));
    let (code, mut note) = o.map_or_else(|e| (-1, format!("{e:#}")), |o| (o.code, o.stdout + &o.stderr));
    if code == 124 {
        note = format!("killed after {secs}s (its --timeout)");
    }
    let text = std::fs::read_to_string(&out).unwrap_or_default() + &note;
    let mut tail: Vec<String> = text.lines().rev().take(20).map(crate::lanes::redact).collect();
    tail.reverse();
    let tail = tail.join("\n");
    let now = ctx.now + crate::now().saturating_sub(start);
    let ctx = &Ctx { now, ..ctx.clone() };
    let d = json!({"thread": thread, "id": id, "sha": sum, "by": "owner", "code": code, "tail": tail});
    emit(&ctx.state, cfg, Event::new(ctx.now, &c.fleet, None, "run-done", d))?;
    let line = format!("run {id} approved by owner, ran in {dir}: exit {code}\n```\n{tail}\n```");
    crate::thread::route::tell(ctx, cfg, r, thread, &line);
    if code == 124 {
        r.run("kill", &argv(&["-KILL", "--", &format!("-{pid}")])).ok();
    }
    Ok(line)
}

/// A card as the thread shows it: its command, why, blast radius and place, and how the owner settles it.
pub fn text(e: &Event) -> String {
    let s = |k: &str| e.str(k).unwrap_or_default();
    let id = s("id");
    let o = e.val("override");
    let over = o.get("reason").and_then(Value::as_str).map_or(String::new(), |why| {
        let guard = o.get("guard").and_then(Value::as_str).unwrap_or("none recorded");
        format!("OVERRIDE (owner-only): {why}\nguard bypassed: {guard}\n")
    });
    format!(
        "{over}run card {id}: `{}`\nwhy: {}\ntouches: {}\nruns on: {} host, {}\n[approve] drover card approve {id} --sha {} · [deny] drover card deny {id} (expires 15 min after posting)",
        s("cmd"),
        s("why"),
        s("blast"),
        s("host"),
        s("dir"),
        &s("sha")[..12.min(s("sha").len())]
    )
}

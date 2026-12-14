use crate::events::{append, fold, read, Event};
use crate::runner::Runner;
use crate::session::{Session, Status};
use crate::{gate, term, Ctx};
use anyhow::Result;
use serde_json::{json, Value};
use std::io::Write;

/// The prompt a waited-out lane gets.
pub const CONTINUE: &str = "continue";

/// `drover limit`'s arguments.
#[derive(clap::Args)]
pub struct Pick {
    fleet: String,
    issue: u64,
    #[arg(long, default_value = "owner", help = "Who picked it, as the log shows it")]
    by: String,
    #[arg(long, help = "An orchestrator's: the owner's exact line in its thread")]
    typed: Option<String>,
}

/// `drover limit`: the owner's pick, or an orchestrator's relay of the owner's typed line, then `wait`.
pub fn pick(ctx: &Ctx, r: &dyn Runner, out: &mut dyn Write, p: &Pick) -> Result<()> {
    let at = (p.fleet.as_str(), p.issue);
    Ok(writeln!(
        out,
        "{}",
        wait(ctx, r, at, by(ctx, p.typed.as_deref(), &p.by, at)?)?
    )?)
}

/// The owner's [wait] for `fleet` #`n`'s rate-limited lane: logged `limit-picked` by `by`, its line back; `due` sends `continue` at shed's reset time.
pub fn wait(ctx: &Ctx, r: &dyn Runner, (fleet, n): (&str, u64), by: &str) -> Result<String> {
    let events = read(&ctx.state)?;
    let lane = fold(&events).remove(&(fleet.to_string(), n));
    let lane = lane.as_ref().and_then(|s| s.active_lane()).map(|(_, l)| l.to_string());
    let a = lane.as_deref().and_then(|l| crate::session::get(r, l).ok().flatten());
    let Some(a) = a.filter(|a| a.status() == Some(Status::Limited)) else {
        return gate::refused("NOT_RATE_LIMITED", format!("{fleet} #{n} has no rate-limited lane"));
    };
    let reset = a.note.as_deref().unwrap_or_default();
    let Some(at) = reset_at(r, reset, ctx.now) else {
        return gate::refused(
            "NO_RESET",
            format!("{} is rate-limited with no reset time from shed", a.name),
        );
    };
    let d = json!({"agent": a.name, "pick": "wait", "by": by, "reset": reset, "at": at});
    append(
        &ctx.state,
        &Event::new(ctx.now, fleet, Some(n), "limit-picked", d).passive(),
    )?;
    let when = crate::usage::date(r, at, "+%H:%M");
    Ok(format!("{fleet} #{n}: {} gets `{CONTINUE}` at {when}", a.name))
}

pub(crate) fn reset_at(r: &dyn Runner, note: &str, now: u64) -> Option<u64> {
    let z = crate::usage::date(r, now, "+%z").parse::<i64>().unwrap_or(0);
    let off = z / 100 * 3600 + z % 100 * 60;
    parse_reset(note, now, off)
}

pub(crate) fn parse_reset(note: &str, anchor: u64, off_secs: i64) -> Option<u64> {
    if let Some(ts) = parse_iso_note(note) {
        return Some(ts);
    }
    if let Some(delta) = parse_relative(note) {
        return Some(anchor.saturating_add(delta));
    }
    let s = note
        .to_lowercase()
        .replace([',', '(', ')', '.'], " ")
        .replace(" am", "am")
        .replace(" pm", "pm");
    let words: Vec<&str> = s.split_whitespace().collect();
    let secs = words.iter().find_map(|w| {
        let hm = w.strip_suffix("am").or(w.strip_suffix("pm"))?;
        let (h, m) = hm.split_once(':').unwrap_or((hm, "0"));
        let pm = if w.ends_with("pm") { 12 } else { 0 };
        Some((h.parse::<u64>().ok()? % 12 + pm) * 3600 + m.parse::<u64>().ok()? * 60)
    })?;
    let months = "jan feb mar apr may jun jul aug sep oct nov dec";
    let date = words.windows(2).find_map(|w| {
        let [mon, day] = w else { return None };
        let m = u64::try_from(months.split(' ').position(|x| mon.starts_with(x))?).ok()? + 1;
        Some((m, day.parse::<u64>().ok()?))
    });
    let off = if words.iter().any(|w| matches!(*w, "utc" | "gmt")) {
        0
    } else {
        off_secs
    };
    let today = anchor.saturating_add_signed(off) / 86400;
    (today..today + 400)
        .filter(|&d| date.is_none_or(|md| md == crate::access::civil_month_day(d)))
        .map(|d| (d * 86400 + secs).saturating_add_signed(-off))
        .find(|&t| t > anchor)
}

fn parse_iso_note(note: &str) -> Option<u64> {
    note.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '"' | '\''))
        .find_map(parse_iso)
}

fn parse_iso(tok: &str) -> Option<u64> {
    let tok = tok.trim_end_matches('.');
    let (date, rest) = tok.split_once('T').or_else(|| tok.split_once('t'))?;
    let mut dp = date.split('-');
    let (y, m, d) = (
        dp.next()?.parse::<i64>().ok()?,
        dp.next()?.parse::<i64>().ok()?,
        dp.next()?.parse::<i64>().ok()?,
    );
    if dp.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let (time, off) = if let Some(t) = rest.strip_suffix('Z').or_else(|| rest.strip_suffix('z')) {
        (t, 0_i64)
    } else if let Some((t, o)) = rest.rsplit_once('+') {
        (t, parse_tz(o)?)
    } else if let Some((t, o)) = rest.rsplit_once('-') {
        (t, -parse_tz(o)?)
    } else {
        return None;
    };
    let time = time.split('.').next().unwrap_or(time);
    let mut tp = time.split(':');
    let (hh, mm, ss) = (
        tp.next()?.parse::<u64>().ok()?,
        tp.next()?.parse::<u64>().ok()?,
        tp.next().unwrap_or("0").parse::<u64>().ok()?,
    );
    if tp.next().is_some() || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let days = days_from_civil(y, m, d)?;
    let secs = days
        .checked_mul(86_400)?
        .checked_add(hh * 3600 + mm * 60 + ss)?
        .checked_add_signed(-off)?;
    Some(secs)
}

fn parse_tz(s: &str) -> Option<i64> {
    let (h, m) = s.split_once(':')?;
    let (hh, mm) = (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?);
    (hh <= 23 && mm <= 59).then_some(hh * 3600 + mm * 60)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> Option<u64> {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    u64::try_from(era * 146_097 + doe - 719_468).ok()
}

fn parse_relative(note: &str) -> Option<u64> {
    let lower = note.to_lowercase().replace([',', '(', ')', ';', '.'], " ");
    let words: Vec<&str> = lower.split_whitespace().collect();
    for (i, w) in words.iter().enumerate() {
        let Some((secs, parts)) = parse_dur_token(w) else {
            continue;
        };
        let cued = i > 0
            && words
                .get(i - 1)
                .is_some_and(|p| matches!(*p, "in" | "after" | "resets" | "reset" | "wait" | "again"));
        if parts >= 2 || cued {
            let mut total = secs;
            for next in words.iter().skip(i + 1) {
                if let Some((more, _)) = parse_dur_token(next) {
                    total = total.saturating_add(more);
                } else {
                    break;
                }
            }
            if total > 0 {
                return Some(total);
            }
        }
    }
    None
}

fn parse_dur_token(tok: &str) -> Option<(u64, usize)> {
    let mut num: u64 = 0;
    let mut has_digit = false;
    let mut total: u64 = 0;
    let mut parts: usize = 0;
    for ch in tok.chars() {
        if let Some(d) = ch.to_digit(10) {
            num = num.checked_mul(10)?.checked_add(u64::from(d))?;
            has_digit = true;
        } else if has_digit {
            let mult = match ch {
                'h' => 3600,
                'm' => 60,
                's' => 1,
                _ => return None,
            };
            total = total.checked_add(num.checked_mul(mult)?)?;
            num = 0;
            has_digit = false;
            parts += 1;
        } else {
            return None;
        }
    }
    (!has_digit && parts > 0).then_some((total, parts))
}

/// Who picked: `by`, or in an orchestrator's thread the owner's `line` there since the lane went rate-limited.
pub fn by<'a>(ctx: &Ctx, line: Option<&str>, by: &'a str, (fleet, n): (&str, u64)) -> Result<&'a str> {
    let Some(t) = crate::config::env("DROVER_THREAD").filter(|t| !t.is_empty()) else {
        return Ok(by);
    };
    let events = read(&ctx.state)?;
    let limited = |e: &&Event| e.is("lane-state", fleet, n) && e.str("state") == Some("rate-limited");
    let since = events.iter().rfind(limited).map_or(u64::MAX, |e| e.seq);
    let said = |m: &Event| m.kind == "thread-msg" && m.seq > since && m.str("from") == Some("owner");
    if events
        .iter()
        .any(|m| said(m) && m.str("thread") == Some(&t) && m.str("text") == line)
    {
        return Ok(crate::TYPED);
    }
    gate::refused(
        "NOT_TYPED",
        format!("no owner line in {t} like that since #{n}'s lane hit its limit"),
    )
}

/// Each [wait] picked since its lane's latest limit, its reset time come and the lane still rate-limited: `continue`, once.
pub fn due(
    ctx: &Ctx,
    r: &dyn Runner,
    out: &mut dyn Write,
    ev: &[Event],
    agents: &[Session],
    fleet: &str,
) -> Result<()> {
    let waits = ev
        .iter()
        .filter(|e| e.kind == "limit-picked" && e.fleet == fleet && e.str("pick") == Some("wait"));
    for p in waits {
        let lane = p.str("agent").unwrap_or_default();
        let mine = |k: &'static str| move |e: &&Event| e.kind == k && e.str("agent") == Some(lane);
        let hit = ev
            .iter()
            .filter(mine("lane-state"))
            .rfind(|e| e.str("state") == Some("rate-limited"));
        let sent = ev.iter().filter(mine("limit-continued")).any(|e| e.seq > p.seq);
        let limited = agents
            .iter()
            .any(|a| a.name == lane && a.status() == Some(Status::Limited));
        let at = p.data.get("at").and_then(Value::as_u64).unwrap_or(u64::MAX);
        if sent || !limited || hit.is_some_and(|h| h.seq > p.seq) || !crate::clock::reached(ctx.now, at, "limit reset")
        {
            continue;
        }
        let sent = term::prompt(r, lane, CONTINUE).is_ok();
        writeln!(out, "{fleet} {lane}: its reset time came; sent `{CONTINUE}`")?;
        let d = json!({"agent": lane, "sent": sent});
        append(
            &ctx.state,
            &Event::new(ctx.now, fleet, p.issue, "limit-continued", d).passive(),
        )?;
    }
    Ok(())
}

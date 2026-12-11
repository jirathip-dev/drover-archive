use crate::config::{Config, Fleet};
use crate::events::{append, open_asks, working, Event, Json};
use crate::gate::refused;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::{json, Value};
use std::io::Write;

const FIELDS: &str = "number,body,state,headRefName,baseRefName,isCrossRepository,author,closingIssuesReferences";
const KEYWORDS: [&str; 9] = [
    "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
];

struct Found {
    pr: u64,
    branch: String,
    how: &'static str,
    author: String,
    trusted: bool,
}

fn links(body: &str, n: u64) -> bool {
    let low = body.to_lowercase();
    let words: Vec<&str> = low
        .split(|c: char| c.is_whitespace() || c == ':')
        .filter(|w| !w.is_empty())
        .collect();
    let want = format!("#{n}");
    let names = |w: &str| w.trim_end_matches(|c: char| !c.is_ascii_digit()) == want;
    words.windows(2).any(|w| match w {
        [k, x] => KEYWORDS.contains(k) && names(x),
        _ => false,
    })
}

fn trusted(f: &Fleet, author: &Value) -> bool {
    let login = author.at("login").as_str().unwrap_or_default();
    let owner = f.repo.split('/').next().unwrap_or_default();
    author.at("is_bot") == true
        || login.ends_with("[bot]")
        || login.starts_with("app/")
        || login == "drover"
        || login.eq_ignore_ascii_case(owner)
}

fn found(f: &Fleet, pr: &Value, n: u64) -> Option<Found> {
    if pr.at("baseRefName") != f.integration.as_str() || pr.at("isCrossRepository") == true {
        return None;
    }
    let mut closing = pr.at("closingIssuesReferences").as_array().into_iter().flatten();
    let how = if closing.any(|i| i.at("number").as_u64() == Some(n)) {
        "linked PR"
    } else if links(pr.at("body").as_str().unwrap_or_default(), n) {
        "closes in body"
    } else {
        return None;
    };
    Some(Found {
        pr: pr.at("number").as_u64()?,
        branch: pr.at("headRefName").as_str()?.to_string(),
        how,
        author: pr.at("author").at("login").as_str().unwrap_or_default().to_string(),
        trusted: trusted(f, pr.at("author")),
    })
}

fn record(ctx: &Ctx, (fleet, n): (&str, u64), branch: Option<&str>, mut d: Value) -> Result<()> {
    d.put("branch", json!(branch));
    append(&ctx.state, &Event::new(ctx.now, fleet, Some(n), "pr-adopted", d))
}

/// `queue add <n> --from-pr <pr>` / `queue set <n> from-pr <pr|off>`: record (or drop) `pr`'s head branch as `fleet` #`n`'s branch.
pub fn from_pr(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, n): (&str, u64),
    pr: &str,
) -> Result<()> {
    if pr == "off" {
        record(ctx, (fleet, n), None, json!({"how": "from-pr off"}))?;
        return Ok(writeln!(out, "{fleet}#{n}: no adopted PR; its branch is issue-{n}")?);
    }
    let f = cfg.fleet(fleet)?;
    let v = f.forge(ctx, r).pr_view(pr.trim_start_matches('#'), FIELDS)?;
    let (num, branch) = (v.at("number").as_u64(), v.at("headRefName").as_str());
    let (Some(num), Some(branch)) = (num, branch.filter(|b| !b.is_empty())) else {
        return refused("BAD_VALUE", format!("no PR {pr} in {}", f.repo));
    };
    let base = v.at("baseRefName").as_str().unwrap_or_default();
    if base != f.integration {
        let why = format!(
            "PR #{num} targets `{base}`, not {fleet}'s integration branch `{}`",
            f.integration
        );
        return refused("BASE_MISMATCH", why);
    }
    if v.at("isCrossRepository") == true {
        return refused(
            "BAD_VALUE",
            format!("PR #{num} comes from a fork: drover adopts only PRs from {}", f.repo),
        );
    }
    record(ctx, (fleet, n), Some(branch), json!({"pr": num, "how": "from-pr"}))?;
    Ok(writeln!(
        out,
        "{fleet}#{n}: adopted PR #{num}; its lanes work on `{branch}`"
    )?)
}

/// `queue add <issues> --from-pr <pr>`: one issue only, its PR adopted before it is queued.
pub fn queued(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (fleet, issues): (&str, &[u64]),
    pr: Option<&str>,
) -> Result<()> {
    match (issues, pr) {
        (_, None) => Ok(()),
        ([n], Some(pr)) => from_pr(ctx, cfg, r, out, (fleet, *n), pr),
        _ => refused(
            "BAD_VALUE",
            "--from-pr hands one PR to one issue: queue one issue with it",
        ),
    }
}

/// `queue set <n> from-pr <pr|off>`.
pub fn set(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    k: (&str, u64),
    tags: &[String],
) -> Result<()> {
    match tags {
        [pr] => from_pr(ctx, cfg, r, out, k, pr),
        _ => refused("BAD_VALUE", "from-pr is one PR number, or `off`"),
    }
}

fn asked<'a>(events: &'a [Event], (fleet, n): (&str, u64)) -> Option<&'a Event> {
    let mine = |e: &&Event| e.is("needs-decision", fleet, n) && e.data.get("adopt").is_some();
    events.iter().rfind(mine)
}

/// Before `fleet` #`n`'s first impl spawn: adopt the one open PR from this repo into the integration branch that links the issue (logged `pr-adopted`); one by another author, or 2+, is one owner card, and the start is refused `ADOPT_ASKED` until it is answered.
pub fn admit(ctx: &Ctx, cfg: &Config, r: &dyn Runner, (fleet, n, role): (&str, u64, &str)) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    let events = working(&ctx.state)?;
    let begun = |e: &Event| e.fleet == fleet && e.issue == Some(n) && matches!(e.kind.as_str(), "spawn" | "pr-adopted");
    if f.family(role) != "impl" || events.iter().any(begun) {
        return Ok(());
    }
    if let Some(a) = asked(&events, (fleet, n)) {
        if !open_asks(&events).iter().any(|o| o.seq == a.seq) {
            return Ok(());
        }
        let (id, q) = (a.str("id").unwrap_or_default(), a.str("question").unwrap_or_default());
        return refused("ADOPT_ASKED", format!("{q} (owner card {id}, still open)"));
    }
    let prs = f.forge(ctx, r).pr_list("open", FIELDS).unwrap_or_default();
    let all: Vec<Found> = prs
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| found(f, p, n))
        .collect();
    match all.as_slice() {
        [] => Ok(()),
        [one] if one.trusted => {
            let d = json!({"pr": one.pr, "how": one.how, "author": one.author});
            record(ctx, (fleet, n), Some(&one.branch), d)
        }
        _ => ask(ctx, cfg, (fleet, n), &all),
    }
}

fn ask(ctx: &Ctx, cfg: &Config, (fleet, n): (&str, u64), all: &[Found]) -> Result<()> {
    let named: Vec<String> = all
        .iter()
        .map(|p| format!("#{} on `{}` by {} ({})", p.pr, p.branch, p.author, p.how))
        .collect();
    let question = match all {
        [_] => format!(
            "{fleet}#{n} is starting and PR {} links it: adopt it, or ignore it and start on issue-{n}?",
            named.join("")
        ),
        _ => format!(
            "{fleet}#{n} is starting and {} PRs link it: {}; adopt one, or ignore them and start on issue-{n}?",
            all.len(),
            named.join(", ")
        ),
    };
    let mut options: Vec<String> = match all {
        [_] => vec!["adopt".into()],
        _ => all.iter().map(|p| format!("adopt #{}", p.pr)).collect(),
    };
    options.push("ignore".into());
    let adopt: Vec<Value> = all
        .iter()
        .map(|p| json!({"pr": p.pr, "branch": p.branch, "how": p.how}))
        .collect();
    let d = json!({"question": question, "recommend": null, "options": options, "agent": null, "kind": "owner", "adopt": adopt});
    let once = format!("adopt:{fleet}:{n}");
    let filed = crate::events::ask(
        &ctx.state,
        cfg,
        vec![Event::new(ctx.now, fleet, Some(n), "needs-decision", d)],
        Some(&once),
    )?;
    let id = filed.first().and_then(|e| e.str("id")).unwrap_or_default().to_string();
    refused("ADOPT_ASKED", format!("{question} (owner card {id})"))
}

/// An adopt card's answer: `adopt` (or `adopt #P`) records that PR's branch; `ignore` starts the issue on `issue-<n>`.
pub fn answered(ctx: &Ctx, ask: &Event, choice: &str, by: &str) -> Result<()> {
    let (Some(n), Some(list)) = (ask.issue, ask.data.get("adopt").and_then(Value::as_array)) else {
        return Ok(());
    };
    let want = choice.strip_prefix("adopt").map(|p| p.trim().trim_start_matches('#'));
    let pick = want.and_then(|w| {
        list.iter()
            .find(|p| (w.is_empty() && list.len() == 1) || p.at("pr").as_u64().is_some_and(|n| n.to_string() == w))
    });
    let Some(p) = pick else { return Ok(()) };
    let d = json!({"pr": p.at("pr"), "how": p.at("how"), "by": by, "ask": ask.str("id")});
    record(ctx, (&ask.fleet, n), p.at("branch").as_str(), d)
}

/// `spawn::plan` for `role`, after `admit` (none on a dry run).
pub fn planned(ctx: &Ctx, cfg: &Config, r: &dyn Runner, k: (&str, u64, &str), dry: bool) -> Result<crate::spawn::Plan> {
    if !dry {
        admit(ctx, cfg, r, k)?;
    }
    crate::spawn::plan(ctx, cfg, k.0, k.1, k.2)
}

/// An impl lane's branch is on the forge: its worktree starts at `origin/<branch>`.
pub fn on_origin(ctx: &Ctx, f: &Fleet, r: &dyn Runner, p: &crate::spawn::Plan) -> bool {
    p.family == "impl" && f.forge(ctx, r).branch_head(&p.branch).is_ok()
}

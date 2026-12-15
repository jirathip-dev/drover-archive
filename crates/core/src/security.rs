use crate::config::{Config, Fleet, TrackerKind};
use crate::events::{append, read, Event, Json, Log};
use crate::gate::{refused, run_proof};
use crate::runner::Runner;
use crate::Ctx;
use anyhow::{Context, Result};
use serde::{Deserialize, Deserializer};
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};

const SECTION_CAP: usize = 20;

/// A fleet's security-sensitive files as repo-relative globs; empty: its rev briefs carry no security section.
#[derive(Debug, Clone, Default)]
pub struct SensitivePaths(Vec<String>);

impl<'de> Deserialize<'de> for SensitivePaths {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let list = Vec::<String>::deserialize(d)?;
        for g in &list {
            entry(g).map_err(serde::de::Error::custom)?;
        }
        Ok(Self(list))
    }
}

pub(crate) fn entry(g: &str) -> Result<(), String> {
    let bad = g.trim().is_empty()
        || g.starts_with('/')
        || g.split('/').any(|p| p == "..")
        || g.contains('\\')
        || g.chars().any(char::is_control);
    if bad {
        Err(format!("{g:?} is a repo-relative glob: no leading /, no .., no \\"))
    } else {
        Ok(())
    }
}

fn file_path(p: &str) -> Result<(), String> {
    let bad = p.is_empty()
        || p.trim() != p
        || p.contains(['\\', '*', '?', '#'])
        || p.chars().any(char::is_control)
        || p.split('/').any(|s| s.is_empty() || s == "." || s == "..");
    if bad {
        Err(format!(
            "{p:?} is a canonical repo-relative file path: no leading/trailing /, no ., .., //, \\, *, ? or #"
        ))
    } else {
        Ok(())
    }
}

impl SensitivePaths {
    /// True when the fleet lists no sensitive paths.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The fleet's validated repo-relative globs.
    pub fn globs(&self) -> &[String] {
        &self.0
    }

    /// The files of `files` a glob matches, in `files`' order (`config::glob`).
    pub fn hits<'a>(&self, files: &'a [String]) -> Vec<&'a str> {
        files
            .iter()
            .map(String::as_str)
            .filter(|f| self.0.iter().any(|g| crate::config::glob(g.as_bytes(), f.as_bytes())))
            .collect()
    }
}

/// Rev's brief section for a PR changing `files`: `roles/brief-security-rev.md` naming the matched files (the first 20, then a count); None when none matches.
pub fn section(paths: &SensitivePaths, files: &[String]) -> Option<String> {
    let hits = paths.hits(files);
    if hits.is_empty() {
        return None;
    }
    let head: Vec<String> = hits.iter().take(SECTION_CAP).map(|f| format!("`{f}`")).collect();
    let list = if hits.len() > SECTION_CAP {
        format!("{}, and {} more", head.join(", "), hits.len() - SECTION_CAP)
    } else {
        head.join(", ")
    };
    Some(format!(include_str!("../roles/brief-security-rev.md"), files = list))
}

pub(crate) fn paths_list(paths: &SensitivePaths) -> String {
    if paths.is_empty() {
        "none set".into()
    } else {
        paths
            .globs()
            .iter()
            .map(|g| format!("`{g}`"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// What kind of flaw a finding is; with its file, what makes two findings the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Class {
    Injection,
    AuthBypass,
    SecretLeak,
    PathTraversal,
    UnsafeShell,
    MissingGuard,
    Other,
}

impl Class {
    /// The hyphenated class name used in issue titles and `security-filed` events.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Injection => "injection",
            Self::AuthBypass => "auth-bypass",
            Self::SecretLeak => "secret-leak",
            Self::PathTraversal => "path-traversal",
            Self::UnsafeShell => "unsafe-shell",
            Self::MissingGuard => "missing-guard",
            Self::Other => "other",
        }
    }
}

/// A proven finding as the lane hands it in: built only by `read`, so it always has a tracked file and a run proof.
pub struct Finding {
    class: Class,
    path: String,
    text: String,
}

impl Finding {
    /// `NO_PROOF` unless `file` carries a well-formed run proof; `BAD_VALUE` when `path` is no file on the integration head.
    pub fn read(ctx: &Ctx, r: &dyn Runner, f: &Fleet, class: Class, path: &str, file: &Path) -> Result<Self> {
        if let Err(e) = file_path(path) {
            return refused("BAD_VALUE", e);
        }
        let text = std::fs::read_to_string(file).with_context(|| format!("read {}", file.display()))?;
        if let Some(why) = run_proof(&text) {
            let name = file.file_name().unwrap_or(file.as_os_str()).to_string_lossy();
            return refused("NO_PROOF", format!("{name} ({why}): prove it with a run, or drop it"));
        }
        if !f.forge(ctx, r).has_file(path, &f.integration) {
            return refused(
                "BAD_VALUE",
                format!("`{path}` is not a tracked file on `{}`", f.integration),
            );
        }
        Ok(Self {
            class,
            path: path.to_string(),
            text,
        })
    }

    /// `security: <class> in <path>`.
    pub fn title(&self) -> String {
        format!("security: {} in {}", self.class.as_str(), self.path)
    }
}

#[derive(clap::Args)]
pub(crate) struct Args {
    #[command(subcommand)]
    cmd: Verb,
}

#[derive(clap::Subcommand)]
enum Verb {
    #[command(
        about = "File one proven security finding as a queued --repro issue (skips an open one; refuses NO_PROOF or a public tracker)"
    )]
    File {
        fleet: String,
        #[arg(long, value_enum)]
        class: Class,
        #[arg(long, help = "Repo-relative path tracked on the integration head")]
        at: String,
        #[arg(long, help = "File with the write-up and its Proof: run block")]
        finding: PathBuf,
    },
}

fn open(events: &Log, fleet: &str, finding: &Finding) -> Option<u64> {
    let mine = |e: &&Event| {
        e.kind == "security-filed"
            && e.fleet == fleet
            && e.str("class") == Some(finding.class.as_str())
            && e.str("path") == Some(finding.path.as_str())
    };
    (events.iter().filter(mine).filter_map(|e| e.val("target").as_u64()))
        .rfind(|n| events.states.get(&(fleet.to_string(), *n)).is_none_or(|s| !s.done()))
}

fn finding_body(ctx: &Ctx, r: &dyn Runner, f: &Fleet, fleet: &str, scan: Option<u64>, finding: &Finding) -> String {
    let from = scan.map_or_else(|| fleet.to_string(), |s| format!("{fleet}#{s}"));
    let head = f.forge(ctx, r).branch_head(&f.integration).unwrap_or_default();
    let sha7: String = head.chars().take(7).collect();
    let at_sha = if sha7.is_empty() {
        String::new()
    } else {
        format!(" at {sha7}")
    };
    format!(
        "A `security` scan ({from}) proved this on `{}`{at_sha}.\n\n{}\n\n\
         1. Your first commit is a failing test made from the proof above.\n\
         2. Fix it at the root cause. Check the same flaw in the code beside it.\n",
        f.integration,
        finding.text.trim()
    )
}

fn scan_issue(lane: &str, fleet: &str) -> Option<u64> {
    let mut it = lane.split(':');
    (it.next() == Some(fleet))
        .then(|| it.next()?.parse::<u64>().ok())
        .flatten()
}

fn issue_number(url: &str) -> Result<u64> {
    url.trim()
        .rsplit('/')
        .next()
        .and_then(|s| s.parse().ok())
        .context("issue create: no number")
}

pub(crate) fn file(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    fleet: &str,
    finding: &Finding,
) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    if f.tracker != TrackerKind::Local && crate::hygiene::public(ctx, Some(r), cfg, fleet) {
        return refused(
            "PUBLIC_FINDING",
            format!(
                "{fleet} ({}) uses a public tracker: a filed security finding would publish a working exploit; \
                 leave the write-up in your pane and end with `drover done --no-change`",
                f.repo
            ),
        );
    }
    let events = read(&ctx.state)?;
    if let Some(n) = open(&events, fleet, finding) {
        writeln!(
            out,
            "{fleet}#{n} is open for {} in {}: nothing filed",
            finding.class.as_str(),
            finding.path
        )?;
        return Ok(());
    }
    let lane = crate::config::env("DROVER_LANE").unwrap_or_default();
    let scan = scan_issue(&lane, fleet);
    let title = finding.title();
    let body = finding_body(ctx, r, f, fleet, scan, finding);
    let n = issue_number(&crate::hygiene::file(ctx, r, cfg, fleet, (&title, &body))?)?;
    let mut op = crate::queue::op("add", &[n], true, None, None, None);
    op.put("repro", json!(true));
    crate::queue_change(ctx, cfg, fleet, op, Some("security"))?;
    let undo = f.tracker(ctx, r).command("close", n, "");
    let d = json!({"target": n, "class": finding.class.as_str(), "path": finding.path, "title": title, "lane": lane, "undo": undo});
    append(
        &ctx.state,
        &Event::new(ctx.now, fleet, scan, "security-filed", d).passive(),
    )?;
    writeln!(out, "filed {fleet}#{n}: {title} (queued on top, repro)")?;
    Ok(())
}

pub(crate) fn cli(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, a: Args) -> Result<i32> {
    let lane = crate::config::env("DROVER_LANE").unwrap_or_default();
    let role = lane.split(':').nth(2).unwrap_or_default();
    if !role.is_empty() && role != "security" && !crate::orchestrator::is_role(role) {
        return refused(
            "ORCHESTRATOR_ONLY",
            "only a security lane, an orchestrator or the owner runs `drover security` (#2164)",
        );
    }
    match a.cmd {
        Verb::File {
            fleet,
            class,
            at,
            finding,
        } => {
            let f = cfg.fleet(&fleet)?;
            let finding = Finding::read(ctx, r, f, class, &at, &finding)?;
            file(ctx, cfg, r, out, &fleet, &finding)?;
        }
    }
    Ok(0)
}

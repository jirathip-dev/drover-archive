use super::checkout::Checkout;
use crate::config::Platform;
use crate::hygiene::NAMES_ENV;
use crate::runner::{Out, Runner};
use std::path::Path;

const RUNNERS: &str = "runners";
const GK_FILES: &str = "target/gatekeeper/files";

/// What a part's command did, before its checkout is checked again.
pub enum Exit {
    Code(i32, String),
    TimedOut(String),
    Budget(String),
    NoSlot(String),
    NoStart(String),
    Unmet(String),
    Lost(String),
}

/// Where a part ran: the main host as set, a runners machine on a tag, or the main host after runners sent it back (`down`: a runners error on that tag).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Where {
    Mini,
    Away(String, Platform),
    Fallback { why: String, down: Option<Platform> },
}

impl Where {
    /// The log's line for it; None on the main host as set.
    pub fn line(&self) -> Option<String> {
        match self {
            Where::Mini => None,
            Where::Away(m, _) => Some(format!("# ran on {m}")),
            Where::Fallback { why, .. } => Some(format!("# ran on the Mini: {why}")),
        }
    }
}

/// How a part's command is wrapped: as set on the main host, through runners on a tag (waiting for a machine, or only one free now), or `runners run --local`.
pub enum Via {
    Mini,
    Away(Platform),
    Now(Platform),
    Local,
}

/// What every runners call of a part shares: the machine wait, the checkout, the kept globs and the `--status` file.
pub struct Runners<'a> {
    pub wait: u64,
    pub dir: &'a Path,
    pub keep: &'a [String],
    pub status: &'a Path,
}

impl Via {
    /// It takes a heavy slot on the main host.
    pub fn held(&self) -> bool {
        !matches!(self, Via::Away(_) | Via::Now(_))
    }

    /// `cmd` as the shell line that runs it here; the fleet's private names reach runners only by `--env`.
    pub fn line(&self, cmd: &str, c: &Runners) -> String {
        let (place, wait) = match self {
            Via::Mini => return cmd.to_string(),
            Via::Away(t) => (vec!["--tag".to_string(), t.word().into()], c.wait),
            Via::Now(t) => (vec!["--tag".to_string(), t.word().into()], 0),
            Via::Local => (vec!["--local".to_string()], c.wait),
        };
        let (dir, status) = (c.dir.to_string_lossy(), c.status.to_string_lossy());
        let mut a = vec!["run".to_string()];
        a.extend(place);
        let wait = wait.to_string();
        let flags = [
            "--shared", "--wait", &wait, "--dir", &dir, "--env", NAMES_ENV, "--status", &status,
        ];
        a.extend(flags.iter().map(ToString::to_string));
        for o in outs(c.keep) {
            a.extend(["--out".to_string(), o]);
        }
        a.extend(["--".into(), "sh".into(), "-c".into(), cmd.into()]);
        let call = crate::hosts::quote(RUNNERS, &a);
        if matches!(self, Via::Local) {
            return call;
        }
        let st = crate::hosts::quote("echo", &["outcome=missing".into()]);
        let q = crate::hosts::quote(RUNNERS, &[]);
        format!(
            "if command -v {q} >/dev/null 2>&1; then {call}; else {st} > '{}'; fi",
            status.replace('\'', "'\\''")
        )
    }
}

fn outs(keep: &[String]) -> Vec<String> {
    let mut all = vec![GK_FILES.to_string()];
    for g in keep {
        let lit: Vec<&str> = g.split('/').take_while(|p| !p.contains(['*', '?', '['])).collect();
        let lit = lit.join("/");
        if !lit.is_empty() && !all.contains(&lit) {
            all.push(lit);
        }
    }
    all
}

enum Status {
    Ran(String, i32),
    Code(i32, String),
    Missing,
}

fn read_status(p: &Path) -> Option<Status> {
    let text = std::fs::read_to_string(p).ok();
    std::fs::remove_file(p).ok();
    let text = text?;
    let line = text.lines().next()?.trim();
    let (head, why) = line.split_once(" why=").unwrap_or((line, ""));
    let kv = |k: &str| head.split_whitespace().find_map(|t| t.strip_prefix(k));
    let outcome = kv("outcome=")?;
    if outcome == "missing" {
        return Some(Status::Missing);
    }
    let code = kv("exit=")?.parse().ok()?;
    Some(if outcome == "ran" {
        Status::Ran(kv("machine=").unwrap_or("?").to_string(), code)
    } else {
        Status::Code(code, format!("runners {outcome} (exit {code}): {why}"))
    })
}

/// A part's call, placed: the main host's or runners' process result (judged as the main host's is) and where it ran, or an infrastructure error.
pub enum Placed {
    Done(anyhow::Result<Out>, Where),
    Infra(Exit),
}

fn coded(o: anyhow::Result<Out>, code: i32) -> Out {
    Out {
        code,
        ..o.unwrap_or_default()
    }
}

fn timed_out(o: &anyhow::Result<Out>) -> bool {
    o.as_ref().is_ok_and(|o| o.code == 124)
}

enum Try {
    Placed(Placed),
    Skip(Placed),
    Busy(String),
}

fn back(
    why: String,
    down: Option<Platform>,
    (mini, status): (bool, &Path),
    go: &mut dyn FnMut(&Via) -> anyhow::Result<Out>,
) -> Placed {
    if !mini {
        return Placed::Infra(Exit::Lost(format!("{why}: a shadow leg never runs on the Mini")));
    }
    let at = Where::Fallback { why, down };
    std::fs::remove_file(status).ok();
    let o = go(&Via::Local);
    match read_status(status) {
        Some(Status::Ran(_, code)) => Placed::Done(Ok(coded(o, code)), at),
        None | Some(Status::Missing) => Placed::Done(o, at),
        Some(_) if timed_out(&o) => Placed::Done(o, at),
        Some(Status::Code(65, _)) => Placed::Done(Ok(coded(o, 65)), at),
        Some(Status::Code(69, w)) => Placed::Infra(Exit::Unmet(w)),
        Some(Status::Code(_, w)) => Placed::Infra(Exit::Lost(w)),
    }
}

fn away(
    via: &Via,
    tag: Platform,
    (mini, status): (bool, &Path),
    go: &mut dyn FnMut(&Via) -> anyhow::Result<Out>,
) -> Try {
    std::fs::remove_file(status).ok();
    let o = go(via);
    let here = || Where::Away(format!("runners {}", tag.word()), tag);
    match read_status(status) {
        Some(Status::Ran(m, code)) => Try::Placed(Placed::Done(Ok(coded(o, code)), Where::Away(m, tag))),
        Some(Status::Missing) if mini => {
            let why = format!("{RUNNERS} is not on PATH");
            Try::Placed(Placed::Done(go(&Via::Mini), Where::Fallback { why, down: None }))
        }
        Some(Status::Missing) => Try::Placed(back(format!("{RUNNERS} is not on PATH"), None, (mini, status), go)),
        _ if timed_out(&o) => Try::Placed(Placed::Done(o, here())),
        Some(Status::Code(65, _)) => Try::Skip(Placed::Done(Ok(coded(o, 65)), here())),
        Some(Status::Code(69, w)) => Try::Skip(Placed::Infra(Exit::Unmet(w))),
        Some(Status::Code(75, w)) => Try::Busy(w),
        Some(Status::Code(64 | 78 | 79, w)) => Try::Placed(back(w, Some(tag), (mini, status), go)),
        Some(Status::Code(_, w)) => Try::Placed(Placed::Infra(Exit::Lost(w))),
        None => Try::Placed(Placed::Infra(Exit::Lost(match o {
            Ok(o) => format!("runners wrote no status (exit {})", o.code),
            Err(e) => format!("runners cannot start: {e:#}"),
        }))),
    }
}

/// Run a part on the first of `tags` with a free machine now (its `--status` file read, never its exit), else wait on the first busy one; a tag that cannot meet the tree's needs is skipped; on the main host when runners sends it back, unless `mini` is false (a shadow leg: the main leg ran it there). Empty: on the main host, as set.
pub fn placed(
    tags: &[Platform],
    (mini, status): (bool, &Path),
    go: &mut dyn FnMut(&Via) -> anyhow::Result<Out>,
) -> Placed {
    if tags.is_empty() {
        return Placed::Done(go(&Via::Mini), Where::Mini);
    }
    let (mut busy, mut skipped) = (None, None);
    for (i, &tag) in tags.iter().enumerate() {
        let waits = i + 1 == tags.len() && busy.is_none();
        let via = if waits { Via::Away(tag) } else { Via::Now(tag) };
        match away(&via, tag, (mini, status), go) {
            Try::Placed(p) => return p,
            Try::Skip(p) => skipped = Some(p),
            Try::Busy(w) if waits => return back(w, None, (mini, status), go),
            Try::Busy(_) => busy = busy.or(Some(tag)),
        }
    }
    match (busy, skipped) {
        (Some(tag), _) => match away(&Via::Away(tag), tag, (mini, status), go) {
            Try::Placed(p) | Try::Skip(p) => p,
            Try::Busy(w) => back(w, None, (mini, status), go),
        },
        (None, Some(p)) => p,
        (None, None) => Placed::Infra(Exit::Lost("no runners tag answered".into())),
    }
}

/// The command ran in a checkout that was the run's tree before it and after it; only `place::run` builds one.
pub struct Ran {
    code: i32,
    why: String,
    at: Where,
}

impl Ran {
    /// The command's own exit code (124: it timed out twice on this tree).
    pub fn code(&self) -> i32 {
        self.code
    }
    /// The result in words: `exit 1`, the gates that failed, `timed out twice`.
    pub fn why(&self) -> &str {
        &self.why
    }
    /// Where it ran.
    pub fn at(&self) -> &Where {
        &self.at
    }
    pub(crate) fn passed(self, why: String) -> Ran {
        Ran { code: 0, why, ..self }
    }
}

/// Why a part has no result: never red, never a row; the run is tried again.
pub enum Infra {
    Checkout(String),
    NoMachine(String),
    Timeout(String),
    Unmet(String),
    Lost(String),
    Slot(String),
}

impl Infra {
    /// The reason, as the run's line and log say it.
    pub fn why(&self) -> &str {
        match self {
            Infra::Checkout(w)
            | Infra::NoMachine(w)
            | Infra::Timeout(w)
            | Infra::Unmet(w)
            | Infra::Lost(w)
            | Infra::Slot(w) => w,
        }
    }
}

/// A part's result: green or red with the proof it ran, or an infrastructure error.
pub enum Outcome {
    Green(Ran),
    Red(Ran),
    Infra(Infra),
}

/// Run a part in `co` by `cmd`, which says where it ran: the checkout verified before and after, a first timeout on the tree or any gate budget kill an infra try (`timed_out` says it had one). Err: it cannot run as written.
pub fn run(
    r: &dyn Runner,
    co: &Checkout,
    timed_out: bool,
    cmd: impl FnOnce() -> Result<(Exit, Where), String>,
) -> Result<Outcome, String> {
    let gone = || {
        Outcome::Infra(Infra::Checkout(format!(
            "checkout {} is gone or not its tree",
            co.dir.display()
        )))
    };
    if !co.verify(r) {
        return Ok(gone());
    }
    let (exit, at) = cmd()?;
    let (code, why) = match exit {
        Exit::NoSlot(w) | Exit::NoStart(w) => return Ok(Outcome::Infra(Infra::NoMachine(w))),
        Exit::Unmet(w) => return Ok(Outcome::Infra(Infra::Unmet(w))),
        Exit::Lost(w) => return Ok(Outcome::Infra(Infra::Lost(w))),
        Exit::Budget(w) => return Ok(Outcome::Infra(Infra::Timeout(w))),
        Exit::TimedOut(w) if !timed_out => return Ok(Outcome::Infra(Infra::Timeout(w))),
        Exit::TimedOut(w) => (124, format!("{w}: timed out twice")),
        Exit::Code(c, w) => (c, w),
    };
    if !co.verify(r) {
        return Ok(gone());
    }
    let ran = Ran { code, why, at };
    Ok(if code == 0 {
        Outcome::Green(ran)
    } else {
        Outcome::Red(ran)
    })
}

use crate::config::{Config, Deny};
use crate::events::Json;
use crate::forge::words::Local;
use crate::heavy::Heavy;
use crate::providers::dialects;
use crate::runner::Runner;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub mod rules;

#[cfg(kani)]
mod laws;

pub struct Policy {
    pub branches: Vec<String>,
    /// Absolute path prefixes that agents may not modify.
    pub paths: Vec<String>,
    /// Reviewer lane: read-only (no edits but `verdict.md`, no commits, no pushes).
    pub reviewer: bool,
    /// The fleet's `deny_commands`.
    pub deny: Vec<Deny>,
    /// An orchestrator lane (`DROVER_LANE`'s role): it may spawn design lanes.
    pub orchestrator: bool,
    /// The orchestrator's thread folder, writable but for drover's `.brief.md` and `.thread.md`.
    pub own: Option<String>,
    /// The capability groups an orchestrator has on (`[orchestrator] allow`).
    pub groups: Vec<String>,
    /// The lane's `DROVER_SCRATCH_TARGET` (`<build_root>/.scratch/<agent>`): Cargo and Swift build only under its `build_root`.
    pub scratch: Option<String>,
    /// A design lane: its edits land only under its issue's design paths.
    pub design: Option<Design>,
    /// A design or architect lane: it may fast-forward the renders branch (`crate::design::BRANCH`).
    pub renders: bool,
    /// A public fleet's text check (`PUBLIC_LEAK`); none for a private repo.
    pub hygiene: Option<crate::hygiene::Check>,
    /// The outside agent holding the orchestrator's thread (`callers::asked`): no group verb, no spawn.
    pub held: Option<String>,
    /// A local forge or tracker: `gh` is refused (`LOCAL_FORGE`), the lane uses drover's verbs.
    pub local: Local,
    /// Fleets with `release_by = "orchestrator"`: an orchestrator may cut `patch`/`minor`/`resume`/`abort` on them.
    pub release_fleets: Vec<String>,
    /// The fleet's heavy kinds, used to keep heavy gatekeeper gates refused by `NO_FULL_GATE`.
    pub heavy: Option<Heavy>,
}

/// A design lane's worktree `root` and the folders under it (`crate::design::Recipe`) it may write.
pub struct Design {
    pub root: String,
    pub allow: Vec<String>,
}

/// A lane's hook rules as the main host resolves them from its fleet.toml. No notifier, token or env value.
#[derive(Debug, Default, PartialEq)]
pub struct Rules {
    /// main, master, staging and every fleet's integration branch.
    pub branches: Vec<String>,
    /// The fleet's `deny_commands` under the lane host's rules, plus the broad-kill ban.
    pub deny: Vec<Deny>,
    pub groups: Vec<String>,
    pub reviewer: bool,
    /// An impl-family lane (not lesson or triage): its unreported turn end goes on once.
    pub builds: bool,
    /// Its fleet's heavy kinds under its host's slot limits (none: no heavy patterns).
    pub heavy: Option<crate::heavy::Heavy>,
    /// A public fleet's text check, resolved where a runner can read the repo's visibility.
    pub hygiene: Option<crate::hygiene::Check>,
    /// `forge = "local"`: no `gh pr|api|run|…` (`LOCAL_FORGE`).
    pub local_forge: bool,
    /// `tracker = "local"`: no `gh issue|label` (`LOCAL_FORGE`).
    pub local_tracker: bool,
    /// Fleets where `release_by = "orchestrator"`.
    pub release_fleets: Vec<String>,
}

impl Rules {
    pub fn resolve(cfg: &Config, fleet: &str, role: &str, host: &str) -> Rules {
        let f = cfg.fleet.get(fleet);
        let d = f.map_or_else(|| cfg.limits.deny_commands.clone(), |f| f.deny(&cfg.limits));
        let mut deny = match cfg.hosts.get(host) {
            Some(h) => h.deny(d),
            None => d,
        };
        deny.extend(broad_kill());
        let mut branches: Vec<String> = ["main", "master", "staging"].map(String::from).to_vec();
        branches.extend(cfg.fleet.values().map(|f| f.integration.clone()));
        let family = f.map(|f| f.family(role));
        let local = f.map(Local::of).unwrap_or_default();
        let heavy = f
            .map(|f| Heavy::of(f, cfg.hosts.get(host)))
            .filter(|h| !h.kinds.is_empty());
        let release_fleets = cfg
            .fleet
            .iter()
            .filter(|(_, fl)| fl.release_by == crate::config::ReleaseBy::Orchestrator)
            .map(|(k, _)| k.clone())
            .collect();
        Rules {
            heavy,
            branches,
            deny,
            groups: cfg.orchestrator.groups().into_iter().map(String::from).collect(),
            reviewer: family == Some("rev") || matches!(role, "triage" | "security"),
            builds: !matches!(role, "lesson" | "triage" | "security" | "skills") && family == Some("impl"),
            hygiene: None,
            local_forge: local.forge,
            local_tracker: local.tracker,
            release_fleets,
        }
    }
}

/// Lane `fleet:issue:role`'s rules: fleet.toml's with the fleet's text check.
pub fn lane_rules(ctx: &crate::Ctx, lane: &str) -> Result<Rules, String> {
    let cfg = Config::load(&ctx.config).map_err(|e| {
        crate::stderr!("drover hook: {e:#}");
        "fleet.toml failed to load".to_string()
    })?;
    let mut it = lane.split(':');
    let (fleet, role) = (it.next().unwrap_or_default(), it.nth(1).unwrap_or_default());
    if !cfg.fleet.contains_key(fleet) {
        return Err(format!("fleet `{fleet}` is not in fleet.toml"));
    }
    let host = crate::config::env("DROVER_HOST").unwrap_or_default();
    Ok(Rules {
        hygiene: crate::hygiene::of(ctx, None, &cfg, fleet),
        ..Rules::resolve(&cfg, fleet, role, &host)
    })
}

/// Lane `fleet:issue:role`'s policy and heavy kinds, as both hook entries judge a call in `cwd` (`reviewer`: `--role rev`).
pub fn policy(
    ctx: &crate::Ctx,
    r: &dyn crate::runner::Runner,
    lane: &str,
    reviewer: bool,
    cwd: Option<&str>,
) -> Result<(Policy, Option<Heavy>), String> {
    let rules = lane_rules(ctx, lane)?;
    let mut it = lane.split(':');
    let (fleet, n) = (it.next().unwrap_or_default(), it.next().and_then(|n| n.parse().ok()));
    let dir = |p: &PathBuf| p.parent().unwrap_or(p).to_string_lossy().into_owned();
    let paths = vec![
        dir(&ctx.config),
        dir(&ctx.state),
        crate::config::home()
            .join(".config/fleet-operations")
            .to_string_lossy()
            .into(),
    ];
    let orchestrator = lane.split(':').nth(2).is_some_and(crate::orchestrator::is_role);
    let thread = crate::config::env("DROVER_THREAD").unwrap_or_default();
    let cfg = Config::load(&ctx.config)
        .ok()
        .filter(|_| orchestrator && !thread.is_empty() && !thread.contains(['/', '.']));
    let own = cfg.map(|cfg| {
        crate::orchestrator::dir(ctx, &cfg, &thread)
            .to_string_lossy()
            .into_owned()
    });
    let policy = Policy {
        branches: rules.branches,
        paths,
        reviewer: reviewer || rules.reviewer,
        deny: rules.deny,
        orchestrator,
        own,
        groups: rules.groups,
        scratch: crate::config::env("DROVER_SCRATCH_TARGET").filter(|s| !s.is_empty()),
        design: (lane.split(':').nth(2) == Some("design")).then(|| crate::design::scope(ctx, r, cwd, fleet, n)),
        renders: matches!(lane.split(':').nth(2), Some("design" | "architect")),
        hygiene: rules.hygiene,
        held: None,
        local: Local {
            forge: rules.local_forge,
            tracker: rules.local_tracker,
        },
        release_fleets: rules.release_fleets,
        heavy: rules.heavy.clone(),
    };
    Ok((policy, rules.heavy))
}

const GIT_WRITES: &[&str] = &[
    "commit",
    "push",
    "merge",
    "rebase",
    "cherry-pick",
    "revert",
    "am",
    "reset",
];
const READERS: &[&str] = &["cat", "grep", "head", "tail", "jq", "wc", "echo", "printf"];
const LOOKERS: &[&str] = &["cd", "pushd", "ls", "rg", "diff", "stat", "less", "shasum", "sha256sum"];
const WRITERS: &[&str] = &[
    "rm", "mv", "cp", "tee", "truncate", "chmod", "ln", "install", "dd", "sips",
];

/// Lanes share one user, so a pattern kill reaches every lane (BSD `pkill x -n` matched them all).
pub const NO_BROAD_KILL: &str = "REFUSED NO_BROAD_KILL: lanes stop only their own processes: start with \
                                 '& echo $! > f', stop with kill \"$(cat f)\"";

/// `pkill` and `killall`, denied to every lane on top of its fleet's and host's `deny_commands`.
pub fn broad_kill() -> Vec<Deny> {
    ["pkill", "killall"]
        .map(|c| Deny::Why {
            cmd: c.into(),
            why: NO_BROAD_KILL.into(),
        })
        .into()
}

/// Lanes share the host's CPU: one lane's burn holds every lane's spawn `HOST_BUSY`.
pub const HOST_STRESS: &str = "REFUSED HOST_STRESS: lanes share this host's CPU, so never stress it from a lane: \
                               cap the run (cpulimit, or nice -n 20 under a timeout) or reproduce under load in CI";

fn stress(cmd: &str) -> bool {
    let runs = |s: &str, c: &str| denied(s, &[Deny::Cmd(c.into())]).is_some();
    let words: Vec<&str> = cmd.split(|c: char| c.is_whitespace() || ";|&()`".contains(c)).collect();
    let has = |w: &str| words.contains(&w);
    let looped = has("do") && has("done");
    let alone = |(i, c): (usize, char)| c == '&' && !cmd[..i].ends_with('&') && !cmd[i + 1..].starts_with('&');
    let capped = has("cpulimit") || has("nice") && (has("timeout") || has("gtimeout"));
    let yes = cmd
        .split(['|', ';', '&', '\n'])
        .any(|s| runs(s, "yes") && (s.contains('>') || looped));
    looped && cmd.char_indices().any(alone) || !capped && (yes || runs(cmd, "stress") || runs(cmd, "stress-ng"))
}

const FULL_GATE: &str = "REFUSED NO_FULL_GATE";

fn full_gate(cmd: &str, cwd: &str, gates: &[Deny], heavy: Option<&Heavy>, r: &dyn Runner) -> Option<String> {
    let mut cwd = cwd.to_string();
    for seg in cmd.split([';', '|', '&', '\n', '(', ')', '`']) {
        let toks: Vec<String> = seg.split_whitespace().map(|w| w.replace(['"', '\''], "")).collect();
        let t: Vec<&str> = toks.iter().map(String::as_str).collect();
        if let ["cd" | "pushd", ref args @ ..] = t[..] {
            if let Some(dir) = args.iter().find(|a| !a.starts_with('-')) {
                cwd = resolve(dir, &cwd);
            }
        }
        let Some(d) = denied(seg, gates) else { continue };
        let at = |f: &str| Path::new(&cwd).join(f);
        let flags: Vec<&str> = t.iter().copied().take_while(|w| *w != "--").collect();
        let scoped = flags.iter().any(|w| {
            ["-p", "--package", "--test", "--lib", "--bin"]
                .iter()
                .any(|s| w == s || w.starts_with(&format!("{s}=")))
                || w.starts_with("-p") && !w.starts_with("--")
        });
        let whole = match d.cmd() {
            "npm test" => at("pnpm-workspace.yaml").exists(),
            c if c.starts_with("cargo ") => {
                flags.iter().any(|w| matches!(*w, "--workspace" | "--all"))
                    || !scoped
                        && std::fs::read_to_string(at("Cargo.toml"))
                            .is_ok_and(|s| s.lines().any(|l| l.trim() == "[workspace]"))
            }
            c => {
                let single = crate::gatekeeper::single_check_gate(c, &t).is_some_and(|(wrapper, id)| {
                    let dir =
                        crate::gatekeeper::wrapper_repo(wrapper).map_or_else(|| cwd.clone(), |p| resolve(p, &cwd));
                    crate::gatekeeper::allows_single_gate(r, Path::new(&dir), id, heavy)
                });
                !crate::gatekeeper::runs_no_gate(c, &t) && !single
            }
        };
        if whole {
            return Some(d.reason());
        }
    }
    None
}

fn tool_input(input: &Value) -> &Value {
    let mut keys = dialects().flat_map(|d| d.input.iter());
    keys.find_map(|k| input.get(k).filter(|v| v.is_object()))
        .unwrap_or(&Value::Null)
}

/// After the fact (a post-tool or turn-end call): nothing left to guard.
pub fn after(input: &Value) -> bool {
    let ev = input["hook_event_name"].as_str().unwrap_or_default();
    dialects().any(|d| d.post == ev || d.stop == ev)
}

/// A call before a tool runs (a pre-tool event, or a bare `args` call without one), not a prompt or notification.
pub fn pre_call(input: &Value) -> bool {
    let ev = input["hook_event_name"].as_str().unwrap_or_default();
    ev.is_empty() || dialects().any(|d| d.pre == ev)
}

/// One tool call as the rules see it, whoever sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    Shell { cmd: String, cwd: String },
    Write { files: Vec<String> },
    Mode,
    Free,
}

/// A lane keeps the permission mode it started in.
pub const MODE_SWITCH: &str = "REFUSED MODE_SWITCH: a lane keeps the permission mode it started in";

/// The files a write names: a patch text's own file lines, else the one path.
pub fn patched(file: &str) -> Vec<String> {
    let names: Vec<String> = (file.lines())
        .filter_map(|l| l.strip_prefix("*** "))
        .filter_map(|l| l.split_once(" File: ").map(|(_, f)| f).or(l.strip_prefix("Move to: ")))
        .map(|f| f.trim().to_string())
        .collect();
    if file.starts_with("*** ") && !names.is_empty() {
        names
    } else {
        vec![file.to_string()]
    }
}

/// The call a hook-format `input` makes, from its `tool_name` and tool input.
pub fn call(input: &Value) -> Call {
    let tool = input["tool_name"].as_str().unwrap_or_default();
    let ti = tool_input(input);
    if dialects().any(|d| d.shell == tool) {
        let cmd = ti["command"].as_str().unwrap_or_default().into();
        return Call::Shell {
            cmd,
            cwd: input["cwd"].as_str().unwrap_or(".").into(),
        };
    }
    if !dialects().any(|d| d.edits.contains(&tool)) {
        return Call::Free;
    }
    let file = ["file_path", "notebook_path", "path", "patch", "command"]
        .iter()
        .find_map(|k| ti[k].as_str())
        .unwrap_or_default();
    Call::Write { files: patched(file) }
}

fn git_out(r: &dyn Runner, d: &str, a: &[&str]) -> Option<String> {
    crate::runner::ok(r, "git", &[&["-C", d][..], a].concat())
        .ok()
        .map(|s| s.trim().to_string())
}

/// Some(reason) denies a call; `r` runs git (HEAD, remote) and gatekeeper (`list --json`) when a call needs them.
pub fn decide(call: &Call, p: &Policy, r: &dyn Runner) -> Option<String> {
    let origin = |d: &str| git_out(r, d, &["remote", "get-url", "origin"]);
    match call {
        Call::Shell { cmd, cwd } => {
            let leak = p
                .hygiene
                .as_ref()
                .and_then(|c| crate::hygiene::gh_text(c, cmd, cwd, &origin));
            leak.or_else(|| bash(cmd, cwd, p, r))
        }
        Call::Write { files } => files.iter().find_map(|f| write(f, p)),
        Call::Mode => Some(MODE_SWITCH.into()),
        Call::Free => None,
    }
}

fn write(file: &str, p: &Policy) -> Option<String> {
    if let Some(pp) = protected_path(file, p).filter(|_| !own_file(file, p)) {
        return Some(format!(
            "REFUSED PROTECTED_PATH: {file} is protected ({pp}); change it only through `drover` (e.g. `drover set`)"
        ));
    }
    if let Some(r) = design_write(file, p) {
        return Some(r);
    }
    (p.reviewer && !file.ends_with("/verdict.md") && file != "verdict.md")
        .then(|| format!("REFUSED READ_ONLY: reviewers are read-only: only verdict.md may be written, not {file}"))
}

fn design_write(file: &str, p: &Policy) -> Option<String> {
    let d = p.design.as_ref()?;
    let f = resolve(file, &d.root);
    let rel = Path::new(&f).strip_prefix(&d.root);
    if rel.is_ok_and(|rel| d.allow.iter().any(|a| rel.starts_with(a))) {
        return None;
    }
    let allow = d.allow.iter().map(|a| format!("{a}/")).collect::<Vec<_>>().join(", ");
    Some(format!(
        "REFUSED DESIGN_PATH: a design lane writes only under {allow}, not {file} (#868)"
    ))
}

fn expand_home(s: &str) -> String {
    let home = crate::config::home().to_string_lossy().into_owned();
    s.replace("$HOME", &home).replace('~', &home)
}

fn protected_path<'a>(s: &str, p: &'a Policy) -> Option<&'a str> {
    let s = expand_home(s);
    p.paths.iter().map(String::as_str).find(|pp| s.contains(pp))
}

fn own_file(file: &str, p: &Policy) -> bool {
    use std::path::{Component, Path};
    let Some(own) = &p.own else { return false };
    let file = expand_home(file);
    let Ok(rel) = Path::new(&file).strip_prefix(own) else {
        return false;
    };
    let normal = rel.components().all(|c| matches!(c, Component::Normal(_)));
    let linked = Path::new(&file)
        .ancestors()
        .take_while(|a| *a != Path::new(own))
        .any(|a| a.symlink_metadata().is_ok_and(|m| m.is_symlink()));
    normal && !linked && rel.as_os_str() != "" && ![".brief.md", ".thread.md"].iter().any(|f| rel == Path::new(f))
}

pub(crate) fn resolve(w: &str, cwd: &str) -> String {
    use std::path::{Component, PathBuf};
    let w = expand_home(w.trim_start_matches(|c: char| c.is_ascii_digit() || c == '>'));
    let mut out = PathBuf::new();
    for c in std::path::Path::new(cwd).join(w).components() {
        match c {
            Component::ParentDir => drop(out.pop()),
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    out.to_string_lossy().into_owned()
}

fn notes(t: &[&str]) -> Option<String> {
    let rest = t.get(t.iter().position(|w| *w == "git")? + 1..)?;
    let writes = ["add", "append", "edit", "copy", "merge", "remove", "prune"];
    let write =
        (rest.iter().position(|w| *w == "notes")).is_some_and(|i| rest.iter().skip(i).any(|w| writes.contains(w)));
    let push = rest.contains(&"push") && rest.iter().any(|w| w.contains("refs/notes"));
    (write || push).then(|| {
        "REFUSED NOTES_DROVER_ONLY: lanes write and push no git notes; a non-obvious reason goes in the \
        PR body (#1362)"
            .into()
    })
}

fn shallow_fetch(t: &[&str]) -> Option<String> {
    let (i, _) = git_sub(t, ".")?;
    let cut = ["--depth", "--shallow-since", "--shallow-exclude", "--deepen"];
    let shallow = |w: &&str| cut.iter().any(|c| w.split('=').next() == Some(*c));
    (matches!(t.get(i), Some(&("fetch" | "pull" | "clone"))) && t.iter().skip(i).any(shallow)).then(|| {
        "REFUSED SHALLOW_FETCH: a lane's worktree shares its fleet clone's .git, so a shallow fetch cuts its \
         history for every lane; fetch or clone without --depth, --shallow-since, --shallow-exclude or --deepen"
            .into()
    })
}

fn bash(cmd: &str, cwd: &str, p: &Policy, r: &dyn Runner) -> Option<String> {
    let bare = dups(&unquote(cmd, true));
    let (gates, plain): (Vec<Deny>, Vec<Deny>) =
        p.deny.iter().cloned().partition(|d| d.reason().starts_with(FULL_GATE));
    if let Some(d) = denied(&bare, &plain) {
        return Some(d.reason());
    }
    if stress(&bare) {
        return Some(HOST_STRESS.into());
    }
    if let Some(d) = full_gate(&bare, cwd, &gates, p.heavy.as_ref(), r).or_else(|| slotted_refusal(cmd, cwd, p, r)) {
        return Some(d);
    }
    let cmd = &dups(&unquote(cmd, false));
    let (start, mut cwd) = (cwd, cwd.to_string());
    if let Some(w) = crate::card::forbidden(cmd).filter(|_| p.orchestrator) {
        return Some(format!(
            "REFUSED CARD_FORBIDDEN: this command {w}; an orchestrator never runs it (#538)"
        ));
    }
    let Some(inner) = wrapped(cmd) else {
        return Some(OPAQUE_SHELL.into());
    };
    if let Some(d) = inner.iter().find_map(|i| bash(i, &cwd, p, r)) {
        return Some(d);
    }
    let runs = |c: &str| denied(cmd, &[Deny::Cmd(c.into())]).is_some();
    if runs("pgrep") && runs("kill") {
        return Some(NO_BROAD_KILL.into());
    }
    let seg_breaks: &[char] = &[';', '|', '&', '\n', '(', ')', '`'];
    for seg in cmd.split(seg_breaks) {
        let toks: Vec<String> = seg
            .split_whitespace()
            .map(|t| t.replace(['"', '\''], ""))
            .filter(|t| !t.is_empty())
            .collect();
        let t: Vec<&str> = toks.iter().map(String::as_str).collect();
        if let ["cd" | "pushd", ref args @ ..] = t[..] {
            if let Some(dir) = args.iter().find(|a| !a.starts_with('-')) {
                cwd = resolve(dir, &cwd);
            }
        }
        let found = local_gh(seg, &t, p.local)
            .or_else(|| gh(&t))
            .or_else(|| git_push(&t, &cwd, p, r))
            .or_else(|| reviewer_git(&t, p))
            .or_else(|| notes(&t).or_else(|| shallow_fetch(&t)))
            .or_else(|| target_dir(&t, p));
        if let Some(r) = found.or_else(|| design_spawn(&t, p)) {
            return Some(r);
        }
        let targets: Vec<String> = redirects(seg)
            .into_iter()
            .filter(|w| !["/dev/null", "/dev/stdout", "/dev/stderr"].contains(&w.as_str()))
            .collect();
        let bare = unquote(seg, true).replace(['"', '\''], " ");
        let w: Vec<&str> = bare.split_whitespace().collect();
        let drover = (w
            .iter()
            .find(|w| !w.contains('=') && !matches!(word(w), "command" | "time")))
        .is_some_and(|w| CLIS.contains(&word(w)));
        let writer = !drover
            && (w.iter().any(|w| WRITERS.contains(w))
                || (w.iter().any(|w| *w == "sed" || *w == "perl") && w.iter().any(|w| w.starts_with("-i"))));
        let reader = t.first().is_some_and(|c| READERS.contains(c));
        let reads = drover || reader || t.first().is_some_and(|c| LOOKERS.contains(c));
        let script = edit_scripts(seg, &t);
        let paths = |w: &str, script: bool| -> Vec<String> {
            (w.split(['=', '>']))
                .flat_map(|w| match w.strip_prefix('-') {
                    Some(o) => o.char_indices().map(|(i, _)| &o[i..]).collect(),
                    None => vec![w],
                })
                .filter(|w| !w.is_empty() && !w.starts_with('-'))
                .filter(|w| {
                    ((writer || (!reads && cwd != start)) && !script)
                        || w.starts_with(['/', '~'])
                        || w.starts_with("$HOME")
                        || targets.iter().any(|t| t == w)
                })
                .map(|w| resolve(w, &cwd))
                .collect()
        };
        let copy = matches!(t.first(), Some(&("cp" | "mv" | "install" | "rsync" | "ditto")));
        let into = t.last().filter(|_| copy).map(|w| resolve(w, &cwd));
        let folder =
            |f: &str| into.as_deref() == Some(f) && p.own.as_deref().is_some_and(|o| Path::new(o) == Path::new(f));
        let own = |f: &str| {
            !t.contains(&"ln")
                && !f.contains(['{', '}', '*', '?', '[', ']', '$', '~', '\\'])
                && (own_file(f, p) || folder(f))
        };
        let plain_cp = t.first() == Some(&"cp")
            && (t.iter().filter_map(|w| w.strip_prefix('-')))
                .all(|o| !o.is_empty() && o.chars().all(|c| "rRpvfn".contains(c)));
        let into_own = |w: &str| own(&resolve(w, &cwd));
        let reads_only = if targets.is_empty() {
            plain_cp
                && t.len() > 2
                && t.last().is_some_and(|w| into_own(w))
                && (t.iter().skip(1).take(t.len() - 2).filter(|w| !w.starts_with('-'))).all(|w| {
                    w.rsplit('/')
                        .next()
                        .is_some_and(|n| !["", ".", "..", ".brief.md", ".thread.md"].contains(&n))
                })
        } else {
            reader && !writer && targets.iter().all(|w| into_own(w))
        };
        let written = |w: &(usize, &&str)| !reads_only || w.1.starts_with('-');
        let words = || {
            t.iter()
                .enumerate()
                .filter(written)
                .map(|(i, w)| (*w, script.contains(&i)))
        };
        let guarded = |f: &String| {
            p.paths
                .iter()
                .map(String::as_str)
                .find(|pp| f.starts_with(pp) && !own(f))
        };
        let hit = words().flat_map(|(w, s)| paths(w, s)).find_map(|f| guarded(&f));
        let rest: Vec<&str> = words()
            .filter(|(w, s)| !paths(w, *s).iter().any(|f| own(f)))
            .map(|(w, _)| w)
            .collect();
        let seg_hit = protected_path(&rest.join(" "), p);
        if let Some(pp) = hit.or(seg_hit) {
            let dests = copy_dests(seg, &t, &targets, reader && !writer);
            let fs: Vec<String> = dests.iter().flat_map(|w| paths(w, false)).collect();
            let out =
                |o: &&str| !fs.is_empty() && fs.iter().all(|f| guarded(f).is_none() && !Path::new(f).starts_with(o));
            if let Some(o) = p.own.as_deref().filter(out) {
                return Some(format!(
                    "REFUSED PROTECTED_PATH: copies of protected files ({pp}) go only into your own folder {o}; \
                     copy there, edit the copy, then `drover config propose`"
                ));
            }
            if writer || !reads || !targets.is_empty() {
                return Some(format!(
                    "REFUSED PROTECTED_PATH: writing under {pp} is blocked; use `drover set` / `drover profiles sync`"
                ));
            }
        }
    }
    None
}

fn copy_dests(seg: &str, t: &[&str], targets: &[String], reader: bool) -> Vec<String> {
    let cp = t.first() == Some(&"cp") && !t.iter().any(|w| w.starts_with("-t") || w.starts_with("--t"));
    if !targets.is_empty() || !cp {
        return if reader { targets.to_vec() } else { vec![] };
    }
    let last = commands(seg).into_iter().next().and_then(|c| c.1.into_iter().last());
    last.map(|w| vec![w.text]).unwrap_or_default()
}

fn edit_scripts(seg: &str, t: &[&str]) -> Vec<usize> {
    let ws = commands(seg).into_iter().next().map(|c| c.1).unwrap_or_default();
    let Some((cmd, args)) = head(&ws) else { return vec![] };
    let (sed, carriers, stops, long) = match word(&cmd.text) {
        "sed" => (true, "ef", "il", ["--expression", "--file"]),
        "perl" => (false, "eE", "iIMmxdDC", ["", ""]),
        _ => return vec![],
    };
    let (mut words, mut positional, mut next) = (vec![], None, false);
    for a in args.iter().map(|a| a.text.as_str()) {
        if std::mem::take(&mut next) {
            words.push(a);
        } else if long.iter().any(|l| !l.is_empty() && a.starts_with(l)) {
            next = !a.contains('=');
            words.extend(Some(a).filter(|a| a.contains('=')));
        } else if let Some(o) = a.strip_prefix('-').filter(|o| !o.is_empty() && !o.starts_with('-')) {
            let mut cs = o.chars().skip_while(|c| !carriers.contains(*c) && !stops.contains(*c));
            if cs.next().is_some_and(|c| carriers.contains(c)) {
                next = cs.next().is_none();
                words.extend((!next).then_some(a));
            }
        } else if !sed {
            break;
        } else if positional.is_none() {
            positional = Some(a);
        }
    }
    if words.is_empty() {
        words.extend(positional);
    }
    let toks = words
        .iter()
        .flat_map(|w| w.split_whitespace())
        .map(|w| w.replace(['"', '\''], ""));
    let mut out = vec![];
    for tok in toks.filter(|w| !w.is_empty()) {
        let from = out.last().map_or(0, |i| i + 1);
        if let Some(i) = t.iter().skip(from).position(|w| w.replace('\\', "") == tok) {
            out.push(from + i);
        }
    }
    out
}

/// A shell or `eval` whose inner text the guard cannot read: it never runs (#1481).
pub const OPAQUE_SHELL: &str =
    "REFUSED OPAQUE_SHELL: the guard cannot read what this shell or eval runs (a variable, a \
                                decoded or downloaded script); run the command as plain text (#1481)";

struct Word {
    text: String,
    live: bool,
}

fn commands(cmd: &str) -> Vec<(bool, Vec<Word>)> {
    let mut out = vec![(false, Vec::<Word>::new())];
    let (mut cur, mut live, mut quote) = (String::new(), false, None::<char>);
    let mut cs = cmd.chars().peekable();
    while let Some(c) = cs.next() {
        let sep = quote.is_none() && (c.is_whitespace() || ";|&()`".contains(c));
        if sep && !cur.is_empty() {
            if let Some((_, ws)) = out.last_mut() {
                ws.push(Word {
                    text: std::mem::take(&mut cur),
                    live: std::mem::take(&mut live),
                });
            }
        }
        match (quote, c) {
            (_, c) if sep => {
                if !c.is_whitespace() {
                    let piped = c == '|' && cs.next_if_eq(&'|').is_none();
                    out.push((piped, vec![]));
                }
            }
            (Some(q), c) if c == q => quote = None,
            (Some('\''), c) => cur.push(c),
            (_, '\\') => cur.extend(cs.next()),
            (None, '\'' | '"') => quote = Some(c),
            (_, c) => {
                live |= matches!(c, '$' | '`');
                cur.push(c);
            }
        }
    }
    if let Some((_, ws)) = out.last_mut().filter(|_| !cur.is_empty()) {
        ws.push(Word { text: cur, live });
    }
    out
}

fn head(ws: &[Word]) -> Option<(&Word, &[Word])> {
    let prefix = |w: &Word| {
        w.text.contains('=')
            || w.text
                .starts_with(['-', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9'])
            || [
                "env", "sudo", "exec", "command", "nohup", "time", "xargs", "nice", "timeout",
            ]
            .contains(&word(&w.text))
    };
    let i = ws.iter().position(|w| !prefix(w))?;
    ws.get(i..)?.split_first()
}

fn slotted_refusal(cmd: &str, cwd: &str, p: &Policy, r: &dyn Runner) -> Option<String> {
    slotted(cmd).into_iter().find_map(|(kind, inner)| {
        let words: Vec<&str> = inner.split_whitespace().collect();
        let gate = crate::gatekeeper::slotted_check(&words).filter(|_| kind == "cargo");
        let ok = gate.is_some_and(|(wrapper, _)| {
            let dir = crate::gatekeeper::wrapper_repo(wrapper).map_or_else(|| cwd.to_string(), |d| resolve(d, cwd));
            crate::gatekeeper::wrapped(Path::new(&dir))
        });
        bash(&inner, cwd, p, r).filter(|_| !ok)
    })
}

fn slotted(cmd: &str) -> Vec<(String, String)> {
    let heavy = |(_, ws): (bool, Vec<Word>)| {
        let (h, rest) = head(&ws)?;
        let rest: Vec<&str> = rest.iter().map(|w| w.text.as_str()).collect();
        let [sub, kind, ..] = rest[..] else { return None };
        if word(&h.text) != "drover" || sub != "heavy" {
            return None;
        }
        let at = rest.iter().position(|w| *w == "--")?;
        Some((kind.to_string(), rest.get(at + 1..)?.join(" ")))
    };
    commands(cmd).into_iter().filter_map(heavy).collect()
}

fn wrapped(cmd: &str) -> Option<Vec<String>> {
    let (mut inner, mut doc) = (vec![], false);
    for (piped, ws) in commands(cmd) {
        let fed = piped && !doc;
        doc = ws.iter().any(|w| w.text.starts_with("<<"));
        let Some((h, rest)) = head(&ws) else { continue };
        match word(&h.text) {
            "sh" | "bash" | "zsh" => {
                let flags = rest.iter().take_while(|w| w.text.starts_with('-'));
                let c = flags.clone().any(|w| !w.text.starts_with("--") && w.text.contains('c'));
                match rest.iter().find(|w| !w.text.starts_with('-')) {
                    Some(s) if c => inner.push(s.text.clone()),
                    None if fed && !doc => return None,
                    _ => {}
                }
            }
            "eval" => inner.push(rest.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")),
            _ => {}
        }
    }
    let opaque = |i: &String| {
        commands(i)
            .iter()
            .any(|(_, ws)| head(ws).is_some_and(|(h, _)| h.live && h.text.starts_with(['$', '`'])))
    };
    (!inner.iter().any(opaque)).then_some(inner)
}

fn redirects(seg: &str) -> Vec<String> {
    let mut quote = None;
    let at = seg.char_indices().filter(|&(_, c)| {
        match (quote, c) {
            (None, '\'' | '"') => quote = Some(c),
            (Some(q), c) if q == c => quote = None,
            _ => {}
        }
        quote.is_none() && c == '>'
    });
    (at.filter_map(|(i, _)| seg[i + 1..].trim_start_matches('>').split_whitespace().next()))
        .map(|w| w.replace(['"', '\''], ""))
        .collect()
}

fn dups(cmd: &str) -> String {
    let fd = |d: &char| d.is_ascii_digit() || *d == '-';
    let (mut out, mut it) = (String::new(), cmd.chars().peekable());
    while let Some(c) = it.next() {
        match (c, it.peek()) {
            ('>' | '<', Some('&')) => {
                it.next();
                if it.peek().is_some_and(fd) {
                    while it.next_if(fd).is_some() {}
                    let n = out.trim_end_matches(|d: char| d.is_ascii_digit());
                    if n.is_empty() || n.ends_with(char::is_whitespace) {
                        out.truncate(n.len());
                    }
                } else {
                    out.push(c);
                }
            }
            ('&', Some('>')) => {}
            _ => out.push(c),
        }
    }
    out
}

fn target_dir(t: &[&str], p: &Policy) -> Option<String> {
    let s = p.scratch.as_deref()?;
    let root = std::path::Path::new(s).ancestors().nth(2)?.to_string_lossy();
    let flags = ["--target-dir", "-derivedDataPath", "--scratch-path"];
    let dirs = t.iter().enumerate().filter_map(|(i, w)| {
        let v = w.strip_prefix("CARGO_TARGET_DIR=");
        let v = v.or_else(|| flags.iter().find_map(|f| w.strip_prefix(f)?.strip_prefix('=')));
        v.or_else(|| flags.contains(w).then(|| t.get(i + 1).copied()).flatten())
    });
    let mut vars: Vec<String> = ["DROVER_SCRATCH_TARGET", "CARGO_TARGET_DIR"].map(String::from).into();
    vars.extend(crate::spawn::SWIFT.map(|v| v.0.to_string()));
    let vars: Vec<String> = vars
        .iter()
        .flat_map(|v| [format!("${{{v}}}"), format!("${v}")])
        .collect();
    let ok = |d: &str| {
        let d = vars.iter().fold(expand_home(d), |d, v| d.replace(v.as_str(), &root));
        !d.contains("..") && (d == root || d.starts_with(&format!("{root}/")))
    };
    let bad = dirs.filter(|d| !d.is_empty()).find(|d| !ok(d))?;
    Some(format!(
        "REFUSED SCRATCH_TARGET: {bad} is outside {root}; build in your scratch dir: \
         CARGO_TARGET_DIR=$DROVER_SCRATCH_TARGET/target ({s}/target), never /tmp or $TMPDIR; \
         Swift: -derivedDataPath \"$DROVER_DERIVED_DATA\", --scratch-path \"$DROVER_SWIFT_SCRATCH\""
    ))
}

fn unquote(cmd: &str, args: bool) -> String {
    let (mut out, mut cur) = (String::new(), String::new());
    let mut docs = Vec::<(String, bool, bool)>::new();
    let mut words: Vec<String> = vec![];
    let mut cs = cmd.chars().peekable();
    while let Some(c) = cs.next() {
        if (c.is_whitespace() || "<;|&()`".contains(c)) && !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
        match c {
            '\'' | '"' => {
                let i = words
                    .iter()
                    .position(|w| CLIS.contains(&word(w)) || word(w) == crate::forge::gh::CLI);
                let i = i.filter(|&i| {
                    words
                        .iter()
                        .take(i)
                        .all(|w| w.contains('=') || matches!(word(w), "command" | "time"))
                });
                let rest: Vec<&str> = i.map_or(vec![], |i| words.iter().skip(i + 1).map(String::as_str).collect());
                let text = matches!(rest[..], ["thread", "reply" | "say", ..] | ["ask", ..]);
                let keyword =
                    |w: &String| matches!(word(w), "if" | "then" | "else" | "do" | "while" | "until" | "{" | "!");
                let runs = |w: &String| {
                    !keyword(w)
                        && (WRAPPERS.contains(&word(w))
                            || ["ssh", "watch", "parallel", "-c"].contains(&word(w))
                            || crate::gatekeeper::is_wrapper(w))
                };
                let data = args && words.iter().any(|w| !w.contains('=') && !keyword(w)) && !words.iter().any(runs);
                let text = text || data;
                let ansi = c == '\'' && out.ends_with('$');
                let target = out.trim_end().ends_with(['>', '<']);
                out.push(c);
                let (mut span, mut live, mut closed) = (String::new(), false, false);
                while let Some(q) = cs.next() {
                    if q == c {
                        closed = true;
                        break;
                    }
                    let esc = ((c == '"' || ansi) && q == '\\').then(|| cs.next()).flatten();
                    live |= c == '"' && esc.is_none() && (q == '`' || (q == '$' && cs.peek() == Some(&'(')));
                    span.extend(Some(q).into_iter().chain(esc));
                }
                let msg =
                    i.is_some() && !target && span.contains(|q: char| q.is_whitespace() || ";|&()`<>".contains(q));
                if !(text || msg) || live || ansi || !closed {
                    cur.push_str(&span);
                    out.push_str(&span);
                }
                out.push(c);
            }
            '\\' => {
                out.push(c);
                out.extend(cs.next());
            }
            '<' if cs.next_if_eq(&'<').is_some() => {
                out.push_str("<<");
                if cs.next_if_eq(&'<').is_some() {
                    out.push_str("< ");
                    continue;
                }
                while cs.next_if(|n| matches!(n, '-' | ' ' | '\t')).is_some() {}
                let (mut delim, mut quoted) = (String::new(), false);
                while let Some(n) = cs.next_if(|n| !n.is_whitespace() && !";|&()<>".contains(*n)) {
                    quoted |= matches!(n, '\'' | '"' | '\\');
                    delim.extend((!matches!(n, '\'' | '"' | '\\')).then_some(n));
                }
                let top = out.matches('(').count() == out.matches(')').count() && out.matches('`').count() % 2 == 0;
                let sink = top && words.first().is_some_and(|w| matches!(word(w), "cat" | "tee"));
                docs.push((delim, quoted, sink));
            }
            '#' if out.is_empty() || out.ends_with(|l: char| l.is_whitespace() || ";|&()`".contains(l)) => {
                while cs.next_if(|n| *n != '\n').is_some() {}
            }
            '\n' | ';' | '|' | '&' | '(' | ')' | '`' => {
                out.push(c);
                words.clear();
                for d in docs.iter_mut().filter(|_| matches!(c, '|' | '(')) {
                    d.2 = false;
                }
                for (d, quoted, drop) in docs.drain(..).filter(|_| c == '\n') {
                    let mut line = String::new();
                    for n in cs.by_ref() {
                        if n != '\n' {
                            line.push(n);
                        } else if line.trim() == d {
                            break;
                        } else {
                            if !drop || (!quoted && (line.contains('`') || line.contains("$("))) {
                                out.push_str(&line);
                                out.push('\n');
                            }
                            line.clear();
                        }
                    }
                }
            }
            c => {
                out.push(c);
                if !c.is_whitespace() {
                    cur.push(c);
                }
            }
        }
    }
    out
}

const WRAPPERS: &[&str] = &[
    "env", "sudo", "exec", "command", "nohup", "time", "xargs", "sh", "bash", "zsh", "nice", "timeout", "eval",
    "export", "if", "then", "else", "do", "while", "until", "{", "!",
];
const VALUE_FLAGS: &[&str] = &["-u", "-g", "-C", "-n", "-U", "-D", "-S", "-P", "-r", "-T"];

/// The first `deny` entry `cmd` runs as a command word, in any segment (pipe, `&&`, `;`, `$( )`), past wrappers and `VAR=…`, by full path too. An entry ending in `=` (`DOCKER_HOST=`) denies that assignment. Best-effort lexical matching: `D=docker; $D ps` or `ssh h docker ps` pass.
pub fn denied<'a>(cmd: &str, deny: &'a [Deny]) -> Option<&'a Deny> {
    cmd.split([';', '|', '&', '\n', '(', ')', '`']).find_map(|seg| {
        let t: Vec<&str> = seg.split_whitespace().map(|w| w.trim_matches(['"', '\''])).collect();
        let mut i = 0;
        while let Some(w) = t.get(i).filter(|w| {
            w.contains('=')
                || w.starts_with(['-', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9'])
                || WRAPPERS.contains(w)
        }) {
            if let Some(d) = deny.iter().find(|d| d.cmd().ends_with('=') && w.starts_with(d.cmd())) {
                return Some(d);
            }
            let next = t.get(i + 1).map(|n| word(n));
            let value = VALUE_FLAGS.contains(w) && !deny.iter().any(|d| d.cmd().split_whitespace().next() == next);
            i += if value { 2 } else { 1 };
        }
        let (raw, rest) = t.get(i..)?.split_first()?;
        let first = word(raw);
        let path = |c: &str| c.contains('/') && (*raw == c || raw.ends_with(&format!("/{c}")));
        deny.iter().find(|d| {
            let mut e = d.cmd().split_whitespace();
            let mut r = rest.iter().map(|w| w.trim_end_matches(".app"));
            e.next().is_some_and(|c| c == first || path(c))
                && e.all(|w| r.find(|x| *x == w || !x.starts_with('-')) == Some(w))
        })
    })
}

fn word(w: &str) -> &str {
    w.trim_start_matches('\\').rsplit('/').next().unwrap_or(w)
}

/// The drover verbs a local fleet's lane uses where a GitHub fleet's runs `gh`.
pub const LOCAL_FORGE: &str =
    "REFUSED LOCAL_FORGE: this fleet has no GitHub, so lanes never run `gh`: open the PR with \
     `drover pr open <fleet> <issue> --title <title> --body-file <file>`, fix its body with `drover pr edit <fleet> \
     <issue> --body-file <file>`, read its head, checks and check log with `drover pr <fleet> <issue>` (wait with \
     `drover wait <fleet> <issue> --until ci-done|ci-green|merged`), the spec with `drover brief <fleet> <issue>` or \
     `drover issue show <fleet> <issue>`";

fn local_gh(seg: &str, t: &[&str], local: Local) -> Option<String> {
    if !(local.forge || local.tracker) || denied(seg, &[Deny::Cmd(crate::forge::gh::CLI.into())]).is_none() {
        return None;
    }
    let i = t.iter().position(|w| word(w) == crate::forge::gh::CLI);
    let mut rest = i.and_then(|i| t.get(i + 1..)).unwrap_or_default();
    while let [f, more @ ..] = rest {
        match *f {
            "-R" | "--repo" => rest = more.get(1..).unwrap_or_default(),
            f if f.starts_with('-') => rest = more,
            _ => break,
        }
    }
    let issues = matches!(rest.first(), Some(&("issue" | "label")));
    (if issues { local.tracker } else { local.forge }).then(|| LOCAL_FORGE.into())
}

fn gh(t: &[&str]) -> Option<String> {
    let i = t.iter().position(|w| *w == crate::forge::gh::CLI)?;
    let rest = t.get(i + 1..)?;
    let merge = rest.windows(2).any(|w| w == ["pr", "merge"])
        || (rest.first() == Some(&"api") && rest.iter().any(|w| w.contains("/merge")));
    if merge {
        return Some("REFUSED MERGE_GATED: merging is gated: run `drover merge <fleet> <issue>` (needs exact-head PASS + green CI)".into());
    }
    let triage = crate::config::env("DROVER_LANE").is_some_and(|l| l.split(':').nth(2) == Some("triage"));
    if triage && matches!(rest, ["issue", "close" | "edit" | "reopen", ..]) {
        return Some(
            "REFUSED TRIAGE_VERBS: a triage lane changes issues only through `drover triage close|fold|label`, \
             which skip queued, laned, asked and `keep` issues (#1100), and the follow-up digest only through \
             `drover triage tick|dedupe|age|promote` (#1992)"
                .into(),
        );
    }
    let api = rest.first() == Some(&"api");
    let status = |w: &&str| w.contains("/statuses/") || w.ends_with("/statuses") && api_writes(rest);
    if api && rest.iter().any(status) {
        return Some(
            "REFUSED STATUS_DROVER_ONLY: only drover posts commit statuses (drover/review, drover/verify, drover/override), from the main host"
                .into(),
        );
    }
    let comment = rest
        .windows(2)
        .any(|w| w == ["issue", "comment"] || w == ["pr", "comment"] || w == ["pr", "review"])
        || (api && rest.iter().any(|w| w.contains("/comments") || w.contains("addComment")) && api_writes(rest));
    comment.then(|| {
        "REFUSED NO_COMMENT: lanes never comment on GitHub: report in your pane; fleet logs routing, verdicts and the merge".into()
    })
}

fn group(r: &[&str]) -> Option<&'static str> {
    let has = |w: &str| r.iter().any(|x| x.split('=').next() == Some(w));
    Some(match (*r.first()?, r.get(1).copied()) {
        ("spawn", _) if r.iter().skip(1).any(|w| crate::events::STAGES.contains(w)) => "design",
        ("clean", _) if has("--yes") || has("--orphans") || has("--lane") => "clean",
        ("hosts" | "host", Some("on" | "off" | "refresh")) => "hosts",
        ("reclaim", _) => "reclaim",
        ("pause" | "resume", _) => "pause",
        ("set", _) => "set",
        _ => return None,
    })
}

// TODO(#2706): drop "herdsman" once the legacy ~/.local/share/herdsman tree and its bin symlink are gone.
const CLIS: [&str; 3] = ["drover", "herdsman", "fleet"];

pub(crate) fn names_drover(input: &Value) -> bool {
    let cmd = tool_input(input)["command"].as_str().unwrap_or_default();
    CLIS.iter().any(|w| cmd.contains(w))
}

/// The capability group of the `drover` verb `cmd` runs, if any (its thread row names it).
pub fn group_of(cmd: &str) -> Option<&'static str> {
    cmd.split([';', '|', '&', '\n', '(', ')', '`']).find_map(|seg| {
        let t: Vec<&str> = seg.split_whitespace().map(|w| w.trim_matches(['"', '\''])).collect();
        let i = t.iter().position(|w| CLIS.contains(&word(w)))?;
        group(t.get(i + 1..)?)
    })
}

fn release_verb(r: &[&str], p: &Policy) -> Option<String> {
    if r.first() != Some(&"release") {
        return None;
    }
    if r.iter().any(|w| matches!(*w, "--help" | "-h" | "help")) {
        return None;
    }
    let mut pos: Vec<&str> = Vec::new();
    let mut skip_next = false;
    for w in r.iter().skip(1) {
        if skip_next {
            skip_next = false;
            continue;
        }
        if matches!(*w, "--reason" | "--timeout" | "--from") {
            skip_next = true;
            continue;
        }
        if !w.starts_with('-') {
            pos.push(w);
        }
    }
    let fleet = pos.first().copied().unwrap_or("<fleet>");
    let sub = pos.get(1).copied().unwrap_or("");
    let dry_run = r.iter().any(|w| *w == "--dry-run" || w.starts_with("--dry-run="));
    let force = r.iter().any(|w| *w == "--force" || w.starts_with("--force="));
    if !p.orchestrator {
        return Some(format!(
            "REFUSED OWNER_ONLY: worker lanes never run `drover release` (#2897); ask the owner or post a run card: `drover card post <thread> --cmd \"drover release {fleet} {sub}\"`"
        ));
    }
    if sub == "status" || dry_run {
        return None;
    }
    if force {
        return Some(format!(
            "REFUSED OWNER_ONLY: `drover release {fleet} {sub} --force` is owner-only, never a lane or orchestrator (#2897)"
        ));
    }
    if sub == "major" {
        return Some(format!(
            "REFUSED OWNER_ONLY: `drover release {fleet} major` is owner-only (#2897); post a run card: `drover card post <thread> --cmd \"drover release {fleet} major\"`"
        ));
    }
    if let Some(a) = p.held.as_deref() {
        return Some(format!(
            "REFUSED OWNER_ONLY: {a} wrote last in this thread: `drover release` waits for the owner's line there, or post a run card (#1657)"
        ));
    }
    if !p.release_fleets.iter().any(|f| f == fleet) {
        return Some(format!(
            "REFUSED OWNER_ONLY: fleet `{fleet}` has `release_by = \"owner\"` (#2897); post a run card: `drover card post <thread> --cmd \"drover release {fleet} {sub}\"`"
        ));
    }
    None
}

fn owner_only_verb(r: &[&str]) -> Option<String> {
    if r.first() == Some(&"recovery") && !matches!(r.get(1), Some(&"status" | &"plan")) {
        return Some("REFUSED OWNER_ONLY: recovery control belongs to the owner".into());
    }
    if r.first() == Some(&"interactive") {
        return Some("REFUSED OWNER_ONLY: interactive handoff is outside lane work".into());
    }
    if r.first() == Some(&"wip") && !r.contains(&"--dry-run") {
        return Some("REFUSED OWNER_ONLY: only the owner prunes wip branches (a run card), never a lane (#646)".into());
    }
    if r.first() == Some(&"chat") {
        return Some("REFUSED OWNER_ONLY: `drover chat` is the owner's terminal, never a lane's (#1352)".into());
    }
    if r.first() == Some(&"setup") {
        return Some("REFUSED OWNER_ONLY: only the owner runs `drover setup`, never a lane (#303)".into());
    }
    if r.first() == Some(&"promote") && !r.contains(&"--reconcile") {
        let msg = if r.iter().any(|w| *w == "--force" || w.starts_with("--force=")) {
            "REFUSED OWNER_ONLY: `drover promote --force` is owner-only, never a lane or orchestrator (#2787)"
        } else {
            "REFUSED OWNER_ONLY: only the owner (or an approved run card) runs `drover promote`, never a lane (#2787)"
        };
        return Some(msg.into());
    }
    None
}

fn orchestrator_verb(r: &[&str]) -> Option<String> {
    if r.first() == Some(&"pipeline") && matches!(r.get(1), Some(&("start" | "rerun" | "run"))) {
        return Some("REFUSED ORCHESTRATOR_ONLY: only an orchestrator or the owner starts or reruns a pipeline".into());
    }
    if r.first() == Some(&"mirror") && matches!(r.get(1), Some(&("push" | "step"))) {
        return Some("REFUSED ORCHESTRATOR_ONLY: only an orchestrator or the owner pushes a fleet's mirrors".into());
    }
    if r.first() == Some(&"pr") && r.get(1) == Some(&"close") {
        return Some("REFUSED ORCHESTRATOR_ONLY: only an orchestrator or the owner closes a PR (#3091)".into());
    }
    if r.first() == Some(&"promote") && r.contains(&"--reconcile") {
        return Some(
            "REFUSED ORCHESTRATOR_ONLY: only an orchestrator or the owner runs `drover promote --reconcile` (#3055)"
                .into(),
        );
    }
    if r.first() == Some(&"job") && r.len() > 2 {
        return Some("REFUSED ORCHESTRATOR_ONLY: only an orchestrator or the owner runs a job by hand (#1756)".into());
    }
    None
}

fn design_spawn(t: &[&str], p: &Policy) -> Option<String> {
    let orchestrator = p.orchestrator;
    let i = t
        .iter()
        .position(|w| w.rsplit('/').next().is_some_and(|n| CLIS.contains(&n)))?;
    let r = t.get(i + 1..)?;
    if r.first() == Some(&"serve") && ["approve", "unpair", "--revoke"].iter().any(|w| r.contains(w)) {
        return Some("REFUSED OWNER_ONLY: only the owner pairs or unpairs devices, never a lane (#288)".into());
    }
    if r.first() == Some(&"serve") && r.get(1) == Some(&"keys") {
        return Some(
            "REFUSED OWNER_ONLY: only the owner makes, lists or revokes an agent's key, never a lane (#1657)".into(),
        );
    }
    if matches!(
        (r.first(), r.get(1)),
        (Some(&"config"), Some(&("apply" | "discard")))
            | (Some(&"rollout"), Some(&"dismiss"))
            | (Some(&"secret"), Some(&("ls" | "rm")))
            | (Some(&"hygiene"), Some(&"push"))
            | (Some(&"card"), Some(&("approve" | "deny" | "run")))
            | (Some(&"fleet"), Some(&"rename"))
            | (Some(&"baseline"), _)
    ) {
        return Some(
            "REFUSED OWNER_ONLY: only the owner applies config, dismisses a rollout, settles run cards, lists and \
             removes secrets, pushes the private-names secret, renames a fleet or sets its history baseline, never a lane \
             (#387, #935, #1099, #1479, #1483)"
                .into(),
        );
    }
    let lane = crate::config::env("DROVER_LANE").unwrap_or_default();
    let own = lane.split(':').nth(1).filter(|n| n.parse::<u64>().is_ok());
    let block = r.first() == Some(&"queue") && matches!(r.get(2), Some(&("block" | "unblock"))) && own.is_some();
    let other = |(i, w): (usize, &&str)| r.get(i - 1) != Some(&"--on") && w.parse::<u64>().is_ok() && Some(*w) != own;
    if block && r.iter().enumerate().skip(3).any(other) {
        return Some("REFUSED OWN_ISSUE: a lane may `queue block`/`unblock` only its own issue (#425)".into());
    }
    if r.first() == Some(&"pipeline") && r.get(1) == Some(&"approve") {
        return Some(
            "REFUSED OWNER_ONLY: only the owner approves a pipeline step, through its run card, never a lane".into(),
        );
    }
    if let Some(no) = (!orchestrator).then(|| orchestrator_verb(r)).flatten() {
        return Some(no);
    }
    let triage = lane.split(':').nth(2) == Some("triage");
    let acts = matches!(
        r.get(1),
        Some(&("close" | "fold" | "label" | "docs" | "tick" | "dedupe" | "age" | "promote" | "bundle"))
    );
    if !orchestrator && r.first() == Some(&"triage") && r.get(1) == Some(&"bundle") && r.contains(&"--force") {
        return Some("REFUSED OWNER_ONLY: `triage bundle --force` is the owner's or an orchestrator's (#2715)".into());
    }
    if !orchestrator && r.first() == Some(&"triage") && !(acts && triage) {
        return Some(
            "REFUSED ORCHESTRATOR_ONLY: only a triage lane, an orchestrator or the owner closes, folds, labels, files \
             docs, bundles or works the follow-up digest; only an orchestrator or the owner gathers (#1100, #1992, #2715)"
                .into(),
        );
    }
    let security = lane.split(':').nth(2) == Some("security");
    if !orchestrator && r.first() == Some(&"security") && !security {
        return Some(
            "REFUSED ORCHESTRATOR_ONLY: only a security lane, an orchestrator or the owner runs `drover security` (#2164)"
                .into(),
        );
    }
    let skills = lane.split(':').nth(2) == Some("skills");
    if !orchestrator && r.first() == Some(&"skill") && r.get(1) == Some(&"propose") && !skills {
        return Some(
            "REFUSED ORCHESTRATOR_ONLY: only a skills lane, an orchestrator or the owner runs `drover skill propose` (#2915)"
                .into(),
        );
    }
    let epic = r.first() == Some(&"queue") && r.iter().any(|w| w.split('=').next() == Some("--epic"));
    if !orchestrator && (r.first() == Some(&"epic") || epic) {
        return Some("REFUSED ORCHESTRATOR_ONLY: only an orchestrator or the owner changes an epic (#1786)".into());
    }
    if !orchestrator && r.first() == Some(&"amend") {
        return Some("REFUSED ORCHESTRATOR_ONLY: only an orchestrator or the owner runs `drover amend` (#574)".into());
    }
    if !orchestrator && !lane.is_empty() && r.first() == Some(&"timer") && r.contains(&"install") {
        return Some(
            "REFUSED ORCHESTRATOR_ONLY: only an orchestrator or the owner runs `drover timer install` (#461)".into(),
        );
    }
    if !orchestrator
        && !lane.is_empty()
        && r.first() == Some(&"backup")
        && r.get(1).is_some_and(|w| !["status", "help"].contains(w))
        && !r.iter().any(|w| ["--help", "-h"].contains(w))
    {
        return Some(
            "REFUSED ORCHESTRATOR_ONLY: only an orchestrator or the owner runs `drover backup` (other than `status`)"
                .into(),
        );
    }
    if let Some(why) = release_verb(r, p).or_else(|| owner_only_verb(r)) {
        return Some(why);
    }
    if !orchestrator && r.first() == Some(&"compact") && !r.contains(&"--dry-run") {
        return Some(
            "REFUSED OWNER_ONLY: a lane runs only `drover compact … --dry-run`, never the compact itself (#1121)"
                .into(),
        );
    }
    if !orchestrator && r.first() == Some(&"spawn") && r.contains(&"--force") {
        return Some(
            "REFUSED OWNER_ONLY: `spawn --force` passes HOST_BUSY: the owner's or an orchestrator's, never a lane's (#908)"
                .into(),
        );
    }
    if !orchestrator && r.first() == Some(&"limit") {
        return Some("REFUSED OWNER_ONLY: only the owner picks for a rate-limited lane, never a lane (#983)".into());
    }
    if !orchestrator && r.first() == Some(&"card") {
        return Some("REFUSED ORCHESTRATOR_ONLY: only an orchestrator posts run cards (#538)".into());
    }
    if let Some(a) = p
        .held
        .as_deref()
        .filter(|_| r.first() == Some(&"spawn") || group(r).is_some())
    {
        return Some(format!(
            "REFUSED OWNER_ONLY: {a} wrote last in this thread: `drover {}` waits for the owner's line there, or post \
             a run card (#1657)",
            r.first().unwrap_or(&"")
        ));
    }
    let g = group(r)?;
    if g == "design" && !orchestrator {
        return Some(
            "REFUSED OWNER_ONLY: design lanes are owner-only: the owner or an orchestrator thread runs `drover spawn … design`, never a lane"
                .into(),
        );
    }
    if !orchestrator {
        return Some(format!(
            "REFUSED OWNER_ONLY: `drover {}` ({g} group) is the owner's or an orchestrator's, never a lane's (#538)",
            r.first().unwrap_or(&"")
        ));
    }
    (!p.groups.iter().any(|x| x == g)).then(|| {
        format!(
            "REFUSED GROUP_OFF: the `{g}` group is off in [orchestrator] allow; propose turning it on with \
             `drover config propose` (#538)"
        )
    })
}

fn api_writes(rest: &[&str]) -> bool {
    rest.iter().enumerate().any(|(i, w)| {
        let method = match *w {
            "-X" | "--method" => rest.get(i + 1).copied(),
            _ => w
                .strip_prefix("--method=")
                .or(w.strip_prefix("-X").filter(|m| !m.is_empty())),
        };
        method.is_some_and(|m| !m.eq_ignore_ascii_case("GET"))
            || w.starts_with("-f")
            || w.starts_with("-F")
            || ["--field", "--raw-field", "--input"]
                .iter()
                .any(|f| w.split('=').next() == Some(f))
    })
}

fn git_sub(t: &[&str], cwd: &str) -> Option<(usize, String)> {
    let g = t.iter().position(|w| w.rsplit('/').next() == Some("git"))?;
    let mut dir = cwd.to_string();
    let mut i = g + 1;
    while let Some(w) = t.get(i).filter(|w| w.starts_with('-')) {
        if let (&"-C", Some(d)) = (w, t.get(i + 1)) {
            dir = d.to_string();
        }
        i += if (*w == "-C" || *w == "-c") && i + 1 < t.len() {
            2
        } else {
            1
        };
    }
    (i < t.len()).then_some((i, dir))
}

fn reviewer_git(t: &[&str], p: &Policy) -> Option<String> {
    let (i, _) = git_sub(t, ".").filter(|_| p.reviewer)?;
    let w = t.get(i)?;
    GIT_WRITES.contains(w).then(|| {
        format!("REFUSED READ_ONLY: reviewers are read-only: no `git {w}`; write verdict.md and report in your pane")
    })
}

const GIT_BUILTINS: &[&str] = &[
    "add",
    "am",
    "apply",
    "bisect",
    "blame",
    "branch",
    "cat-file",
    "checkout",
    "cherry-pick",
    "clean",
    "clone",
    "commit",
    "config",
    "describe",
    "diff",
    "fetch",
    "format-patch",
    "grep",
    "init",
    "log",
    "ls-files",
    "ls-remote",
    "merge",
    "merge-base",
    "mv",
    "notes",
    "pull",
    "push",
    "range-diff",
    "rebase",
    "reflog",
    "remote",
    "reset",
    "restore",
    "rev-list",
    "rev-parse",
    "revert",
    "rm",
    "shortlog",
    "show",
    "stash",
    "status",
    "submodule",
    "switch",
    "tag",
    "worktree",
];

fn push_key(k: &str) -> bool {
    let k = k.to_ascii_lowercase();
    let last = k.rsplit('.').next().unwrap_or_default();
    k.starts_with("push.")
        || k.starts_with("alias.")
        || ((k.starts_with("remote.") || k.starts_with("branch."))
            && ["push", "mirror", "merge", "remote", "pushremote", "pushdefault"].contains(&last))
}

fn push_config(t: &[&str], cwd: &str, r: &dyn Runner) -> Option<String> {
    let gated = || Some(format!("{PUSH_GATED_BY} a configured push destination or alias"));
    if t.iter().any(|w| w.starts_with("GIT_CONFIG") && w.contains('=')) {
        return gated();
    }
    let (i, dir) = git_sub(t, cwd)?;
    let flag = |w: &&str| {
        push_key(
            w.trim_start_matches("--config-env=")
                .split('=')
                .next()
                .unwrap_or_default(),
        )
    };
    if t.iter().take(i).any(flag) {
        return gated();
    }
    let args = t.get(i + 1..).unwrap_or_default();
    let reads = [
        "--get",
        "--get-all",
        "--get-regexp",
        "-l",
        "--list",
        "get",
        "list",
        "--unset",
        "--unset-all",
        "unset",
    ];
    match t.get(i).copied()? {
        "send-pack" => Some(format!("{PUSH_GATED_BY} `git send-pack`: use `git push`")),
        "config" if !args.iter().any(|w| reads.contains(w)) && args.iter().any(|w| push_key(w)) => gated(),
        s if !GIT_BUILTINS.contains(&s) => git_out(r, &dir, &["config", "--get", &format!("alias.{s}")])
            .filter(|a| a.contains("push"))
            .and(gated()),
        _ => None,
    }
}

const PUSH_GATED_BY: &str = "REFUSED PUSH_GATED: integration branches change only via `drover merge`; refused";

fn git_push(t: &[&str], cwd: &str, p: &Policy, r: &dyn Runner) -> Option<String> {
    if let Some(why) = push_config(t, cwd, r) {
        return Some(why);
    }
    let (i, dir) = git_sub(t, cwd)?;
    if t.get(i) != Some(&"push") {
        return None;
    }
    let cur_branch = |d: &str| git_out(r, d, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let deny = |b: &str| {
        Some(format!(
            "REFUSED PUSH_GATED: pushing to `{b}` is blocked; integration branches change only via `drover merge`"
        ))
    };
    let mut pos = vec![];
    let mut force = false;
    let mut j = i + 1;
    while let Some(&w) = t.get(j) {
        if w == "--all" || w == "--mirror" {
            return deny(w);
        }
        force |= ["-f", "-d", "--force", "--delete"].contains(&w) || w.starts_with("--force-");
        if w.split('=').next() == Some("--repo") {
            return deny("a `--repo` remote: name the remote as the first argument");
        }
        if ["-o", "--push-option", "--receive-pack", "--exec"].contains(&w) {
            j += 2;
            continue;
        }
        if w.contains('$') {
            return deny("a shell-expanded destination: name the branch");
        }
        if !w.starts_with('-') {
            pos.push(w);
        }
        j += 1;
    }
    let protected = |b: &str| {
        let plus = b.starts_with('+') || b.starts_with(':');
        let b = b.trim_start_matches('+');
        let dst = b.rsplit(':').next().unwrap_or(b);
        if b == ":" || dst.contains('*') {
            return deny("every matching branch");
        }
        let dst = dst.rsplit('/').next().unwrap_or(dst);
        if dst == crate::design::BRANCH {
            return renders(p.renders, force || plus);
        }
        p.branches.iter().any(|x| x == dst).then(|| deny(dst)).flatten()
    };
    if pos.len() <= 1 {
        let set = git_out(
            r,
            &dir,
            &["config", "--get-regexp", r"^(remote\..*\.(push|mirror)|push\.default)$"],
        );
        for (k, v) in set.iter().flat_map(|s| s.lines()).filter_map(|l| l.split_once(' ')) {
            let why = match (k.rsplit('.').next(), v) {
                (Some("default"), "upstream" | "tracking") => {
                    git_out(r, &dir, &["rev-parse", "--abbrev-ref", "@{upstream}"]).and_then(|u| protected(&u))
                }
                (Some("default"), "matching") | (Some("mirror"), "true") => deny("every matching branch"),
                (Some("default" | "mirror"), _) => None,
                _ => protected(v),
            };
            if why.is_some() {
                return why;
            }
        }
        return protected(&cur_branch(&dir)?);
    }
    for refspec in pos.iter().skip(1) {
        let name = if *refspec == "HEAD" {
            cur_branch(&dir).unwrap_or_default()
        } else {
            refspec.to_string()
        };
        if let Some(why) = protected(&name) {
            return Some(why);
        }
    }
    None
}

fn renders(lane: bool, force: bool) -> Option<String> {
    let b = crate::design::BRANCH;
    match (lane, force) {
        (false, _) => Some(format!(
            "REFUSED PUSH_GATED: only a design or architect lane pushes to `{b}`"
        )),
        (true, true) => Some(format!(
            "REFUSED PUSH_GATED: `{b}` takes fast-forward pushes only: fetch, rebase onto `origin/{b}` and push again"
        )),
        (true, false) => None,
    }
}

/// The repo dir of a `git push` in a Bash call (for the co-author warning).
pub fn push_dir(input: &Value) -> Option<String> {
    let ti = tool_input(input);
    let cwd = input["cwd"].as_str().unwrap_or(".");
    ti["command"]
        .as_str()?
        .split([';', '|', '&', '\n', '(', ')', '`'])
        .find_map(|seg| {
            let t: Vec<&str> = seg.split_whitespace().map(|w| w.trim_matches(['"', '\''])).collect();
            git_sub(&t, cwd)
                .filter(|(i, _)| t.get(*i) == Some(&"push"))
                .map(|(_, d)| d)
        })
}

/// A shell call's command when it runs `drover` or `gh` (but `drover thread reply`, which is the reply itself): a conductor's tool row in its thread.
pub fn fleet_cmd(input: &Value) -> Option<&str> {
    let tool = input["tool_name"].as_str().unwrap_or_default();
    let cmd = tool_input(input)["command"].as_str()?.trim();
    let first = cmd.split_whitespace().next().map(word)?;
    (dialects().any(|d| d.shell == tool)
        && (CLIS.contains(&first) || first == crate::forge::gh::CLI)
        && !cmd.contains("thread reply"))
    .then_some(cmd)
}

/// A `gh issue create` that ran: its flow-back line (`filed #N: <title>`, number from the printed URL), if known.
pub fn issue_filed(input: &Value) -> Option<String> {
    let cmd = fleet_cmd(input).filter(|c| after(input) && c.contains("gh issue create"))?;
    let title = [" -t ", " --title ", " --title="].iter().find_map(|f| {
        let rest = &cmd[cmd.find(f)? + f.len()..];
        let q = rest.chars().next().filter(|c| matches!(c, '"' | '\''));
        let rest = q.map_or(rest, |q| &rest[q.len_utf8()..]);
        let end = rest.find(|c: char| q.map_or(c.is_whitespace(), |q| c == q));
        Some(rest[..end.unwrap_or(rest.len())].to_string()).filter(|t| !t.is_empty())
    });
    let n = filed_issue(input).map(|f| f.1);
    let head = n.map_or("filed".into(), |n: u64| format!("filed #{n}"));
    title.map(|t| format!("{head}: {t}")).or(n.map(|_| head))
}

/// A `gh issue create` that ran: the repo and number its printed issue URL names.
pub fn filed_issue(input: &Value) -> Option<(String, u64)> {
    fleet_cmd(input).filter(|c| after(input) && c.contains("gh issue create"))?;
    let res = input["tool_response"].to_string() + &input["result"].to_string();
    let (head, tail) = res.split_once("/issues/")?;
    let repo = head.rsplit_once("github.com/")?.1;
    let d: String = tail.chars().take_while(char::is_ascii_digit).collect();
    Some((repo.into(), d.parse().ok()?))
}

/// The first `Co-Authored-By:` line in a commit log that names an AI.
pub fn ai_coauthor(log: &str) -> Option<&str> {
    log.lines().map(str::trim).find(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("co-authored-by:") && crate::providers::brands().chain(["copilot"]).any(|a| l.contains(a))
    })
}

/// A stop hook's kick reason: `stop` at a turn's end; `None` for any other call (a push waits for the lane's `drover turn`).
pub fn kick_why(input: &Value) -> Option<&'static str> {
    let ev = input["hook_event_name"].as_str()?;
    dialects().any(|d| d.stop == ev).then_some("stop")
}

/// The state a hook call reports to shed: `done` at a turn's end, `blocked` while the harness waits on a person, else `working`.
pub fn reported(input: &Value) -> Option<&'static str> {
    let ev = input["hook_event_name"].as_str().filter(|e| !e.is_empty())?;
    Some(match dialects().find(|d| d.stop == ev || d.blocked == ev) {
        Some(d) if d.stop == ev => "done",
        Some(_) => "blocked",
        None => "working",
    })
}

/// What the stop hook tells an impl lane whose turn ended unreported.
pub const TURN_ASK: &str = "drover: end your turn with `drover turn done|blocked|need-input|working [--why <text>]` \
(done: pushed and ready for review; blocked: --why names the blocker; need-input: after `drover ask`; working: \
stopped mid-task)";

/// The lane's turn marker on its own host: `prompt` once a prompt is submitted, `turn` once `drover turn` ran, `asked` once the stop hook told it.
pub fn turn_mark(state: &Path, lane: &str) -> PathBuf {
    state.with_file_name(format!("turn-{}", lane.replace([':', '/'], "-")))
}

/// An impl lane (`builds`) whose turn ends with no `drover turn` since its last prompt goes on once with `TURN_ASK`; never twice (`asked`, or the harness's own `stop_hook_active`), so it never loops.
pub fn turn_end(input: &Value, mark: &Path, builds: impl FnOnce() -> bool) -> Option<Value> {
    let ev = input["hook_event_name"].as_str().filter(|e| !e.is_empty())?;
    let d = dialects().find(|d| d.prompt == ev || d.stop == ev)?;
    if d.prompt == ev {
        std::fs::write(mark, "prompt").ok();
        return None;
    }
    let seen = std::fs::read_to_string(mark).unwrap_or_default();
    let again = d
        .again
        .filter(|_| !matches!(seen.as_str(), "turn" | "asked") && input["stop_hook_active"] != true)?;
    if !builds() {
        return None;
    }
    std::fs::write(mark, "asked").ok();
    Some(again(TURN_ASK))
}

/// A shell call matching a heavy kind, rewritten (in a dialect that can) to run under `exe heavy` in a host slot.
pub fn heavy(input: &Value, h: &Heavy, exe: &str) -> Option<Value> {
    let tool = input["tool_name"].as_str()?;
    let rewrite = dialects().find(|d| (d.sent)(input) && d.shell == tool)?.rewrite?;
    let mut ti = tool_input(input).clone();
    let cmd = ti.at("command").as_str()?;
    let kind = h.kind(cmd)?;
    ti.put("command", h.wrap(exe, kind, cmd).into());
    Some(rewrite(ti))
}

/// The deny answer in the dialect that sent `input`, else the first harness's (`Dialect::deny`).
pub fn deny_json(input: &Value, reason: &str) -> Value {
    let d = dialects().find(|d| (d.sent)(input)).or_else(|| dialects().next());
    d.map_or(Value::Null, |d| (d.deny)(&format!("drover: {reason}")))
}

use super::checkout::Checkout;
use super::place::{self, Exit, Infra, Outcome};
use super::runs::{self, Run, StepRun};
use super::spec::{Step, CHECK};
use crate::config::{Config, Fleet};
use crate::events::{emit, working, Event};
use crate::forge::git;
use crate::runner::{argv, ok, Out, Runner};
use crate::Ctx;
use anyhow::{bail, Context, Result};
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) const NO_SLOT: i32 = 75;
const CACHE: &str = r#"k=nolock; s=""
for x in Cargo.lock package-lock.json pnpm-lock.yaml yarn.lock bun.lock go.sum Gemfile.lock Package.resolved; do
  [ -f "$x" ] && s="$s $x"
done
if [ -n "$s" ]; then
  if command -v sha256sum >/dev/null 2>&1; then k=$(cat $s | sha256sum); else k=$(cat $s | shasum -a 256); fi
  k=${k%% *}
fi
mkdir -p "$cb" || exit 1
n=0
while :; do
  c="$cb/$k"; [ "$n" -gt 0 ] && c="$c-$n"
  if mkdir "$c.lock" 2>/dev/null; then echo $$ > "$c.lock/pid"; break; fi
  p=$(cat "$c.lock/pid" 2>/dev/null)
  if [ -n "$p" ] && ! kill -0 "$p" 2>/dev/null; then rm -rf "$c.lock"; continue; fi
  n=$((n+1))
done
trap 'rm -rf "$c.lock"' EXIT
mkdir -p "$c" && touch "$c" || exit 1
DROVER_CACHE="$c"; CARGO_TARGET_DIR="$c/target"; export DROVER_CACHE CARGO_TARGET_DIR
"#;
const AWAY_RUN: &str = r##"echo "# drover cache $c"
if [ -n "$3" ]; then . "$HOME/$3" && rm -f "$HOME/$3" || exit 1; fi
if [ "$5" = 1 ]; then drover hold --wait "$6" -- sh -c "$4"; else sh -c "$4"; fi 2>&1
"##;
pub(crate) const EVENT_LINES: usize = 20;

enum End {
    Done,
    Stopped(u32, &'static str, String),
    Again(String),
    Infra(String, String),
    Waits(String),
}

/// Run `id` of `fleet` once: a run another process holds, or one already finished or waiting, is left alone.
pub fn run(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, (fleet, id): (&str, u64)) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    let Some(home) = super::home(f) else {
        bail!("fleet {fleet} runs no pipeline on our hosts (forge = \"github\", or no forge_path yet)");
    };
    let (host, me) = (crate::db::host(), crate::runner::pid());
    let dead = |pid: u32| !crate::drive::alive(r, &pid.to_string(), 0);
    let Some(mut run) = runs::adopt(ctx, id, (&host, me), &dead)? else {
        let st = runs::get(ctx, id)?;
        let line = st
            .as_ref()
            .map_or_else(|| format!("{fleet} pipeline run {id}"), super::label);
        let st = st.map_or_else(|| "no run".to_string(), |r| r.state);
        writeln!(out, "{line}: not run ({st})")?;
        return Ok(0);
    };
    if run.fleet != fleet {
        bail!("run {id} is {}'s, not {fleet}'s", run.fleet);
    }
    if !run.resolved {
        let loaded = super::spec::load(r, f, &home);
        if !super::resolve(ctx, f, &loaded, &run)? {
            let why = runs::get(ctx, id)?.map(|r| r.why).unwrap_or_default();
            writeln!(out, "{}: error ({why})", super::label(&run))?;
            return Ok(1);
        }
        run.resolved = true;
    }
    let steps = runs::steps(ctx, id)?;
    super::cache::trim(ctx, cfg, r, out, false).ok();
    let end = match Checkout::make(ctx, r, &home, &run, &dead) {
        Err(why) => {
            if let Some(s) = steps.iter().find(|s| s.state == "queued") {
                write_log(s, &format!("# drover {}: infra ({why})\n", what(&run, &s.name)))?;
            }
            End::Infra(super::host_for(ctx, cfg, &[]).map_or(host.clone(), |h| h.0), why)
        }
        Ok(co) => {
            let end = each(ctx, cfg, r, out, f, (&run, &steps), (&co, &home, &host, me));
            co.remove(r);
            end?
        }
    };
    super::cache::trim(ctx, cfg, r, out, false).ok();
    report(ctx, cfg, (r, out), &run, (&host, me), end)
}

fn report(
    ctx: &Ctx,
    cfg: &Config,
    (r, out): (&dyn Runner, &mut dyn Write),
    run: &Run,
    (host, me): (&str, u32),
    end: End,
) -> Result<i32> {
    let label = super::label(run);
    let (state, why, at) = match end {
        End::Waits(card) => {
            writeln!(out, "{label}: waits for the owner's run card {card}")?;
            return Ok(0);
        }
        End::Again(why) => {
            runs::requeue(ctx, run.id, (host, me))?;
            runs::note(ctx, run.id, &why)?;
            writeln!(out, "{label}: queued again ({why})")?;
            return Ok(0);
        }
        End::Infra(place, why) => {
            let tries = cfg.limits.check_infra_tries;
            match runs::infra(ctx, run, (host, me), &why, tries)? {
                Some(false) => writeln!(out, "{label}: queued again, an infra try ({why})")?,
                Some(true) => {
                    writeln!(out, "{label}: held after {tries} infra tries ({why})")?;
                    super::alerts::down(ctx, cfg, &place, run, &why)?;
                }
                None => writeln!(out, "{label}: infra, not kept (its run was replaced)")?,
            }
            return Ok(0);
        }
        End::Done => ("success", last_why(ctx, run), None),
        End::Stopped(idx, state, why) => (state, why, Some(idx)),
    };
    if !runs::finish(ctx, run, (host, me), state, &why)? {
        writeln!(out, "{label}: {state}, not kept (its run was replaced)")?;
        return Ok(0);
    }
    let now = runs::steps(ctx, run.id)?;
    let step = at.and_then(|i| now.iter().find(|s| s.idx == i)).or_else(|| now.last());
    let log = step.map_or_else(String::new, |s| s.log_path.clone());
    if state == "error" && run.pipeline == CHECK {
        super::alerts::error(ctx, cfg, r, run, &why)?;
    }
    if super::release::publishes(cfg, run) {
        super::release::ended(ctx, cfg, r, out, run, (state, &why))?;
    } else if state != "success" && run.pipeline != CHECK {
        let tail = step.map(|s| runs::tail(s, EVENT_LINES)).unwrap_or_default();
        let d = json!({"pipeline": run.pipeline, "step": step.map(|s| s.name.clone()), "sha": run.sha,
            "run": run.id, "state": state, "why": why, "tail": tail});
        let ev = Event::new(ctx.now, &run.fleet, None, "pipeline-failed", d)
            .push()
            .passive();
        emit(&ctx.state, cfg, ev)?;
    }
    writeln!(out, "{label}: {state} ({why}) · {log}")?;
    Ok(i32::from(state != "success"))
}

fn last_why(ctx: &Ctx, run: &Run) -> String {
    let all = runs::steps(ctx, run.id).unwrap_or_default();
    all.iter()
        .rev()
        .find(|s| s.state != "skipped")
        .and_then(|s| s.exit_code)
        .map_or_else(|| "no step left".into(), |c| format!("exit {c}"))
}

fn what(run: &Run, step: &str) -> String {
    if run.pipeline == CHECK {
        format!("check {step}")
    } else {
        format!("pipeline {} step {step}", run.pipeline)
    }
}

fn write_log(s: &StepRun, text: &str) -> Result<()> {
    let log = Path::new(&s.log_path);
    if let Some(d) = log.parent() {
        std::fs::create_dir_all(d)?;
    }
    Ok(std::fs::write(log, text)?)
}

fn append(log: &Path, line: &str) -> Result<()> {
    let mut l = std::fs::File::options().create(true).append(true).open(log)?;
    Ok(writeln!(l, "{line}")?)
}

fn each(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    f: &Fleet,
    (run, steps): (&Run, &[StepRun]),
    (co, home, host, me): (&Checkout, &Path, &str, u32),
) -> Result<End> {
    for s in steps.iter().filter(|s| s.state == "queued") {
        if let Some(end) = no_secrets(ctx, r, f, home, (run, s))? {
            return Ok(end);
        }
        if s.spec.approve && !s.approved {
            return ask(ctx, cfg, out, run, s, (host, me));
        }
        let Some((name, machine)) = super::host_for(ctx, cfg, &s.spec.needs) else {
            if s.spec.optional {
                let why = format!("no host has {}", s.spec.needs.join(", "));
                write_log(s, &format!("# drover {}: skipped ({why})\n", what(run, &s.name)))?;
                runs::step(ctx, run, s.idx, "skipped", None)?;
                writeln!(out, "{}: optional step {} skipped ({why})", super::label(run), s.name)?;
                continue;
            }
            return Ok(End::Again(format!(
                "step {} waits for a host with {}",
                s.name,
                s.spec.needs.join(", ")
            )));
        };
        if let Some(end) = step(ctx, cfg, r, out, f, (run, s), (co, name, machine.as_deref()))? {
            return Ok(end);
        }
    }
    Ok(End::Done)
}

fn step(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    f: &Fleet,
    (run, s): (&Run, &StepRun),
    (co, name, machine): (&Checkout, String, Option<&str>),
) -> Result<Option<End>> {
    if !runs::step(ctx, run, s.idx, "running", None)? {
        return Ok(Some(End::Stopped(s.idx, "error", "its run was replaced".into())));
    }
    let at = (co.dir.as_path(), name.as_str(), machine);
    let outcome = place::run(r, co, s.timeouts > 0, || exec(ctx, cfg, r, f, (run, s), at));
    let (state, why, code) = match outcome {
        Err(why) => ("error", why, None),
        Ok(Outcome::Green(ran)) => ("success", ran.why().to_string(), Some(0)),
        Ok(Outcome::Red(ran)) => ("failure", ran.why().to_string(), Some(ran.code())),
        Ok(Outcome::Infra(i)) => {
            if matches!(i, Infra::Timeout(_)) {
                runs::timed_out(ctx, run, s.idx)?;
            }
            let why = format!("{} under step {}", i.why(), s.name);
            append(
                Path::new(&s.log_path),
                &format!("# drover {}: infra ({why}): run again", what(run, &s.name)),
            )?;
            runs::step(ctx, run, s.idx, "queued", None)?;
            return Ok(Some(End::Infra(name, why)));
        }
    };
    append(
        Path::new(&s.log_path),
        &format!("# drover {}: {state} ({why})", what(run, &s.name)),
    )?;
    if state != "error" {
        super::alerts::up(ctx, cfg, &name)?;
    }
    runs::step(ctx, run, s.idx, state, code)?;
    if state != "success" && s.spec.optional {
        writeln!(
            out,
            "{}: optional step {} {state} ({why}); the run goes on",
            super::label(run),
            s.name
        )?;
        return Ok(None);
    }
    if state != "success" {
        runs::skip_rest(ctx, run, s.idx)?;
        return Ok(Some(End::Stopped(s.idx, state, why)));
    }
    Ok(None)
}

fn no_secrets(ctx: &Ctx, r: &dyn Runner, f: &Fleet, home: &Path, (run, s): (&Run, &StepRun)) -> Result<Option<End>> {
    if s.spec.secrets.is_empty() {
        return Ok(None);
    }
    let Some(why) = untrusted(r, f, home, run) else {
        return Ok(None);
    };
    let why = format!("step {} gets no secrets: {why}", s.name);
    write_log(s, &format!("# drover {}: error ({why})\n", what(run, &s.name)))?;
    runs::step(ctx, run, s.idx, "error", None)?;
    runs::skip_rest(ctx, run, s.idx)?;
    Ok(Some(End::Stopped(s.idx, "error", why)))
}

fn exec(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    f: &Fleet,
    (run, s): (&Run, &StepRun),
    (dir, name, machine): (&Path, &str, Option<&str>),
) -> Result<Exit, String> {
    write_log(
        s,
        &format!(
            "# drover {} at {} on {name}: {}\n",
            what(run, &s.name),
            run.sha,
            names_set(&s.spec.run)
        ),
    )
    .map_err(|e| format!("log: {e:#}"))?;
    let exit = match machine {
        None => local(ctx, cfg, r, f, (run, s), dir),
        Some(m) => remote(ctx, cfg, r, f, (run, s), m),
    };
    scrub(Path::new(&s.log_path), &f.private_names);
    exit
}

fn untrusted(r: &dyn Runner, f: &Fleet, home: &Path, run: &Run) -> Option<String> {
    if run.trigger == "head" {
        return Some("a `head` run runs the PR's own code".into());
    }
    let branches = [f.integration.as_str(), "staging", "main"];
    let on = |b: &&str| git::is_ancestor(r, home, &run.sha, &format!("refs/heads/{b}")).is_ok_and(|a| a);
    if branches.iter().any(on) {
        return None;
    }
    Some(format!(
        "{:.7} is on none of {}: a sha not merged runs code no one merged",
        run.sha,
        branches.join(", ")
    ))
}

fn ask(ctx: &Ctx, cfg: &Config, out: &mut dyn Write, run: &Run, s: &StepRun, (host, me): (&str, u32)) -> Result<End> {
    if let Some(w) = crate::card::forbidden(&s.spec.run) {
        let why = format!("CARD_FORBIDDEN: step {}'s command {w}; no run card may", s.name);
        write_log(s, &format!("# drover {}: error ({why})\n", what(run, &s.name)))?;
        runs::step(ctx, run, s.idx, "error", None)?;
        runs::skip_rest(ctx, run, s.idx)?;
        return Ok(End::Stopped(s.idx, "error", why));
    }
    let thread = crate::orchestrator::desk(ctx, cfg, &working(&ctx.state)?, &run.fleet)?;
    let cmd = approve_cmd(run, &s.name);
    let why = format!("pipeline {} step {} at {}", run.pipeline, s.name, run.sha);
    let secrets = if s.spec.secrets.is_empty() {
        "none".to_string()
    } else {
        s.spec.secrets.join(", ")
    };
    let blast = format!("runs `{}`; secrets: {secrets}", s.spec.run);
    let dir = ctx
        .state
        .parent()
        .unwrap_or(Path::new("/"))
        .to_string_lossy()
        .into_owned();
    let c = crate::card::Card {
        cmd: &cmd,
        why: &why,
        blast: &blast,
        dir: &dir,
        timeout: 300,
    };
    let card = crate::card::post(ctx, cfg, &thread, &c)?;
    if !runs::wait(ctx, run, (host, me), s.idx, &card)? {
        return Ok(End::Stopped(s.idx, "error", "its run was replaced".into()));
    }
    let d = json!({"pipeline": run.pipeline, "step": s.name, "sha": run.sha, "run": run.id, "card": card,
        "thread": thread});
    emit(
        &ctx.state,
        cfg,
        Event::new(ctx.now, &run.fleet, None, "pipeline-waiting", d)
            .push()
            .passive(),
    )?;
    writeln!(
        out,
        "{}: step {} waits for the owner's run card {card} in {thread}",
        super::label(run),
        s.name
    )?;
    Ok(End::Waits(card))
}

pub(crate) fn approve_cmd(run: &Run, step: &str) -> String {
    format!("drover pipeline approve {} {} {step}", run.fleet, run.id)
}

fn limit(cfg: &Config, step: &Step, wait_minutes: u64) -> Duration {
    let wait = if step.heavy { wait_minutes } else { 0 };
    step.timeout.map_or_else(
        || crate::gate_clock::backstop(&cfg.limits, wait),
        |t| Duration::from_secs(t.saturating_add(wait.saturating_mul(60))),
    )
}

fn secrets(ctx: &Ctx, step: &Step) -> Result<(String, Vec<String>)> {
    let (mut text, mut values) = (String::new(), vec![]);
    for name in &step.secrets {
        let p = crate::secret::path(ctx, name);
        let why = || format!("secret {name} is not set ({}): `drover secret request`", p.display());
        let v = crate::secret::file(&p)?.with_context(why)?;
        text += &format!("export {name}='{}'\n", v.replace('\'', r"'\''"));
        values.push(v);
    }
    Ok((text, values))
}

fn secrets_file(ctx: &Ctx, run: &Run, step: &str, text: &str) -> Result<PathBuf> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let dir = ctx.state.with_file_name("pipelines").join("secrets");
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let p = dir.join(format!("{}-{}-{step}.env", run.fleet, run.id));
    std::fs::remove_file(&p).ok();
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&p)?;
    f.write_all(text.as_bytes())?;
    Ok(p)
}

fn names_set(run: &str) -> String {
    let key = format!("{}=", crate::hygiene::NAMES_ENV);
    let Some((head, rest)) = run.split_once(&key) else {
        return run.to_string();
    };
    let (mut depth, mut quoted, mut end) = (0_u32, false, rest.len());
    let mut chars = rest.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        match ch {
            '\'' if !quoted || depth > 0 => {
                chars.by_ref().find(|&(_, c)| c == '\'');
            }
            '\\' => {
                chars.next();
            }
            '$' if chars.peek().is_some_and(|&(_, n)| n == '(') => {
                chars.next();
                depth = depth.saturating_add(1);
            }
            ')' if depth > 0 => depth = depth.saturating_sub(1),
            '"' if depth == 0 => quoted = !quoted,
            c if c.is_whitespace() && depth == 0 && !quoted => {
                end = i;
                break;
            }
            _ => {}
        }
    }
    let tail = rest.get(end..).unwrap_or_default();
    format!("{head}{key}<set>{}", names_set(tail))
}

fn scrub(log: &Path, values: &[String]) {
    let Ok(text) = std::fs::read_to_string(log) else { return };
    let clean = values
        .iter()
        .filter(|v| v.len() >= 4)
        .fold(text.clone(), |t, v| t.replace(v.as_str(), "***"));
    if clean != text {
        std::fs::write(log, clean).ok();
    }
}

fn local(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    f: &Fleet,
    (run, s): (&Run, &StepRun),
    dir: &Path,
) -> Result<Exit, String> {
    if let Some(exit) = crate::forge::checks::ci(ctx, cfg, r, f, (run, s), dir) {
        keep(dir, &s.spec.keep, Path::new(&s.kept_dir));
        return exit;
    }
    let (text, values) = secrets(ctx, &s.spec).map_err(|e| format!("{e:#}"))?;
    let file = if text.is_empty() {
        None
    } else {
        let p = secrets_file(ctx, run, &s.name, &text).map_err(|e| format!("secrets file: {e:#}"))?;
        Some(p)
    };
    let heavy = crate::heavy::Heavy::at(cfg, f, None);
    let wait = heavy.wait_minutes.to_string();
    let line = if s.spec.heavy {
        crate::hosts::quote(
            &ctx.exe,
            &argv(&["hold", "--wait", &wait, "--", "sh", "-c", &s.spec.run]),
        )
    } else {
        crate::hosts::quote("sh", &argv(&["-c", &s.spec.run]))
    };
    let src = if file.is_some() {
        ". \"$2\" && rm -f \"$2\" || exit 1\n"
    } else {
        ""
    };
    let sh = format!("cd \"$0\" || exit 1\ncb=\"$3\"\n{CACHE}echo \"# drover cache $c\" >> \"$1\"\n{src}{line} >> \"$1\" 2>&1 < /dev/null");
    let limit = limit(cfg, &s.spec, heavy.wait_minutes);
    let secret = file
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (d, log) = (dir.to_string_lossy(), s.log_path.as_str());
    let cache = super::cache_root(ctx).join(&run.fleet).join(&run.pipeline);
    let cache = cache.to_string_lossy();
    let o = r.run_for(
        "sh",
        &argv(&["-c", &sh, d.as_ref(), log, &secret, cache.as_ref()]),
        "",
        limit,
    );
    if let Some(p) = &file {
        std::fs::remove_file(p).ok();
    }
    scrub(Path::new(&s.log_path), &values);
    keep(dir, &s.spec.keep, Path::new(&s.kept_dir));
    if let Some(bad) = holds_secret(Path::new(&s.kept_dir), &values) {
        return Err(bad);
    }
    let busy = format!("no heavy slot in {wait} min");
    Ok(ended(o, limit, (s.spec.heavy, busy), None))
}

fn holds_secret(kept: &Path, values: &[String]) -> Option<String> {
    let values: Vec<&[u8]> = values.iter().filter(|v| v.len() >= 4).map(String::as_bytes).collect();
    if values.is_empty() {
        return None;
    }
    let mut all = vec![];
    files(kept, kept, &mut all);
    let leaks = |rel: &PathBuf| {
        let bytes = std::fs::read(kept.join(rel)).unwrap_or_default();
        values.iter().any(|v| bytes.windows(v.len()).any(|w| w == *v))
    };
    let hit = all.iter().find(|rel| leaks(rel))?.clone();
    std::fs::remove_dir_all(kept).ok();
    Some(format!(
        "kept file {} holds a secret value: nothing of this step is kept",
        hit.display()
    ))
}

fn files(root: &Path, d: &Path, all: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(d) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.file_name().is_some_and(|n| n == ".git") {
            continue;
        }
        if p.is_dir() {
            files(root, &p, all);
        } else if let Ok(rel) = p.strip_prefix(root) {
            all.push(rel.to_path_buf());
        }
    }
}

fn keep(dir: &Path, globs: &[String], to: &Path) {
    std::fs::remove_dir_all(to).ok();
    let gk = dir.join("target/gatekeeper/files");
    if gk.is_dir() {
        if let Some(p) = to.parent() {
            std::fs::create_dir_all(p).ok();
        }
        std::fs::rename(&gk, to).ok();
    }
    if globs.is_empty() {
        return;
    }
    let mut all = vec![];
    files(dir, dir, &mut all);
    for rel in all {
        let r = rel.to_string_lossy();
        if globs.iter().any(|g| crate::config::glob(g.as_bytes(), r.as_bytes())) {
            let at = to.join(&rel);
            if let Some(p) = at.parent() {
                std::fs::create_dir_all(p).ok();
            }
            std::fs::copy(dir.join(&rel), at).ok();
        }
    }
}

fn remote(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    f: &Fleet,
    (run, s): (&Run, &StepRun),
    machine: &str,
) -> Result<Exit, String> {
    let url = (f.forge_url.clone()).ok_or_else(|| "another host clones from forge_url: set it".to_string())?;
    let (text, values) = secrets(ctx, &s.spec).map_err(|e| format!("{e:#}"))?;
    let on = crate::hosts::On::new(r, Some(machine));
    let rel = format!(".drover/pipelines/{}-{}-{}.env", run.fleet, run.id, s.name);
    if !text.is_empty() {
        on.write_private(Path::new(&rel), &text)
            .map_err(|e| format!("secrets file on {machine}: {e:#}"))?;
    }
    let work = format!(".drover/pipelines/work/{}-{}-{}", run.fleet, run.id, s.name);
    let heavy = crate::heavy::Heavy::at(cfg, f, None);
    let script = format!("{}{CACHE}{AWAY_RUN}", git::away_checkout());
    let secret = if text.is_empty() { "" } else { rel.as_str() };
    let (heavy_flag, wait) = (if s.spec.heavy { "1" } else { "0" }, heavy.wait_minutes.to_string());
    let args = argv(&[
        "-c",
        &script,
        "sh",
        &url,
        &run.sha,
        secret,
        &s.spec.run,
        heavy_flag,
        &wait,
        &work,
        &run.fleet,
        &run.pipeline,
    ]);
    let (prog, args) = on.wrap("sh", &args);
    let limit = limit(cfg, &s.spec, heavy.wait_minutes);
    let o = r.run_for(&prog, &args, "", limit);
    if let Ok(o) = &o {
        append(Path::new(&s.log_path), &format!("{}{}", o.stdout, o.stderr)).ok();
    }
    scrub(Path::new(&s.log_path), &values);
    if let Err(e) = fetch_kept(r, &on, (&work, &s.spec.keep), Path::new(&s.kept_dir)) {
        append(
            Path::new(&s.log_path),
            &format!("# keep: not copied back from {machine}: {e:#}"),
        )
        .ok();
    }
    ok(&on, "sh", &["-c", git::away_drop(), "sh", &work, &run.fleet]).ok();
    if let Some(bad) = holds_secret(Path::new(&s.kept_dir), &values) {
        return Err(bad);
    }
    let busy = format!("no heavy slot on {machine}");
    Ok(ended(o, limit, (s.spec.heavy, busy), Some(machine)))
}

fn ended(o: Result<Out>, limit: Duration, (heavy, busy): (bool, String), away: Option<&str>) -> Exit {
    match (o, away) {
        (Ok(o), _) if o.code == 124 => Exit::TimedOut(format!("timed out after {} min", limit.as_secs() / 60)),
        (Ok(o), _) if o.code == NO_SLOT && heavy => Exit::NoSlot(busy),
        (Ok(o), Some(m)) if o.code == 255 => Exit::NoStart(format!("{m} did not answer")),
        (Ok(o), _) => Exit::Code(o.code, format!("exit {}", o.code)),
        (Err(e), Some(m)) => Exit::NoStart(format!("cannot reach {m}: {e:#}")),
        (Err(e), None) => Exit::NoStart(format!("cannot start: {e:#}")),
    }
}

fn fetch_kept(r: &dyn Runner, on: &crate::hosts::On, (work, globs): (&str, &[String]), to: &Path) -> Result<()> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    const GK: &str = "target/gatekeeper/files";
    let list = "cd \"$HOME/$1\" 2>/dev/null || exit 0; if [ \"$2\" = all ]; then find . -path ./.git -prune -o -type f -print; \
        elif [ -d \"$3\" ]; then find \"$3\" -type f -print; fi";
    let all = if globs.is_empty() { "gk" } else { "all" };
    let found = ok(on, "sh", &["-c", list, "sh", work, all, GK])?;
    let picked: Vec<&str> = found
        .lines()
        .map(|l| l.trim_start_matches("./"))
        .filter(|p| !p.is_empty())
        .filter(|p| {
            p.starts_with(&format!("{GK}/")) || globs.iter().any(|g| crate::config::glob(g.as_bytes(), p.as_bytes()))
        })
        .collect();
    if picked.is_empty() {
        std::fs::remove_dir_all(to).ok();
        return Ok(());
    }
    let pack = "cd \"$HOME/$1\" && tar -cf - -T - | base64";
    let input: String = picked.iter().map(|p| format!("{p}\n")).collect();
    let o = on.run_in("sh", &argv(&["-c", pack, "sh", work]), &input)?;
    anyhow::ensure!(o.code == 0, "packing: {}", o.stderr.trim());
    let clean: String = o.stdout.split_whitespace().collect();
    let tar = STANDARD.decode(clean.as_bytes()).context("the files' base64")?;
    let tmp = to.with_extension("incoming");
    std::fs::remove_dir_all(&tmp).ok();
    std::fs::create_dir_all(tmp.join("w"))?;
    let file = tmp.join("files.tar");
    std::fs::write(&file, tar)?;
    let (f, w) = (file.to_string_lossy(), tmp.join("w"));
    let unpacked = ok(r, "tar", &["-xf", f.as_ref(), "-C", w.to_string_lossy().as_ref()]);
    if unpacked.is_ok() {
        keep(&w, globs, to);
    }
    std::fs::remove_dir_all(&tmp).ok();
    unpacked.map(|_| ())
}

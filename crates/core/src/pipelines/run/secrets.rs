use super::{what, write_log, End};
use crate::config::Fleet;
use crate::forge::git;
use crate::pipelines::kept::all_files;
use crate::pipelines::runs::{self, Run, StepRun};
use crate::pipelines::spec::Step;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::{Context, Result};
use std::io::Write;
use std::path::{Path, PathBuf};

pub(super) fn no_secrets(
    ctx: &Ctx,
    r: &dyn Runner,
    f: &Fleet,
    home: &Path,
    (run, s): (&Run, &StepRun),
) -> Result<Option<End>> {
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

pub(super) fn secrets(ctx: &Ctx, step: &Step) -> Result<(String, Vec<String>)> {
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

pub(super) fn secrets_file(ctx: &Ctx, run: &Run, step: &str, text: &str) -> Result<PathBuf> {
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

pub(super) fn names_set(run: &str) -> String {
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

pub(super) fn scrub(log: &Path, values: &[String]) {
    let Ok(text) = std::fs::read_to_string(log) else { return };
    let clean = values
        .iter()
        .filter(|v| v.len() >= 4)
        .fold(text.clone(), |t, v| t.replace(v.as_str(), "***"));
    if clean != text {
        std::fs::write(log, clean).ok();
    }
}

pub(super) fn holds_secret(kept: &Path, values: &[String]) -> Option<String> {
    let values: Vec<&[u8]> = values.iter().filter(|v| v.len() >= 4).map(String::as_bytes).collect();
    if values.is_empty() {
        return None;
    }
    let mut all = vec![];
    all_files(kept, kept, &mut all);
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

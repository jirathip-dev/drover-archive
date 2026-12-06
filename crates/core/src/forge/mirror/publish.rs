use super::{alert, budget, record_path, records};
use crate::backup::s3::enc;
use crate::config::{Config, Fleet, Mirror};
use crate::events::{emit, Event, Json};
use crate::runner::{argv, Runner};
use crate::Ctx;
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};

const TAIL: usize = 300;

pub(super) fn releases(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (f, m): (&Fleet, &Mirror),
    (tags, events): (&[String], &[Event]),
) -> Result<()> {
    let (Some(api), Some(root)) = (m.release_api.as_deref(), f.releases_dir()) else {
        return Ok(());
    };
    let fleet = f.name.as_str();
    let done = records(ctx, fleet).at(&m.name).at("released").clone();
    let todo: Vec<(&str, Vec<PathBuf>)> = tags
        .iter()
        .filter(|t| m.publishes(t))
        .map(|t| (t.as_str(), files(&root.join(t))))
        .filter(|(t, fs)| !fs.is_empty() && done.at(*t) != &json!(names(fs)))
        .collect();
    if todo.is_empty() {
        return Ok(());
    }
    let token = match token(ctx, m) {
        Ok(t) => t,
        Err(e) => return no_token(ctx, cfg, out, events, (fleet, m), &e),
    };
    let check = m.public.then(|| crate::hygiene::patterns(ctx, cfg, fleet)).flatten();
    let lab = Gitlab {
        r,
        api: api.trim_end_matches('/'),
        token: &token,
        package: fleet,
    };
    for (tag, files) in todo {
        if budget(r).is_none() {
            writeln!(
                out,
                "{fleet} mirror {}: no time left in the pass; the next one publishes",
                m.name
            )?;
            break;
        }
        let notes = notes(tag, &files);
        if let Some(p) = check.as_ref().and_then(|c| notes.lines().find_map(|l| c.find(l))) {
            let why = crate::hygiene::why(&format!("mirror {}", m.name), &format!("release {tag}'s notes"), &p);
            note(ctx, (fleet, &m.name), Err(&why));
            let d = json!({"key": format!("{}:release:{tag}:{p}", m.name), "mirror": m.name, "tag": tag,
                "pattern": p, "reason": why});
            alert(ctx, cfg, out, events, (fleet, "mirror-leak"), d)?;
            continue;
        }
        let sent = lab.publish(tag, &files, &notes);
        report(ctx, cfg, out, events, (fleet, m), (tag, &files, &token), sent)?;
    }
    Ok(())
}

fn no_token(
    ctx: &Ctx,
    cfg: &Config,
    out: &mut dyn Write,
    events: &[Event],
    (fleet, m): (&str, &Mirror),
    e: &anyhow::Error,
) -> Result<()> {
    let e = format!("{e:#}");
    note(ctx, (fleet, &m.name), Err(&e));
    let reason = format!("mirror {}: no release published: {e}", m.name);
    let d = json!({"key": format!("{}:{e}", m.name), "mirror": m.name, "error": e, "reason": reason});
    alert(ctx, cfg, out, events, (fleet, "mirror-release-failed"), d)
}

fn report(
    ctx: &Ctx,
    cfg: &Config,
    out: &mut dyn Write,
    events: &[Event],
    (fleet, m): (&str, &Mirror),
    (tag, files, token): (&str, &[PathBuf], &str),
    sent: Result<Vec<String>>,
) -> Result<()> {
    match sent {
        Ok(sent) => {
            note(ctx, (fleet, &m.name), Ok((tag, &names(files))));
            writeln!(
                out,
                "{fleet} mirror {}: release {tag} has its {} files",
                m.name,
                files.len()
            )?;
            let d = json!({"mirror": m.name, "tag": tag, "uploaded": sent});
            emit(
                &ctx.state,
                cfg,
                Event::new(ctx.now, fleet, None, "mirror-released", d).passive(),
            )?;
            Ok(())
        }
        Err(e) => {
            let e = format!("{e:#}").replace(token, "***");
            note(ctx, (fleet, &m.name), Err(&e));
            let reason = format!("mirror {}: release {tag} failed: {e}", m.name);
            let d = json!({"key": format!("{}:{tag}:{e}", m.name), "mirror": m.name, "tag": tag,
                "error": e, "reason": reason});
            alert(ctx, cfg, out, events, (fleet, "mirror-release-failed"), d)
        }
    }
}

fn token(ctx: &Ctx, m: &Mirror) -> Result<String> {
    let name = m
        .release_secret()
        .ok_or_else(|| anyhow!("release_token names no secret"))?;
    let path = crate::secret::path(ctx, name);
    match crate::secret::file(&path)? {
        Some(v) if !v.trim().is_empty() => Ok(v.trim().to_string()),
        _ => bail!("secret {name} is not set: `drover secret request`"),
    }
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut all: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| e.path())
        .collect();
    all.sort();
    all
}

fn name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn names(files: &[PathBuf]) -> Vec<String> {
    files.iter().map(|p| name(p)).collect()
}

fn notes(tag: &str, files: &[PathBuf]) -> String {
    let sums = files
        .iter()
        .find(|p| name(p) == crate::forge::releases::SUMS)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map_or_else(String::new, |s| format!("\n```\n{}\n```\n", s.trim_end()));
    let list: String = names(files).iter().map(|n| format!("- {n}\n")).collect();
    format!("{tag}\n\n{list}{sums}")
}

fn note(ctx: &Ctx, (fleet, mirror): (&str, &str), o: std::result::Result<(&str, &[String]), &str>) {
    let mut all = records(ctx, fleet);
    let mut m = all.at(mirror).clone();
    match o {
        Ok((tag, files)) => {
            let mut done = m.at("released").clone();
            done.put(tag, json!(files));
            m.put("released", done);
            m.put("release", json!(tag));
            m.put("release_error", Value::Null);
        }
        Err(e) => {
            m.put("release_error", json!(e));
        }
    }
    all.put(mirror, m);
    crate::gh::store(&record_path(ctx, fleet), &all).ok();
}

fn tail(s: &str) -> String {
    let s = s.trim();
    let cut = s.char_indices().rev().nth(TAIL).map_or(0, |(i, _)| i);
    s.get(cut..).unwrap_or_default().to_string()
}

struct Gitlab<'a> {
    r: &'a dyn Runner,
    api: &'a str,
    token: &'a str,
    package: &'a str,
}

impl Gitlab<'_> {
    fn call(&self, method: &str, path: &str, extra: &[String]) -> Result<(u16, String, String)> {
        let url = format!("{}/{path}", self.api);
        let limit = budget(self.r).ok_or_else(|| anyhow!("{method} {url}: no time left in the pass"))?;
        let mut a = argv(&["-sS", "-X", method, "-K", "-", "-w", "\n%{http_code}"]);
        a.extend_from_slice(extra);
        a.push(url.clone());
        let conf = format!("header = \"PRIVATE-TOKEN: {}\"\n", crate::usage::q(self.token));
        let o = self.r.run_for("curl", &a, &conf, limit)?;
        if o.code != 0 {
            bail!("{method} {url}: curl exit {}: {}", o.code, tail(&o.stderr));
        }
        let (body, code) = o.stdout.rsplit_once('\n').unwrap_or(("", o.stdout.as_str()));
        Ok((code.trim().parse().unwrap_or_default(), body.to_string(), url))
    }

    fn ok(&self, method: &str, path: &str, extra: &[String]) -> Result<String> {
        let (code, body, url) = self.call(method, path, extra)?;
        if !(200..300).contains(&code) {
            bail!("{method} {url}: HTTP {code}: {}", tail(&body));
        }
        Ok(body)
    }

    fn json(v: &Value) -> Vec<String> {
        argv(&["-H", "Content-Type: application/json", "--data-binary", &v.to_string()])
    }

    fn publish(&self, tag: &str, files: &[PathBuf], notes: &str) -> Result<Vec<String>> {
        let t = enc(tag);
        let (code, body, url) = self.call("GET", &format!("releases/{t}"), &[])?;
        let have: BTreeSet<String> = match code {
            404 => {
                let new = json!({"tag_name": tag, "name": tag, "description": notes});
                self.ok("POST", "releases", &Self::json(&new))?;
                BTreeSet::new()
            }
            200..=299 => {
                let v: Value = serde_json::from_str(&body).unwrap_or_default();
                let links = v.at("assets").at("links").as_array().cloned().unwrap_or_default();
                links
                    .iter()
                    .filter_map(|l| l.at("name").as_str().map(String::from))
                    .collect()
            }
            _ => bail!("GET {url}: HTTP {code}: {}", tail(&body)),
        };
        let mut sent = vec![];
        for p in files {
            let n = name(p);
            if have.contains(&n) {
                continue;
            }
            let pkg = format!("packages/generic/{}/{t}/{}", enc(self.package), enc(&n));
            self.ok("PUT", &pkg, &argv(&["--upload-file", &p.to_string_lossy()]))?;
            let link = json!({"name": n, "url": format!("{}/{pkg}", self.api), "link_type": "package"});
            self.ok("POST", &format!("releases/{t}/assets/links"), &Self::json(&link))?;
            sent.push(n);
        }
        Ok(sent)
    }
}

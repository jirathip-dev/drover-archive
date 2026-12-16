use super::git;
use super::releases::SUMS;
use crate::ci::host::Host;
use crate::config::{Config, Fleet, Mirror, ReleaseKind};
use crate::events::{emit, of_kind, working, Event};
use crate::runner::{argv, Runner};
use crate::Ctx;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Default)]
pub(super) struct SyncedTags {
    pub pushed: Vec<String>,
    pub present: BTreeSet<String>,
}

pub(super) fn after_push(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (home, f, m): (&Path, &Fleet, &Mirror),
    synced: &SyncedTags,
) -> Result<()> {
    if f.release_mode().mirror_name() == Some(m.name.as_str()) {
        dispatch_named_mirror(ctx, cfg, r, out, (f, m), synced)?;
    }
    if f.release_mode() == ReleaseKind::Local && m.publish_releases {
        publish_local_releases(ctx, cfg, r, out, (home, f, m), synced)?;
    }
    Ok(())
}

fn dispatch_named_mirror(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (f, m): (&Fleet, &Mirror),
    synced: &SyncedTags,
) -> Result<()> {
    let fleet = f.name.as_str();
    let events = working(&ctx.state)?;
    let dispatched: BTreeSet<String> = of_kind(&events, &["release-dispatched"])
        .into_iter()
        .filter(|e| e.fleet == fleet && e.str("mirror") == Some(m.name.as_str()))
        .filter_map(|e| e.str("tag").map(String::from))
        .collect();
    let mut queued: Vec<String> = Vec::new();
    for tag in &synced.pushed {
        if !dispatched.contains(tag) && !queued.contains(tag) {
            queued.push(tag.clone());
        }
    }
    for e in of_kind(&events, &["release-dispatch-failed"]) {
        if e.fleet != fleet || e.str("mirror") != Some(m.name.as_str()) {
            continue;
        }
        let Some(tag) = e.str("tag") else { continue };
        if synced.present.contains(tag) && !dispatched.contains(tag) && !queued.iter().any(|t| t == tag) {
            queued.push(tag.to_string());
        }
    }
    for tag in queued {
        match crate::ci::dispatch_release(ctx, r, f, &m.name, &tag) {
            Ok(()) => {
                let d = json!({
                    "mirror": m.name,
                    "tag": tag,
                    "runner": f.release_runner,
                    "workflow": m.release_workflow,
                });
                emit(
                    &ctx.state,
                    cfg,
                    Event::new(ctx.now, fleet, None, "release-dispatched", d).passive(),
                )?;
                writeln!(out, "{fleet} mirror {}: dispatched release for {tag}", m.name)?;
            }
            Err(e) => {
                let err = crate::lanes::mask(&format!("{e:#}"));
                let reason = format!("mirror {}: release dispatch for {tag} failed: {err}", m.name);
                let d = json!({
                    "mirror": m.name,
                    "tag": tag,
                    "error": err,
                    "reason": reason,
                });
                emit(
                    &ctx.state,
                    cfg,
                    Event::new(ctx.now, fleet, None, "release-dispatch-failed", d).passive(),
                )?;
                writeln!(out, "{fleet} mirror {}: {reason}", m.name)?;
            }
        }
    }
    Ok(())
}

struct Staged {
    tag: String,
    files: Vec<(String, PathBuf)>,
    sums_sha: String,
}

fn staged(f: &Fleet, m: &Mirror) -> Vec<Staged> {
    if f.release_mode() != ReleaseKind::Local || !m.publish_releases {
        return Vec::new();
    }
    let Some(Ok(rd)) = f.releases_dir().map(std::fs::read_dir) else {
        return Vec::new();
    };
    let mut all: Vec<Staged> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .filter(|(name, _)| !name.starts_with('.'))
        .filter_map(|(tag, dir)| {
            let sums = std::fs::read(dir.join(SUMS)).ok()?;
            let files = release_files(&dir);
            files.iter().any(|(n, _)| n == SUMS).then(|| Staged {
                tag,
                files,
                sums_sha: crate::devices::sha256(&sums),
            })
        })
        .collect();
    all.sort_by(|a, b| a.tag.cmp(&b.tag));
    all
}

pub(super) fn unpublished(ctx: &Ctx, f: &Fleet, m: &Mirror, ours: &BTreeSet<String>) -> Vec<String> {
    let mut all = staged(f, m);
    all.retain(|s| ours.contains(&s.tag));
    if all.is_empty() {
        return Vec::new();
    }
    let events = working(&ctx.state).unwrap_or_default();
    all.into_iter()
        .filter(|s| {
            !already_mirrored(&events, &f.name, &m.name, &s.tag, &s.sums_sha)
                && !leak_held(&events, &f.name, &m.name, &s.tag)
        })
        .map(|s| s.tag)
        .collect()
}

fn publish_local_releases(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (home, f, m): (&Path, &Fleet, &Mirror),
    synced: &SyncedTags,
) -> Result<()> {
    let mut all = staged(f, m);
    all.retain(|s| synced.present.contains(&s.tag));
    if all.is_empty() {
        return Ok(());
    }
    let events = working(&ctx.state)?;
    for s in all {
        publish_one_tag(ctx, cfg, r, out, (home, f, m), (&s, &events))?;
    }
    Ok(())
}

fn publish_one_tag(
    ctx: &Ctx,
    cfg: &Config,
    r: &dyn Runner,
    out: &mut dyn Write,
    (home, f, m): (&Path, &Fleet, &Mirror),
    (s, events): (&Staged, &[Event]),
) -> Result<()> {
    let (tag, files, sums_sha) = (s.tag.as_str(), &s.files, &s.sums_sha);
    let fleet = f.name.as_str();
    if already_mirrored(events, fleet, &m.name, tag, sums_sha) {
        return Ok(());
    }
    let asset_names: Vec<String> = files.iter().map(|(n, _)| n.clone()).collect();
    let notes = git::tag_message(r, home, tag).unwrap_or_else(|| format!("Release {tag}"));
    if m.public {
        if let Some((at, pattern)) = leak_hit(ctx, cfg, fleet, tag, &notes, &asset_names) {
            let why = crate::hygiene::why(&format!("mirror {}", m.name), &at, &pattern);
            let d = json!({
                "mirror": m.name, "tag": tag, "code": crate::hygiene::CODE, "pattern": pattern, "reason": why,
            });
            emit_passive(ctx, cfg, fleet, "release-mirror-failed", d)?;
            writeln!(out, "{fleet} mirror {}: {why}", m.name)?;
            return Ok(());
        }
    }
    match publish_github(ctx, r, m, (tag, &notes, files)) {
        Ok(url) => {
            let d = json!({
                "mirror": m.name, "tag": tag, "assets": asset_names, "url": url, "sums_sha": sums_sha,
            });
            emit_passive(ctx, cfg, fleet, "release-mirrored", d)?;
            writeln!(
                out,
                "{fleet} mirror {}: mirrored release {tag} ({}): {url}",
                m.name,
                asset_names.join(", ")
            )?;
        }
        Err(e) => {
            let err = crate::lanes::mask(&format!("{e:#}"));
            let reason = format!("mirror {}: release {tag} mirror failed: {err}", m.name);
            let d = json!({
                "mirror": m.name, "tag": tag, "assets": asset_names, "error": err, "reason": reason,
            });
            emit_passive(ctx, cfg, fleet, "release-mirror-failed", d)?;
            writeln!(out, "{fleet} mirror {}: {reason}", m.name)?;
        }
    }
    Ok(())
}

fn emit_passive(ctx: &Ctx, cfg: &Config, fleet: &str, kind: &str, d: Value) -> Result<()> {
    emit(&ctx.state, cfg, Event::new(ctx.now, fleet, None, kind, d).passive())
}

fn release_files(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .filter(|(n, _)| !n.starts_with('.'))
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

fn already_mirrored(events: &[Event], fleet: &str, mirror: &str, tag: &str, sums_sha: &str) -> bool {
    of_kind(events, &["release-mirrored"]).into_iter().any(|e| {
        e.fleet == fleet
            && e.str("mirror") == Some(mirror)
            && e.str("tag") == Some(tag)
            && e.str("sums_sha").is_none_or(|s| s == sums_sha)
    })
}

fn leak_held(events: &[Event], fleet: &str, mirror: &str, tag: &str) -> bool {
    of_kind(events, &["release-mirror-failed"]).into_iter().any(|e| {
        e.fleet == fleet
            && e.str("mirror") == Some(mirror)
            && e.str("tag") == Some(tag)
            && e.str("code") == Some(crate::hygiene::CODE)
    })
}

fn leak_hit(
    ctx: &Ctx,
    cfg: &Config,
    fleet: &str,
    tag: &str,
    notes: &str,
    assets: &[String],
) -> Option<(String, String)> {
    let check = crate::hygiene::patterns(ctx, cfg, fleet)?;
    if let Some(p) = check.find(tag) {
        return Some((format!("release tag {tag}"), p));
    }
    if let Some(p) = check.find(notes) {
        return Some((format!("release {tag} notes"), p));
    }
    for name in assets {
        if let Some(p) = check.find(name) {
            return Some((format!("release {tag} asset {name}"), p));
        }
    }
    None
}

fn last_err(stderr: &str) -> &str {
    stderr
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map_or("", str::trim)
}

fn publish_github(
    ctx: &Ctx,
    r: &dyn Runner,
    m: &Mirror,
    (tag, notes, files): (&str, &str, &[(String, PathBuf)]),
) -> Result<String> {
    let ci =
        crate::ci::of(ctx, r, m).with_context(|| format!("mirror {} ({}) is not a GitHub mirror", m.name, m.url))?;
    if ci.call.project.host != Host::Github {
        bail!(
            "mirror {}: publish_releases is supported on GitHub mirrors only",
            m.name
        );
    }
    let repo = ci.call.project.path.clone();
    let call_wait = Duration::from_secs(r.limits().mirror_call_secs);
    let push_wait = Duration::from_secs(r.limits().mirror_push_secs);
    let fallback_url = format!("https://github.com/{repo}/releases/tag/{tag}");

    let view_args = argv(&["release", "view", tag, "--repo", &repo, "--json", "url,assets"]);
    let view = ci.call.run_for(&view_args, call_wait)?;
    if view.code == 124 {
        bail!("gh release view {tag}: no answer in {}s", call_wait.as_secs());
    }
    if view.code == 0 {
        return upload_missing_assets(&ci.call, (&repo, tag, &view.stdout, &fallback_url), files, push_wait);
    }
    create_github_release(&ci.call, (&repo, tag, notes, &fallback_url), files, push_wait)
}

fn upload_missing_assets(
    call: &crate::ci::call::Call<'_>,
    (repo, tag, stdout, fallback_url): (&str, &str, &str, &str),
    files: &[(String, PathBuf)],
    push_wait: Duration,
) -> Result<String> {
    let parsed: Value = serde_json::from_str(stdout).unwrap_or_default();
    let existing: BTreeSet<String> = parsed
        .get("assets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| a.get("name").and_then(Value::as_str).map(String::from))
        .collect();
    let missing: Vec<String> = files
        .iter()
        .filter(|(n, _)| !existing.contains(n))
        .map(|(_, p)| p.to_string_lossy().into_owned())
        .collect();
    if !missing.is_empty() {
        let mut up = argv(&["release", "upload", tag]);
        up.extend(missing);
        up.extend(argv(&["--repo", repo, "--clobber"]));
        let o = call.run_for(&up, push_wait)?;
        if o.code == 124 {
            bail!("gh release upload {tag}: no answer in {}s", push_wait.as_secs());
        }
        if o.code != 0 {
            bail!("gh release upload {tag} failed ({}): {}", o.code, last_err(&o.stderr));
        }
    }
    Ok(parsed
        .get("url")
        .and_then(Value::as_str)
        .filter(|u| !u.is_empty())
        .map_or_else(|| fallback_url.to_string(), String::from))
}

fn create_github_release(
    call: &crate::ci::call::Call<'_>,
    (repo, tag, notes, fallback_url): (&str, &str, &str, &str),
    files: &[(String, PathBuf)],
    push_wait: Duration,
) -> Result<String> {
    let mut create = argv(&["release", "create", tag]);
    for (_, p) in files {
        create.push(p.to_string_lossy().into_owned());
    }
    create.extend(argv(&["--repo", repo, "--title", tag, "--notes", notes]));
    if tag.starts_with("build-staging-") {
        create.push("--prerelease".into());
    }
    let o = call.run_for(&create, push_wait)?;
    if o.code == 124 {
        bail!("gh release create {tag}: no answer in {}s", push_wait.as_secs());
    }
    if o.code != 0 {
        bail!("gh release create {tag} failed ({}): {}", o.code, last_err(&o.stderr));
    }
    Ok(o.stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| l.starts_with("http"))
        .map_or_else(|| fallback_url.to_string(), String::from))
}

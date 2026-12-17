use crate::api::{CommitView, DiffHunk, FileDiff};
use crate::config::Fleet;
use crate::runner::Runner;
use crate::serve::Ctx;
use blocks_core as k;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::json;

const GENERATED: [&str; 2] = [".snap", ".d.ts"];

fn word(w: &impl Serialize) -> Option<String> {
    serde_json::to_value(w).ok()?.as_str().map(String::from)
}

fn file(d: k::Diff) -> FileDiff {
    let generated = d.trimmed.is_none() && GENERATED.iter().any(|x| d.file.ends_with(x));
    let trimmed = if generated {
        Some("generated".into())
    } else {
        d.trimmed.as_ref().and_then(word)
    };
    let hunk = |h: k::Hunk| DiffHunk {
        at: h.at,
        old: h.old,
        new: h.new,
        lines: h.lines,
    };
    FileDiff {
        status: d.status.as_ref().and_then(word).unwrap_or_else(|| "modified".into()),
        adds: d.added.unwrap_or_default(),
        dels: d.removed.unwrap_or_default(),
        hunks: if trimmed.is_none() {
            d.hunks.into_iter().map(hunk).collect()
        } else {
            vec![]
        },
        trimmed,
        from: d.from,
        file: d.file,
    }
}

pub(super) fn parse(text: &str) -> Vec<FileDiff> {
    k::Diff::parse(text).into_iter().map(file).collect()
}

fn hex(sha: &str) -> bool {
    (4..=64).contains(&sha.len()) && sha.chars().all(|c| c.is_ascii_hexdigit())
}

fn kept<T: Serialize + DeserializeOwned>(
    ctx: &Ctx,
    r: &dyn Runner,
    (f, key): (&Fleet, &str),
    args: &[&str],
    of: impl FnOnce(&str) -> T,
) -> Option<T> {
    let at = ctx
        .state
        .with_file_name("diffs")
        .join(&f.name)
        .join(format!("{key}.json"));
    if let Some(v) = std::fs::read(&at).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
        return Some(v);
    }
    let dir = f.forge_dir()?.to_string_lossy().into_owned();
    let text = crate::runner::ok(r, "git", &[&["-C", dir.as_str()], args].concat()).ok()?;
    let v = of(&text);
    if let (Some(d), Ok(b)) = (at.parent(), serde_json::to_vec(&v)) {
        drop(std::fs::create_dir_all(d).and_then(|()| std::fs::write(&at, b)));
    }
    Some(v)
}

pub(super) fn pr(ctx: &Ctx, r: &dyn Runner, f: &Fleet, base: &str, sha: &str) -> Option<Vec<FileDiff>> {
    if !hex(sha) || base.starts_with('-') {
        return None;
    }
    let range = format!("{base}...{sha}");
    kept(
        ctx,
        r,
        (f, &format!("pr-{sha}")),
        &["diff", "--no-color", "--no-ext-diff", "-M", &range],
        parse,
    )
}

pub(in crate::serve) fn commit(ctx: &Ctx, r: &dyn Runner, f: &Fleet, sha: &str) -> Option<CommitView> {
    if !hex(sha) {
        return None;
    }
    let args = [
        "show",
        "--no-color",
        "--no-ext-diff",
        "-M",
        "--diff-merges=first-parent",
        "--format=%s",
        sha,
    ];
    let read = kept(ctx, r, (f, sha), &args, |text| {
        let subject = text.lines().next().unwrap_or_default().to_string();
        json!({"subject": subject, "files": parse(text)})
    });
    Some(CommitView {
        fleet: f.name.clone(),
        sha: sha.into(),
        subject: read
            .as_ref()
            .and_then(|v| v["subject"].as_str())
            .unwrap_or_default()
            .into(),
        files: read.and_then(|v| serde_json::from_value(v.get("files")?.clone()).ok()),
    })
}

pub(super) fn block(i: usize, f: &FileDiff) -> k::Block {
    let hunks: Vec<k::Hunk> = (f.hunks.iter())
        .map(|h| k::Hunk {
            at: h.at.clone(),
            lines: h.lines.clone(),
            old: h.old,
            new: h.new,
        })
        .collect();
    let mut d = k::Diff::new(f.file.as_str(), hunks)
        .id(format!("diff-{i}"))
        .added(f.adds)
        .removed(f.dels);
    d.from.clone_from(&f.from);
    d.status = serde_json::from_value(json!(f.status)).ok();
    d.trimmed = f.trimmed.as_ref().and_then(|t| serde_json::from_value(json!(t)).ok());
    d.folded = (d.trimmed.is_none() && !d.hunks.is_empty()).then_some(false);
    k::Block::Diff(Box::new(d))
}

pub(super) fn blocks(files: Option<&[FileDiff]>) -> Vec<k::Block> {
    match files {
        None => vec![crate::serve::kit::text(
            "diff-none",
            "The diff is not read yet: it shows here once read.",
        )],
        Some([]) => vec![crate::serve::kit::text("diff-none", "No file changed.")],
        Some(files) => files.iter().enumerate().map(|(i, f)| block(i, f)).collect(),
    }
}

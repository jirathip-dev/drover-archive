use crate::forge::git::{self, GitError};
use crate::runner::Runner;
use serde::Deserialize;
use std::path::Path;

pub(crate) const FILE: &str = ".drover/artifacts.toml";
const DEFAULT_MAX_FILE_MB: u64 = 5;
const MAX_SHOWN: usize = 20;

const FOLDERS: [&str; 11] = [
    "DerivedData/",
    "Intermediates.noindex/",
    "Build/Products/",
    "out/",
    "target/",
    ".build/",
    "node_modules/",
    "dist/",
    "build/",
    "__pycache__/",
    ".next/",
];

const EXTENSIONS: [(&str, &str); 10] = [
    (".o", "*.o"),
    (".d", "*.d"),
    (".a", "*.a"),
    (".dylib", "*.dylib"),
    (".so", "*.so"),
    (".swiftmodule", "*.swiftmodule"),
    (".swiftdoc", "*.swiftdoc"),
    (".swiftsourceinfo", "*.swiftsourceinfo"),
    (".xcresult", "*.xcresult"),
    (".pyc", "*.pyc"),
];

const BUNDLES: [(&str, &str); 2] = [(".xcresult", "*.xcresult"), (".swiftmodule", "*.swiftmodule")];
const NAMES: [&str; 1] = [".DS_Store"];

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    allow: Vec<String>,
    max_file_mb: Option<u64>,
}

struct Hit {
    path: String,
    reason: String,
}

fn has_folder(path: &str, folder: &str) -> bool {
    path.starts_with(folder)
        || path
            .match_indices(folder)
            .any(|(i, _)| i > 0 && path.as_bytes().get(i - 1) == Some(&b'/'))
}

pub(crate) fn matched_pattern(path: &str) -> Option<&'static str> {
    for folder in FOLDERS {
        if has_folder(path, folder) {
            return Some(folder);
        }
    }
    let file = path.rsplit('/').next().unwrap_or(path);
    for name in NAMES {
        if file == name {
            return Some(name);
        }
    }
    for (ext, pat) in EXTENSIONS {
        if file.ends_with(ext) {
            return Some(pat);
        }
    }
    for (ext, pat) in BUNDLES {
        if path.split('/').any(|seg| seg.ends_with(ext)) {
            return Some(pat);
        }
    }
    None
}

fn format_mb(bytes: u64) -> String {
    let tenths = bytes.saturating_mul(10).div_ceil(1 << 20);
    format!("{}.{} MB", tenths / 10, tenths % 10)
}

fn load_config(r: &dyn Runner, dir: &Path, head: &str) -> Result<Result<Config, String>, GitError> {
    if !git::has_path(r, dir, head, FILE) {
        return Ok(Ok(Config::default()));
    }
    let text = git::show_file(r, dir, head, FILE)?;
    Ok(toml::from_str(&text).map_err(|e| format!("{FILE} at {head:.7}: {e}")))
}

fn format_refusal(hits: &[Hit]) -> String {
    let total = hits.len();
    let mut lines: Vec<String> = hits
        .iter()
        .take(MAX_SHOWN)
        .map(|h| format!("  `{}` ({})", h.path, h.reason))
        .collect();
    if let Some(more) = total.checked_sub(MAX_SHOWN).filter(|&n| n > 0) {
        lines.push(format!("  ... and {more} more"));
    }
    let item = if total == 1 { "it" } else { "them" };
    format!(
        "the PR adds build output or oversize files ({total}):\n{}\n\
         Fix: untrack {item} (`git rm -r --cached <path>`), add to `.gitignore`, commit, push \
         (or allow a real exception in `{FILE}`)",
        lines.join("\n")
    )
}

/// Refusal reason when `base..head` adds build output or oversize files, or `.drover/artifacts.toml` at `head` fails to load; None when clean.
pub fn check(r: &dyn Runner, dir: &Path, (base, head): (&str, &str)) -> Result<Option<String>, GitError> {
    let cfg = match load_config(r, dir, head)? {
        Ok(c) => c,
        Err(why) => return Ok(Some(why)),
    };
    let added = git::added_blobs(r, dir, (base, head))?;
    if added.is_empty() {
        return Ok(None);
    }
    let max_mb = cfg.max_file_mb.unwrap_or(DEFAULT_MAX_FILE_MB);
    let cap_bytes = max_mb.saturating_mul(1 << 20);
    let allowed = |p: &str| {
        cfg.allow
            .iter()
            .any(|g| crate::config::glob(g.as_bytes(), p.as_bytes()))
    };
    let mut hits = vec![];
    let mut to_size = vec![];
    for blob in added {
        if allowed(&blob.path) {
            continue;
        }
        if let Some(pat) = matched_pattern(&blob.path) {
            hits.push(Hit {
                path: blob.path,
                reason: format!("matches `{pat}`"),
            });
        } else if cap_bytes > 0 {
            if let Some(oid) = blob.oid {
                to_size.push((blob.path, oid));
            }
        }
    }
    if !to_size.is_empty() {
        let oids: Vec<&str> = to_size.iter().map(|(_, oid)| oid.as_str()).collect();
        let sizes = git::blob_sizes(r, dir, &oids)?;
        for ((path, _), size) in to_size.into_iter().zip(sizes) {
            if let Some(bytes) = size.filter(|&b| b > cap_bytes) {
                hits.push(Hit {
                    path,
                    reason: format!("{}, over {max_mb} MB cap", format_mb(bytes)),
                });
            }
        }
    }
    if hits.is_empty() {
        return Ok(None);
    }
    hits.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Some(format_refusal(&hits)))
}

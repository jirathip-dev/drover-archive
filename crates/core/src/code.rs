use crate::config::Config;
use crate::runner::{argv, ok, Runner};
use crate::Ctx;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;

/// A fleet's code size at its integration head `sha`: lines of tracked text files, in all and by language.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct Size {
    pub sha: String,
    pub total_lines: u64,
    pub by_language: BTreeMap<String, u64>,
}

const LANGUAGES: [(&str, &str); 52] = [
    ("rs", "rust"),
    ("ts", "typescript"),
    ("tsx", "typescript"),
    ("mts", "typescript"),
    ("cts", "typescript"),
    ("js", "javascript"),
    ("jsx", "javascript"),
    ("mjs", "javascript"),
    ("cjs", "javascript"),
    ("py", "python"),
    ("go", "go"),
    ("swift", "swift"),
    ("kt", "kotlin"),
    ("kts", "kotlin"),
    ("java", "java"),
    ("c", "c"),
    ("h", "c"),
    ("cc", "c++"),
    ("cpp", "c++"),
    ("cxx", "c++"),
    ("hpp", "c++"),
    ("m", "objective-c"),
    ("cs", "c#"),
    ("rb", "ruby"),
    ("php", "php"),
    ("lua", "lua"),
    ("ex", "elixir"),
    ("exs", "elixir"),
    ("hs", "haskell"),
    ("scala", "scala"),
    ("dart", "dart"),
    ("zig", "zig"),
    ("vue", "vue"),
    ("svelte", "svelte"),
    ("sh", "shell"),
    ("bash", "shell"),
    ("zsh", "shell"),
    ("sql", "sql"),
    ("html", "html"),
    ("htm", "html"),
    ("css", "css"),
    ("scss", "css"),
    ("md", "markdown"),
    ("toml", "toml"),
    ("yaml", "yaml"),
    ("yml", "yaml"),
    ("json", "json"),
    ("xml", "xml"),
    ("nix", "nix"),
    ("proto", "protobuf"),
    ("tf", "terraform"),
    ("graphql", "graphql"),
];

const LOCKS: [&str; 12] = [
    "Cargo.lock",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "Gemfile.lock",
    "poetry.lock",
    "uv.lock",
    "composer.lock",
    "go.sum",
    "Package.resolved",
    "flake.lock",
];

const VENDORED: [&str; 6] = [
    "vendor/",
    "vendored/",
    "third_party/",
    "third-party/",
    "Pods/",
    "Carthage/",
];

fn key(fleet: &str) -> String {
    format!("code:{fleet}")
}

/// `fleet`'s last count from state, `None` before its first.
pub fn cached(ctx: &Ctx, fleet: &str) -> Option<Size> {
    crate::db::get(&ctx.state, &key(fleet)).map(|(_, s)| s)
}

/// `tick`, after its drive pass: `drover code-count <fleet>` started detached for each fleet never counted or whose integration head moved (a merge), so no merge waits on it.
pub fn tick(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write) {
    for (fleet, f) in &cfg.fleet {
        let local = f.local_path().to_string_lossy().into_owned();
        let head = ok(
            r,
            "git",
            &["-C", &local, "rev-parse", &format!("origin/{}", f.integration)],
        );
        let due = match (cached(ctx, fleet), head) {
            (None, _) => true,
            (Some(c), Ok(head)) => c.sha != head.trim(),
            (Some(_), Err(_)) => false,
        };
        let log = ctx.state.with_file_name(format!("code-{fleet}.log"));
        if let Err(e) = due
            .then(|| r.detach(&ctx.exe, &argv(&["code-count", fleet]), &log))
            .transpose()
        {
            writeln!(out, "{fleet} code size: count not started: {e:#}").ok();
        }
    }
}

fn counted(path: &str, generated: &[String]) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    let vendored = VENDORED
        .iter()
        .any(|v| path.starts_with(v) || path.contains(&format!("/{v}")));
    !(vendored
        || LOCKS.contains(&file)
        || crate::artifacts::matched_pattern(path).is_some()
        || crate::arch::any(generated, path))
}

fn language(path: &str) -> &'static str {
    let file = path.rsplit('/').next().unwrap_or(path);
    let ext = file.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    ext.and_then(|e| LANGUAGES.iter().find(|(x, _)| *x == e))
        .map_or("other", |(_, l)| l)
}

/// `drover code-count <fleet>`: count the integration head's tracked text lines by language (no generated, lock, vendored, build-output or binary file) and keep it in state with its sha.
pub fn count(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<()> {
    let f = cfg.fleet(fleet)?;
    let dir = f.local_path();
    crate::forge::git::fetch(r, &dir, "origin", &crate::clone::refspec(&f.integration))?;
    let local = dir.to_string_lossy().into_owned();
    let head = format!("origin/{}", f.integration);
    let sha = ok(r, "git", &["-C", &local, "rev-parse", &head])?.trim().to_string();
    let arch = format!("{sha}:.drover/arch.toml");
    let arch = ok(r, "git", &["-C", &local, "show", &arch]).unwrap_or_default();
    let generated = crate::arch::frozen_and_generated(&arch)?.1;
    let grep = r.run(
        "git",
        &argv(&["-C", &local, "grep", "-I", "-c", "-z", "-e", "", &sha, "--"]),
    )?;
    if grep.code > 1 {
        bail!("git grep at {sha}: {}", grep.stderr.trim());
    }
    let prefix = format!("{sha}:");
    let mut size = Size {
        sha: sha.clone(),
        ..Size::default()
    };
    for l in grep.stdout.lines() {
        let Some((path, n)) = l.split_once('\0') else { continue };
        let path = path.strip_prefix(&prefix).unwrap_or(path);
        let Ok(n) = n.trim().parse::<u64>() else { continue };
        if counted(path, &generated) {
            size.total_lines += n;
            *size.by_language.entry(language(path).into()).or_default() += n;
        }
    }
    crate::db::put(&ctx.state, &key(fleet), ctx.now, &size)?;
    writeln!(out, "{fleet} code size at {sha:.7}: {} lines", size.total_lines)?;
    Ok(())
}

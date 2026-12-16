use super::run::{Action, Target, Violation};
use super::sandbox::Sandbox;
use crate::runner::{argv, Runner};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The Bombadil release whose flags and `trace --json` lines this adapter speaks.
pub const VERSION: &str = "0.8.1";
const PACK: &str = include_str!("../../../../assets/explore/pack.ts");
const RESOLVER: &str = "MAP * ~NOTFOUND, EXCLUDE 127.0.0.1";

/// The pinned `bombadil` driving chrome-headless-shell at one origin, with drover's pack and the repo's own properties.
pub struct Bombadil<'a> {
    r: &'a dyn Runner,
    sb: &'a Sandbox,
    origin: String,
    spec: PathBuf,
    chrome: PathBuf,
}

/// What one trace holds: each property broken, first where it broke, and how many actions it took.
#[derive(Debug, Default)]
pub struct Trace {
    pub found: Vec<(String, Violation)>,
    pub actions: u64,
}

#[derive(Deserialize)]
struct Line {
    metadata: Meta,
}

#[derive(Deserialize)]
struct Meta {
    action: Option<Value>,
    state: Page,
    #[serde(default)]
    violations: Vec<Broken>,
}

#[derive(Deserialize)]
struct Page {
    url: String,
}

#[derive(Deserialize)]
struct Broken {
    name: String,
    violation: Value,
}

impl<'a> Bombadil<'a> {
    /// The adapter for the app at `url` in `sb`: refuses a `bombadil` that is not `VERSION`, then writes the pack, the entry and the browser wrapper into the sandbox.
    pub fn new(r: &'a dyn Runner, sb: &'a Sandbox, repo: &Path, url: &str, skip: &[String]) -> Result<Bombadil<'a>> {
        let v = r.run("bombadil", &argv(&["--version"]))?;
        if v.code != 0
            || !v
                .stdout
                .split_whitespace()
                .any(|w| w.trim_start_matches('v') == VERSION)
        {
            bail!(
                "bombadil {VERSION} is not installed (`bombadil --version`: {})",
                v.stdout.trim()
            );
        }
        let dir = sb.root.join("spec");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("pack.ts"), PACK)?;
        std::fs::write(dir.join("skip.json"), serde_json::to_string(skip)?)?;
        let mut entry = "export * from \"./pack.ts\";\n".to_string();
        let own = repo.join(".drover/explore.ts");
        if own.is_file() {
            entry += &format!(
                "export * from {};\n",
                serde_json::to_string(&own.display().to_string())?
            );
        }
        std::fs::write(dir.join("entry.ts"), entry)?;
        let chrome = dir.join("chrome");
        let sh = format!("#!/bin/sh\nexec chrome-headless-shell '--host-resolver-rules={RESOLVER}' \"$@\"\n");
        std::fs::write(&chrome, sh)?;
        std::fs::set_permissions(&chrome, std::fs::Permissions::from_mode(0o755))?;
        Ok(Bombadil {
            r,
            sb,
            origin: format!("http://127.0.0.1:{}{url}", sb.port),
            spec: dir.join("entry.ts"),
            chrome,
        })
    }

    fn browser(&self, verb: &str, flags: &[String], limit: Duration) -> Result<i32> {
        let mut a = argv(&["bombadil", "browser", verb, "--chrome-variant", "headless-shell"]);
        a.extend(flags.iter().cloned());
        a.extend([self.origin.clone(), self.spec.display().to_string()]);
        let o = self
            .sb
            .tool(self.r, &[("CHROME", self.chrome.display().to_string())], &a, limit)?;
        Ok(o.code)
    }

    /// Explore for `minutes` into the trace file `out`; exit 2 (violations) is data, any other failure an error.
    pub fn explore(&self, minutes: u64, out: &Path) -> Result<Trace> {
        let flags = [vec![format!("--time-limit={minutes}m")], path_flag(out)];
        let code = self.browser("test", &flags.concat(), cut(minutes))?;
        if ![0, 2].contains(&code) {
            bail!("bombadil browser test exited {code}");
        }
        self.read(out)
    }

    /// Bombadil's own shrink of `export`'s violation in `from` into `to`, for at most `minutes`; false when it found no shorter trace.
    pub fn shrink(&self, from: &Path, export: &str, minutes: u64, to: &Path) -> Result<bool> {
        let flags = [
            argv(&["--trace", &from.display().to_string(), "--property", export]),
            vec![format!("--time-limit={minutes}m")],
            path_flag(to),
        ];
        Ok(self.browser("shrink", &flags.concat(), cut(minutes))? == 0 && to.is_file())
    }

    /// Replay the stored trace `from` into `out` and read what broke on the way; a replay that diverged reads as far as it got.
    pub fn replay(&self, from: &Path, minutes: u64, out: &Path) -> Result<Trace> {
        let flags = [argv(&["--reproduce", &from.display().to_string()]), path_flag(out)];
        let code = self.browser("test", &flags.concat(), cut(minutes))?;
        if ![0, 2].contains(&code) && !out.is_file() {
            bail!("bombadil could not replay {} (exit {code})", from.display());
        }
        self.read(out)
    }

    /// The trace file `path` through `bombadil trace --json`.
    pub fn read(&self, path: &Path) -> Result<Trace> {
        let o = self
            .r
            .run("bombadil", &argv(&["trace", "--json", &path.display().to_string()]))?;
        if o.code != 0 {
            bail!("bombadil trace {}: {}", path.display(), o.stderr.trim());
        }
        parse(&o.stdout)
    }
}

fn cut(minutes: u64) -> Duration {
    Duration::from_secs(minutes.saturating_mul(120).max(60))
}

fn path_flag(p: &Path) -> Vec<String> {
    argv(&["--output-path", &p.display().to_string(), "--output-path-overwrite"])
}

/// `bombadil trace --json`'s lines as drover's violations, each with the actions that led to it.
pub fn parse(json_lines: &str) -> Result<Trace> {
    let mut t = Trace::default();
    let mut done: Vec<Action> = vec![];
    let mut typed_into = Target {
        role: "focused".into(),
        name: String::new(),
    };
    for (n, l) in json_lines.lines().filter(|l| l.contains("\"index\"")).enumerate() {
        let m = serde_json::from_str::<Line>(l)
            .with_context(|| format!("bombadil trace line {}", n + 1))?
            .metadata;
        let route = path_of(&m.state.url);
        let act = m.action.as_ref().and_then(|a| action(a, &route, &typed_into));
        t.actions += u64::from(m.action.is_some());
        let target = match &act {
            Some(Action::Tap { target }) => Some(target.clone()),
            _ => None,
        };
        typed_into = target.clone().unwrap_or(typed_into);
        done.extend(act);
        for b in m.violations {
            if t.found.iter().all(|(e, _)| *e != b.name) {
                let detail: String = b.violation.to_string().chars().take(400).collect();
                let v = Violation {
                    property: kebab(&b.name),
                    route: route.clone(),
                    target: target.clone(),
                    actions: done.clone(),
                    seed: 0,
                    detail,
                };
                t.found.push((b.name, v));
            }
        }
    }
    Ok(t)
}

fn action(a: &Value, route: &str, typed_into: &Target) -> Option<Action> {
    let key = |code: u64| match code {
        8 => "Backspace".into(),
        9 => "Tab".into(),
        13 => "Enter".into(),
        27 => "Escape".into(),
        c => format!("code {c}"),
    };
    let tap = |f: &Value| {
        let s = |k: &str| f.get(k).and_then(Value::as_str).map(str::to_string);
        Action::Tap {
            target: Target {
                role: s("role").or_else(|| s("tag")).unwrap_or_default(),
                name: s("accessible_name")
                    .or_else(|| s("text_content"))
                    .or_else(|| s("id"))
                    .unwrap_or_default(),
            },
        }
    };
    match (a.as_str(), a.as_object().and_then(|o| o.iter().next())) {
        (Some("Back"), _) => Some(Action::Back),
        (Some("Wait"), _) => Some(Action::Wait { ms: 0 }),
        (Some("Forward" | "Reload"), _) => Some(Action::Go { route: route.into() }),
        (_, Some((k, v))) if k == "Click" || k == "DoubleClick" => Some(tap(&v["fingerprint"])),
        (_, Some((k, v))) if k == "TypeText" => Some(Action::Type {
            target: typed_into.clone(),
            text: v["text"].as_str().unwrap_or_default().into(),
        }),
        (_, Some((k, v))) if k == "PressKey" => Some(Action::Key {
            key: key(v["code"].as_u64().unwrap_or_default()),
        }),
        _ => None,
    }
}

fn path_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.find(['/', '#', '?'])
        .and_then(|i| rest.get(i..))
        .map_or_else(|| "/".into(), str::to_string)
}

/// An export's name as a property's: `deadControl` is `dead-control`, `server5xx` is `server-5xx`.
pub fn kebab(name: &str) -> String {
    let mut out = String::new();
    let mut prev = ' ';
    for c in name.chars() {
        if c.is_ascii_uppercase() || (c.is_ascii_digit() && prev.is_ascii_alphabetic()) {
            if !out.is_empty() {
                out.push('-');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
        prev = c;
    }
    out
}

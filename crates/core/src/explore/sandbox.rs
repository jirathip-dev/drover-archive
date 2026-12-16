use super::recipe::{check, Live, Recipe};
use crate::runner::{Group, Out, Runner};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;

const KEPT: [&str; 8] = [
    "PATH",
    "LANG",
    "LC_ALL",
    "TERM",
    "USER",
    "LOGNAME",
    "SHELL",
    "CARGO_TARGET_DIR",
];

/// A recipe's throwaway world: its own `state/`, `home/` and `tmp/` under `root`, a free loopback port, and the only environment its commands get.
#[derive(Debug)]
pub struct Sandbox {
    pub root: PathBuf,
    pub port: u16,
    env: Vec<(String, String)>,
}

impl Sandbox {
    /// The sandbox for `recipe` under `root`; `EXPLORE_UNSAFE` before any folder is made when the recipe could reach `live`.
    pub fn new(root: &Path, recipe: &Recipe, live: &Live) -> Result<Sandbox> {
        check(recipe, live)?;
        let (state, home, tmp) = (root.join("state"), root.join("home"), root.join("tmp"));
        for d in [&state, &home, &tmp] {
            std::fs::create_dir_all(d).with_context(|| format!("make {}", d.display()))?;
        }
        let port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let real = crate::config::home();
        let mut env: Vec<(String, String)> = KEPT
            .iter()
            .filter_map(|k| Some((k.to_string(), crate::config::env(k)?)))
            .collect();
        for (k, dir) in [("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")] {
            let v = crate::config::env(k).unwrap_or_else(|| real.join(dir).display().to_string());
            env.push((k.into(), v));
        }
        let at = |p: &Path| p.display().to_string();
        env.extend([
            ("HOME".into(), at(&home)),
            ("TMPDIR".into(), at(&tmp)),
            ("XDG_CONFIG_HOME".into(), at(&home.join(".config"))),
            ("XDG_DATA_HOME".into(), at(&home.join(".local/share"))),
            ("XDG_STATE_HOME".into(), at(&home.join(".local/state"))),
            ("XDG_CACHE_HOME".into(), at(&home.join(".cache"))),
            ("EXPLORE_STATE".into(), at(&state)),
            ("EXPLORE_PORT".into(), port.to_string()),
            ("DROVER_PORT".into(), port.to_string()),
        ]);
        Ok(Sandbox {
            root: root.to_path_buf(),
            port,
            env,
        })
    }

    /// The whole environment a recipe command runs with: nothing of drover's, shed's or any secret.
    pub fn env(&self) -> &[(String, String)] {
        &self.env
    }

    fn argv(&self, extra: &[(&str, String)], dir: &Path, cmd: &str) -> Vec<String> {
        let mut a = vec!["-i".to_string()];
        a.extend(self.env.iter().map(|(k, v)| format!("{k}={v}")));
        a.extend(extra.iter().map(|(k, v)| format!("{k}={v}")));
        a.extend(["/bin/sh", "-c", "cd -- \"$0\" && eval \"$1\""].map(String::from));
        a.extend([dir.display().to_string(), cmd.to_string()]);
        a
    }

    /// `cmd` (a recipe's `build`, `seed` or `test`) in `dir` with the sandbox's environment plus `extra` only, cut at `limit`.
    pub fn run(&self, r: &dyn Runner, extra: &[(&str, String)], dir: &Path, cmd: &str, limit: Duration) -> Result<Out> {
        r.run_for("env", &self.argv(extra, dir, cmd), "", limit)
    }

    /// An exploration tool's `argv` with the sandbox's environment plus `extra`, cut at `limit`.
    pub fn tool(&self, r: &dyn Runner, extra: &[(&str, String)], argv: &[String], limit: Duration) -> Result<Out> {
        let mut a = vec!["-i".to_string()];
        a.extend(self.env.iter().map(|(k, v)| format!("{k}={v}")));
        a.extend(extra.iter().map(|(k, v)| format!("{k}={v}")));
        a.extend(argv.iter().cloned());
        r.run_for("env", &a, "", limit)
    }

    /// `cmd` (a recipe's `start`) in `dir`, left running in its own process group, its output in `start.log`; dropping the `Group` kills the group.
    pub fn start(&self, dir: &Path, cmd: &str) -> Result<Group> {
        crate::runner::group("env", &self.argv(&[], dir, cmd), &self.root.join("start.log"))
    }
}

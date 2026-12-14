use super::host::{Host, Project};
use crate::runner::{argv, Runner};
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::time::Duration;

const AZURE_RESOURCE: &str = "499b84ac-1321-427f-aa17-267ca6975798";

/// One mirror's CI calls: its host's CLI through the runner, its https `key` (if any) handed in the environment.
pub struct Call<'a> {
    r: &'a dyn Runner,
    pub project: Project,
    token: Option<String>,
    wait: Duration,
}

impl<'a> Call<'a> {
    /// Calls on `project`, signed in with `token` when set, else the host CLI's own login.
    pub fn new(r: &'a dyn Runner, project: Project, token: Option<String>) -> Self {
        let wait = Duration::from_secs(r.limits().mirror_call_secs);
        Call {
            r,
            project,
            token,
            wait,
        }
    }

    /// A GET's JSON reply.
    pub fn get(&self, path: &str) -> Result<Value> {
        let text = self.call("GET", path, None, &[])?;
        serde_json::from_str(&text).with_context(|| format!("{} {path}: not JSON", self.prog()))
    }

    /// A GET's raw reply (a job's log), its terminal escape sequences stripped.
    pub fn text(&self, path: &str) -> Result<String> {
        let raw: &[&str] = match self.project.host {
            Host::Github => &["--allow-escape-sequences"],
            Host::Gitlab | Host::Azure => &[],
        };
        Ok(plain(&self.call("GET", path, None, raw)?))
    }

    /// A POST or PATCH, with its JSON body when set.
    pub fn send(&self, method: &str, path: &str, body: Option<&Value>) -> Result<()> {
        self.call(method, path, body, &[]).map(drop)
    }

    pub(crate) fn run_for(&self, args: &[String], wait: Duration) -> Result<crate::runner::Out> {
        let prog = self.prog();
        match &self.token {
            None => self.r.run_for(prog, args, "", wait),
            Some(t) => {
                let sh = format!("{}=\"$(cat)\"; export {0}; exec \"$@\"", self.token_var());
                let mut all = argv(&["-c", &sh, "sh", prog]);
                all.extend(args.iter().cloned());
                self.r.run_for("sh", &all, t, wait)
            }
        }
    }

    fn prog(&self) -> &'static str {
        match self.project.host {
            Host::Gitlab => "glab",
            Host::Azure => "az",
            Host::Github => "gh",
        }
    }

    fn token_var(&self) -> &'static str {
        match self.project.host {
            Host::Gitlab => "GITLAB_TOKEN",
            Host::Azure => "AZURE_DEVOPS_EXT_PAT",
            Host::Github => "GH_TOKEN",
        }
    }

    fn call(&self, method: &str, path: &str, body: Option<&Value>, flags: &[&str]) -> Result<String> {
        let mut a: Vec<String> = match self.project.host {
            Host::Gitlab | Host::Github => argv(&["api"]),
            Host::Azure => argv(&["rest", "--resource", AZURE_RESOURCE, "--url"]),
        };
        if method != "GET" {
            a.splice(1..1, argv(&["--method", method]));
        }
        a.push(path.to_string());
        a.extend(argv(flags));
        let stdin_body = match (self.project.host, body) {
            (Host::Azure, Some(b)) => {
                a.extend(argv(&["--body", &b.to_string()]));
                None
            }
            (Host::Github | Host::Gitlab, Some(b)) => {
                a.extend(argv(&["--input", "-"]));
                Some(b.to_string())
            }
            (_, None) => None,
        };
        let prog = self.prog();
        let o = match (&self.token, stdin_body) {
            (_, None) => self.run_for(&a, self.wait)?,
            (None, Some(b)) => self.r.run_for(prog, &a, &b, self.wait)?,
            (Some(t), Some(b)) => {
                let sh = format!("IFS= read -r {0}; export {0}; exec \"$@\"", self.token_var());
                let mut all = argv(&["-c", &sh, "sh", prog]);
                all.extend(a);
                let input = format!("{t}\n{b}");
                self.r.run_for("sh", &all, &input, self.wait)?
            }
        };
        if o.code == 124 {
            bail!("{prog} {method} {path}: no answer in {}s", self.wait.as_secs());
        }
        if o.code != 0 {
            let err = o.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
            bail!("{prog} {method} {path} failed ({}): {}", o.code, err.trim());
        }
        Ok(o.stdout)
    }
}

fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                let mut esc = false;
                for c in chars.by_ref() {
                    if c == '\u{7}' || (esc && c == '\\') {
                        break;
                    }
                    esc = c == '\u{1b}';
                }
            }
            _ => {}
        }
    }
    out
}

/// The string at JSON pointer `ptr` (a number as its digits), else empty.
pub fn str_at(v: &Value, ptr: &str) -> String {
    match v.pointer(ptr) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// The number at JSON pointer `ptr` (or its digits as a string), else 0.
pub fn u64_at(v: &Value, ptr: &str) -> u64 {
    str_at(v, ptr).parse().unwrap_or_default()
}

/// The array at JSON pointer `ptr`, else none.
pub fn list<'v>(v: &'v Value, ptr: &str) -> &'v [Value] {
    v.pointer(ptr).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

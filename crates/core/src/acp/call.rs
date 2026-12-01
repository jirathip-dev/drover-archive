use super::{Kind, Request, ToolCall};
use crate::hook::Call;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

const COMMANDS: [&str; 3] = ["command", "cmd", "script"];
const CWDS: [&str; 2] = ["cwd", "workdir"];
const PATHS: [&str; 6] = [
    "file_path",
    "path",
    "notebook_path",
    "filePath",
    "absolute_path",
    "destination",
];
const PATCHES: [&str; 2] = ["patch", "input"];

/// The `rawInput` keys an agent's execute call names its command and folder by, from shed's provider record.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, clap::Args)]
pub struct Keys {
    #[serde(default)]
    #[arg(long = "command-keys", requires = "acp", value_delimiter = ',')]
    #[arg(help = "#2052: the execute call's command keys, from shed's provider record")]
    pub command: Vec<String>,
    #[serde(default)]
    #[arg(long = "cwd-keys", requires = "acp", value_delimiter = ',')]
    #[arg(help = "#2052: the execute call's folder keys, from shed's provider record")]
    pub cwd: Vec<String>,
}

impl Keys {
    /// The keys stamped as `v` (a `keys` field); none when absent or unreadable.
    pub fn of(v: Option<&Value>) -> Keys {
        v.and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    }
    /// The judge command's words that hand these keys to the hook.
    pub fn args(&self) -> String {
        let one = |flag: &str, k: &[String]| (!k.is_empty()).then(|| format!(" {flag} {}", k.join(",")));
        [one("--command-keys", &self.command), one("--cwd-keys", &self.cwd)]
            .into_iter()
            .flatten()
            .collect()
    }
    fn commands(&self) -> Vec<&str> {
        own_or(&self.command, &COMMANDS)
    }
    fn cwds(&self) -> Vec<&str> {
        own_or(&self.cwd, &CWDS)
    }
}

fn own_or<'a>(own: &'a [String], fallback: &[&'static str]) -> Vec<&'a str> {
    if own.is_empty() {
        fallback.to_vec()
    } else {
        own.iter().map(String::as_str).collect()
    }
}

/// The rules' call for a judge request's ACP `toolCall`, its execute keys `keys`; Err names why it cannot be read.
pub fn of(req: &Request, keys: &Keys) -> Result<Call, String> {
    let t = req.tool_call.as_ref().ok_or("the request has no toolCall")?;
    let raw = t.raw_input.as_ref().unwrap_or(&Value::Null);
    let cwd = req.cwd.to_string_lossy();
    match t.kind.unwrap_or(Kind::Other) {
        Kind::Read | Kind::Search | Kind::Think | Kind::Fetch => Ok(Call::Free),
        Kind::SwitchMode => Ok(Call::Mode),
        Kind::Execute => shell(raw, &cwd, keys).ok_or_else(|| "an execute call with no readable command".into()),
        Kind::Edit | Kind::Delete | Kind::Move => write(t, raw).ok_or_else(|| "a write with no path".into()),
        Kind::Other if keys.commands().iter().any(|k| raw.get(k).is_some()) => {
            shell(raw, &cwd, keys).ok_or_else(|| "a call with an unreadable command".into())
        }
        Kind::Other => Ok(write(t, raw).unwrap_or(Call::Free)),
    }
}

fn shell(raw: &Value, cwd: &str, keys: &Keys) -> Option<Call> {
    let cmd = match keys.commands().iter().find_map(|k| raw.get(k))? {
        Value::String(s) => s.clone(),
        Value::Array(a) => {
            let w: Vec<&str> = a.iter().map(Value::as_str).collect::<Option<_>>()?;
            match w.as_slice() {
                [sh, "-c", script, ..] if sh.ends_with("sh") => (*script).to_string(),
                _ => w.join(" "),
            }
        }
        _ => return None,
    };
    let own = keys.cwds().into_iter().find_map(|k| raw.get(k)?.as_str());
    let cwd = own.filter(|d| Path::new(d).is_absolute()).unwrap_or(cwd);
    (!cmd.trim().is_empty()).then(|| Call::Shell { cmd, cwd: cwd.into() })
}

fn write(t: &ToolCall, raw: &Value) -> Option<Call> {
    let mut files: Vec<String> = t
        .locations
        .iter()
        .map(|l| l.path.to_string_lossy().into_owned())
        .collect();
    files.extend(PATHS.iter().filter_map(|k| raw.get(k)?.as_str()).map(String::from));
    let patch = PATCHES
        .iter()
        .filter_map(|k| raw.get(k)?.as_str())
        .find(|p| p.starts_with("*** "));
    files.extend(patch.map(crate::hook::patched).unwrap_or_default());
    files.retain(|f| !f.is_empty());
    files.dedup();
    (!files.is_empty()).then_some(Call::Write { files })
}

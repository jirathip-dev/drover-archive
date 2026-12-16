use super::bombadil;
use crate::card::{settled, Card, TTL};
use crate::config::Config;
use crate::devices::sha256;
use crate::events::{emit, working, Event};
use crate::runner::{argv, Runner};
use crate::Ctx;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// `[explore]`: the exploration tools' pinned releases; an unpinned tool explores nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Pins {
    pub bombadil: Option<Pin>,
    pub chrome: Option<Pin>,
}

/// One tool's release, where this host downloads it and the sha256 of that download.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub version: Version,
    pub url: Url,
    pub sha256: Sha256,
}

/// A release name: letters, digits, `.`, `-` and `_`, as it goes into a download URL.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "String")]
pub struct Version(String);

impl TryFrom<String> for Version {
    type Error = String;
    fn try_from(s: String) -> std::result::Result<Self, String> {
        let ok = !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c));
        ok.then_some(Version(s))
            .ok_or_else(|| "a version is letters, digits, `.`, `-` and `_`".into())
    }
}

/// An `https://` download URL with no space or quote.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "String")]
pub struct Url(String);

impl TryFrom<String> for Url {
    type Error = String;
    fn try_from(s: String) -> std::result::Result<Self, String> {
        let ok = s.starts_with("https://") && !s.contains(|c: char| c.is_whitespace() || "'\"`$\\".contains(c));
        ok.then_some(Url(s))
            .ok_or_else(|| "a url is https:// with no space or quote".into())
    }
}

/// A sha256 as 64 lowercase hex digits.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "String")]
pub struct Sha256(String);

impl TryFrom<String> for Sha256 {
    type Error = String;
    fn try_from(s: String) -> std::result::Result<Self, String> {
        let ok = s.len() == 64 && s.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'));
        ok.then_some(Sha256(s))
            .ok_or_else(|| "a sha256 is 64 lowercase hex digits".into())
    }
}

/// A pinned sha256 under `[explore]`: a digest, not a secret.
pub fn public(k: &str, v: &str) -> bool {
    k.starts_with("explore.") && k.ends_with(".sha256") && Sha256::try_from(v.to_string()).is_ok()
}

/// The pinned tools, installed and matching their pins: the executables the adapter runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tools {
    pub bombadil: PathBuf,
    pub chrome: PathBuf,
}

#[derive(Clone, Copy)]
enum Tool {
    Bombadil,
    Chrome,
}

const TOOLS: [Tool; 2] = [Tool::Bombadil, Tool::Chrome];

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Tool::Bombadil => "bombadil",
            Tool::Chrome => "chrome-headless-shell",
        }
    }

    fn pin(self, p: &Pins) -> Option<&Pin> {
        match self {
            Tool::Bombadil => p.bombadil.as_ref(),
            Tool::Chrome => p.chrome.as_ref(),
        }
    }

    fn download(self) -> &'static str {
        match self {
            Tool::Bombadil => "bombadil",
            Tool::Chrome => "chrome-headless-shell.zip",
        }
    }

    fn dir(self, root: &Path, v: &Version) -> PathBuf {
        root.join(format!("{}-{}", self.name(), v.0))
    }

    fn exe(self, dir: &Path) -> Option<PathBuf> {
        match self {
            Tool::Bombadil => Some(dir.join(self.download())),
            Tool::Chrome => std::fs::read_dir(dir)
                .ok()?
                .flatten()
                .map(|e| e.path().join(self.name()))
                .find(|p| p.is_file()),
        }
    }

    fn installed(self, root: &Path, pins: &Pins) -> std::result::Result<PathBuf, String> {
        let name = self.name();
        let Some(pin) = self.pin(pins) else {
            return Err(format!("{name} is not pinned in [explore]"));
        };
        let v = &pin.version.0;
        if matches!(self, Tool::Bombadil) && v != bombadil::VERSION {
            return Err(format!(
                "[explore] pins bombadil {v} but the adapter speaks {}",
                bombadil::VERSION
            ));
        }
        let dir = self.dir(root, &pin.version);
        let sum = std::fs::read(dir.join(self.download())).map(|b| sha256(&b));
        match (sum, self.exe(&dir)) {
            (Ok(s), Some(exe)) if s == pin.sha256.0 && exe.is_file() => Ok(exe),
            (Ok(s), _) if s != pin.sha256.0 => Err(format!("{name} {v} is not the pinned sha256")),
            _ => Err(format!("{name} {v} is not installed")),
        }
    }

    fn fetch(self, r: &dyn Runner, root: &Path, pin: &Pin, limit: Duration) -> Result<()> {
        let (name, v) = (self.name(), &pin.version.0);
        let dir = self.dir(root, &pin.version);
        let part = root.join(format!("{name}-{v}.part"));
        std::fs::remove_dir_all(&part).ok();
        std::fs::create_dir_all(&part)?;
        let file = part.join(self.download());
        let url = &pin.url.0;
        let path = file.display().to_string();
        let o = r.run_for(
            "curl",
            &argv(&["-fsSL", "--proto", "=https", "-o", &path, url]),
            "",
            limit,
        )?;
        if o.code != 0 {
            bail!(
                "downloading {name} {v} from {url} exited {}: {}",
                o.code,
                o.stderr.trim()
            );
        }
        let sum = sha256(&std::fs::read(&file)?);
        if sum != pin.sha256.0 {
            std::fs::remove_dir_all(&part).ok();
            bail!(
                "{url} has sha256 {sum}, not the pinned {}; nothing installed",
                pin.sha256.0
            );
        }
        match self {
            Tool::Bombadil => std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))?,
            Tool::Chrome => {
                let d = part.display().to_string();
                let o = r.run_for("unzip", &argv(&["-q", "-o", &path, "-d", &d]), "", limit)?;
                if o.code != 0 {
                    bail!("unzipping {name} {v} exited {}: {}", o.code, o.stderr.trim());
                }
            }
        }
        std::fs::remove_dir_all(&dir).ok();
        std::fs::rename(&part, &dir)?;
        Ok(())
    }
}

/// Where the pinned tools are installed: `explore-tools/` beside the state folder.
pub fn root(ctx: &Ctx) -> PathBuf {
    ctx.state
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("explore-tools")
}

/// The pinned tools if each is installed and its download matches its sha256; else why not, one line a tool.
pub fn installed(ctx: &Ctx, cfg: &Config) -> std::result::Result<Tools, Vec<String>> {
    let root = root(ctx);
    match TOOLS.map(|t| t.installed(&root, &cfg.explore)) {
        [Ok(bombadil), Ok(chrome)] => Ok(Tools { bombadil, chrome }),
        all => Err(all.into_iter().filter_map(std::result::Result::err).collect()),
    }
}

fn key(p: &Pins) -> String {
    let pin = |t: Tool| {
        t.pin(p).map_or_else(
            || format!("{} unpinned", t.name()),
            |p| format!("{} {} {}", t.name(), p.version.0, p.sha256.0),
        )
    };
    TOOLS.map(pin).join(", ")
}

fn command(fleet: &str) -> String {
    format!("drover explore {fleet} install")
}

fn post(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, missing: &[String]) -> Result<Option<String>> {
    let p = &cfg.explore;
    let (Some(b), Some(c)) = (&p.bombadil, &p.chrome) else {
        return Ok(None);
    };
    let urls = [b.url.0.as_str(), c.url.0.as_str()];
    let thread = crate::orchestrator::desk(ctx, cfg, &working(&ctx.state)?, fleet)?;
    let why = format!("explore {fleet}: {}", missing.join("; "));
    let blast = format!(
        "downloads {} over https, checks each against its [explore] sha256 and unpacks it into {}; nothing else changes",
        urls.join(" and "),
        root(ctx).display()
    );
    let dir = ctx.state.parent().unwrap_or(Path::new("/")).display().to_string();
    let cmd = command(fleet);
    let card = Card {
        cmd: &cmd,
        why: &why,
        blast: &blast,
        dir: &dir,
        timeout: ctx.limits().explore.explore_step_minutes.saturating_mul(60),
    };
    crate::card::post(ctx, cfg, r, &thread, &card).map(Some)
}

/// The pinned tools, ready to run; else says why, logs `explore-tool-missing` and posts the install card once per pinned version, and nothing runs.
pub fn ready(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, out: &mut dyn Write) -> Result<Option<Tools>> {
    let missing = match installed(ctx, cfg) {
        Ok(t) => return Ok(Some(t)),
        Err(m) => m,
    };
    writeln!(out, "explore tools missing: {}", missing.join("; "))?;
    let pins = key(&cfg.explore);
    let events = working(&ctx.state)?;
    let seen = |e: &&Event| e.kind == "explore-tool-missing" && e.str("pins") == Some(pins.as_str());
    if events.iter().any(|e| seen(&e)) {
        return Ok(None);
    }
    let card = post(ctx, cfg, r, fleet, &missing)?;
    let d = json!({"pins": pins, "missing": missing, "card": card});
    let ev = Event::new(ctx.now, fleet, None, "explore-tool-missing", d).passive();
    emit(&ctx.state, cfg, ev)?;
    if let Some(id) = card {
        writeln!(out, "posted run card {id}: `{}` installs them", command(fleet))?;
    }
    Ok(None)
}

fn running_card(ctx: &Ctx, cmd: &str) -> Result<bool> {
    let Some(id) = crate::config::env("DROVER_CARD").filter(|c| !c.is_empty()) else {
        return Ok(false);
    };
    let events = working(&ctx.state)?;
    let is = |e: &Event, kind: &str| e.kind == kind && e.str("id") == Some(id.as_str());
    let card = events.iter().any(|e| is(e, "run-card") && e.str("cmd") == Some(cmd));
    let approved = settled(&events, &id).is_some_and(|s| s.val("approved") == true);
    let started = events.iter().any(|e| is(e, "run-started"));
    let done = events.iter().any(|e| is(e, "run-done"));
    Ok(card && approved && started && !done)
}

/// `drover explore <fleet> install`: under its approved run card, download, check and unpack each missing pinned tool; else post that card.
pub fn install(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, out: &mut dyn Write) -> Result<i32> {
    let missing = match installed(ctx, cfg) {
        Ok(t) => {
            writeln!(
                out,
                "explore tools ready: {} and {}",
                t.bombadil.display(),
                t.chrome.display()
            )?;
            return Ok(0);
        }
        Err(m) => m,
    };
    let cmd = command(fleet);
    if running_card(ctx, &cmd)? {
        let root = root(ctx);
        let limit = Duration::from_secs(ctx.limits().explore.explore_step_minutes.saturating_mul(60));
        for t in TOOLS {
            if let (Err(_), Some(pin)) = (t.installed(&root, &cfg.explore), t.pin(&cfg.explore)) {
                if let Err(e) = t.fetch(r, &root, pin, limit) {
                    writeln!(out, "{e:#}")?;
                    return Ok(1);
                }
                writeln!(out, "installed {} {}", t.name(), pin.version.0)?;
            }
        }
        return Ok(match installed(ctx, cfg) {
            Ok(_) => 0,
            Err(m) => {
                writeln!(out, "explore tools missing: {}", m.join("; "))?;
                1
            }
        });
    }
    let events = working(&ctx.state)?;
    let open = events.iter().rev().find(|e| {
        e.kind == "run-card"
            && e.str("cmd") == Some(cmd.as_str())
            && ctx.now <= e.ts.saturating_add(TTL)
            && settled(&events, e.str("id").unwrap_or_default()).is_none()
    });
    if let Some(id) = open.and_then(|e| e.str("id")) {
        writeln!(out, "run card {id} already asks the owner to run `{cmd}`")?;
        return Ok(0);
    }
    writeln!(out, "explore tools missing: {}", missing.join("; "))?;
    let Some(id) = post(ctx, cfg, r, fleet, &missing)? else {
        writeln!(
            out,
            "pin both tools in fleet.toml's [explore] first (docs/config/explore.md)"
        )?;
        return Ok(1);
    };
    writeln!(
        out,
        "posted run card {id}: `{cmd}` installs them once the owner approves"
    )?;
    Ok(0)
}

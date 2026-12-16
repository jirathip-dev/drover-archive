use super::run::{Target, Violation};
use super::sandbox::Sandbox;
use crate::runner::{argv, Out, Runner};
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

/// The simulator a Swift exploration erases and boots, and nothing else uses.
pub const DEVICE: &str = "drover-explore";
const DEVICE_TYPE: &str = "com.apple.CoreSimulator.SimDeviceType.iPhone-17";
const FAILURE: &str = "monkey seed ";

/// The recipe's `test`, an app's UI test running `BlocksMonkey`, on the booted `drover-explore` simulator; dropping it shuts that simulator down.
pub struct Monkey<'a> {
    r: &'a dyn Runner,
    sb: &'a Sandbox,
    repo: &'a Path,
    test: &'a str,
    udid: String,
    ready: Duration,
    limit: Duration,
}

impl<'a> Monkey<'a> {
    /// Erase `drover-explore` (create it the first time) and boot it, each simctl call cut at `ready`; each test run is cut at `limit`.
    pub fn boot(
        (r, sb): (&'a dyn Runner, &'a Sandbox),
        (repo, test): (&'a Path, &'a str),
        (ready, limit): (Duration, Duration),
    ) -> Result<Monkey<'a>> {
        let list = simctl(r, &["list", "-j", "devices"], ready)?;
        let udid = match device(&list.stdout)? {
            Some(udid) => {
                r.run_for("xcrun", &argv(&["simctl", "shutdown", &udid]), "", ready)?;
                simctl(r, &["erase", &udid], ready)?;
                udid
            }
            None => simctl(r, &["create", DEVICE, DEVICE_TYPE], ready)?
                .stdout
                .trim()
                .to_string(),
        };
        let m = Monkey {
            r,
            sb,
            repo,
            test,
            udid,
            ready,
            limit,
        };
        simctl(r, &["bootstatus", &m.udid, "-b"], ready)?;
        Ok(m)
    }

    /// One run of the test from `seed` for `minutes` (replaying the trace `replay` when given), its output in `out/monkey.log`: each failure the monkey named, as a violation.
    pub fn run(&self, seed: u64, minutes: u64, replay: Option<&str>, out: &Path) -> Result<Vec<Violation>> {
        std::fs::create_dir_all(out)?;
        let env = [
            ("EXPLORE_SEED", seed.to_string()),
            ("EXPLORE_MINUTES", minutes.to_string()),
            ("EXPLORE_REPLAY", replay.unwrap_or_default().to_string()),
            ("EXPLORE_OUT", out.display().to_string()),
            ("EXPLORE_DEVICE", self.udid.clone()),
        ];
        let o = self.sb.run(self.r, &env, self.repo, self.test, self.limit)?;
        let log = out.join("monkey.log");
        let said = format!("{}{}", o.stdout, o.stderr);
        std::fs::write(&log, &said)?;
        let found = parse(&said);
        if o.code != 0 && found.is_empty() {
            let lines: Vec<&str> = said.lines().collect();
            let tail = lines.get(lines.len().saturating_sub(10)..).unwrap_or_default();
            bail!(
                "the recipe's test exited {} and the monkey named no failure: {}",
                o.code,
                tail.join("\n")
            );
        }
        Ok(found)
    }
}

impl Drop for Monkey<'_> {
    fn drop(&mut self) {
        let a = argv(&["simctl", "shutdown", &self.udid]);
        self.r.run_for("xcrun", &a, "", self.ready).ok();
    }
}

fn simctl(r: &dyn Runner, args: &[&str], limit: Duration) -> Result<Out> {
    let o = r.run_for("xcrun", &argv(&[&["simctl"], args].concat()), "", limit)?;
    if o.code != 0 {
        bail!("xcrun simctl {} exited {}: {}", args.join(" "), o.code, o.stderr.trim());
    }
    Ok(o)
}

fn device(list_json: &str) -> Result<Option<String>> {
    let v: Value = serde_json::from_str(list_json).context("xcrun simctl list -j devices")?;
    let all = v
        .get("devices")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|m| m.values());
    let mine = all
        .filter_map(Value::as_array)
        .flatten()
        .filter(|d| d["name"] == DEVICE && d["isAvailable"] != false)
        .find_map(|d| d["udid"].as_str());
    Ok(mine.map(str::to_string))
}

/// Each `monkey seed S step N: what` failure `BlocksMonkey` printed, once, as a violation: `crash`, `hang`, `a11y-audit` (its first issue's element the target) or `monkey`.
pub fn parse(output: &str) -> Vec<Violation> {
    let mut found: Vec<Violation> = vec![];
    for l in output.lines() {
        let Some((head, rest)) = l.split_once(FAILURE) else {
            continue;
        };
        let Some((seed, rest)) = rest.split_once(" step ") else {
            continue;
        };
        let Some((step, failure)) = rest.split_once(": ") else {
            continue;
        };
        let (Ok(seed), Ok(step)) = (seed.parse::<u64>(), step.parse::<u64>()) else {
            continue;
        };
        let failure = match failure.rsplit_once('"') {
            Some((w, _)) if head.ends_with('"') => w,
            _ => failure,
        };
        let (property, target) = match failure.strip_prefix("accessibility audit: ") {
            Some(issues) => ("a11y-audit", element(issues)),
            None if failure == "the app crashed" => ("crash", None),
            None if failure.starts_with("no settled UI") || failure.starts_with("no UI response") => ("hang", None),
            None => ("monkey", None),
        };
        let detail: String = format!("{FAILURE}{seed} step {step}: {failure}")
            .chars()
            .take(400)
            .collect();
        if found.iter().all(|f| f.detail != detail) {
            found.push(Violation {
                property: property.into(),
                route: "/".into(),
                target,
                actions: vec![],
                seed,
                detail,
            });
        }
    }
    found
}

fn element(issues: &str) -> Option<Target> {
    let first = issues.split("; ").next()?;
    let (_, on) = first.split_once(" on '")?;
    let (label, _) = on.rsplit_once("' at ")?;
    Some(Target {
        role: "element".into(),
        name: label.into(),
    })
}

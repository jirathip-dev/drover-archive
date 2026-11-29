use crate::config::Config;
use crate::runner::{json, ok, Runner};
use crate::Ctx;
use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::Write;

const GATES: &str = "gatekeeper/.github/workflows/gates.yml";
const ARTIFACT: &str = "gates-done";

#[derive(Deserialize)]
struct Run {
    #[serde(rename = "databaseId")]
    id: u64,
    #[serde(default)]
    conclusion: String,
    url: String,
}

#[derive(Deserialize)]
struct Sighting {
    test: String,
}

fn workflows(r: &dyn Runner) -> Vec<String> {
    let hits = ok(r, "git", &["grep", "-l", GATES, "--", ".github/workflows"]).unwrap_or_default();
    hits.lines()
        .filter_map(|p| p.rsplit('/').next())
        .map(String::from)
        .collect()
}

fn last_run(cfg: &Config, r: &dyn Runner, fleet: &str, event: &str) -> Result<Option<Run>> {
    let f = cfg.fleet(fleet)?;
    for wf in workflows(r) {
        let a = [
            "run",
            "list",
            "-R",
            &f.repo,
            "-w",
            &wf,
            "-b",
            &f.integration,
            "-e",
            event,
            "-s",
            "completed",
            "-L",
            "1",
            "--json",
            "databaseId,conclusion,url",
        ];
        let runs: Vec<Run> = serde_json::from_value(json(r, "gh", &a)?)?;
        if let Some(run) = runs.into_iter().next() {
            return Ok(Some(run));
        }
    }
    Ok(None)
}

fn item(out: &mut dyn Write, item: &str, report: &str) -> Result<()> {
    Ok(writeln!(
        out,
        "{}",
        serde_json::json!({"item": item, "report": report})
    )?)
}

/// `drover integration <fleet> flaky`, the `flaky` job's check: each test gatekeeper's last push run on the integration branch lists in `flaky.json`, one JSON line with its entry file; any: exit 1.
pub fn flaky(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<i32> {
    let repo = &cfg.fleet(fleet)?.repo;
    let Some(run) = last_run(cfg, r, fleet, "push")? else {
        writeln!(out, "no push run of a workflow on {GATES}")?;
        return Ok(0);
    };
    let path = format!("repos/{repo}/actions/runs/{}/artifacts", run.id);
    let names = ok(r, "gh", &["api", &path, "--jq", ".artifacts[].name"])?;
    if !names.lines().any(|n| n == ARTIFACT) {
        writeln!(out, "no flaky test in {}", run.url)?;
        return Ok(0);
    }
    let dir = ctx.state.with_file_name(format!("{ARTIFACT}-{fleet}-{}", run.id));
    if !dir.exists() {
        let (id, d) = (run.id.to_string(), dir.to_string_lossy());
        ok(r, "gh", &["run", "download", &id, "-R", repo, "-n", ARTIFACT, "-D", &d])?;
    }
    let read = |p: std::path::PathBuf| std::fs::read_to_string(&p).with_context(|| p.display().to_string());
    let seen: Vec<Sighting> = serde_json::from_str(&read(dir.join("flaky.json"))?)?;
    let mut entries = Vec::new();
    for e in std::fs::read_dir(dir.join("flaky"))? {
        let p = e?.path();
        let text = read(p.clone())?;
        let listed = toml::from_str::<Sighting>(&text).map(|s| s.test).ok();
        entries.push((
            p.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            text,
            listed,
        ));
    }
    for s in &seen {
        let (name, text, _) = (entries.iter().find(|e| e.2.as_ref() == Some(&s.test)))
            .with_context(|| format!("{ARTIFACT} of {}: no entry file for {}", run.url, s.test))?;
        let report = format!(
            "The entry file is `ci/tests/flaky.d/{name}`, from {}:\n\n```toml\n{}\n```",
            run.url,
            text.trim_end()
        );
        item(out, &s.test, &report)?;
    }
    Ok(i32::from(!seen.is_empty()))
}

/// `drover integration <fleet> nightly`, the `nightly` job's check: when gatekeeper's last scheduled run on the integration branch failed, each red gate as one JSON line; any: exit 1.
pub fn nightly(cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<i32> {
    let repo = &cfg.fleet(fleet)?.repo;
    let Some(run) = last_run(cfg, r, fleet, "schedule")? else {
        writeln!(out, "no scheduled run of a workflow on {GATES}")?;
        return Ok(0);
    };
    if !matches!(run.conclusion.as_str(), "failure" | "timed_out") {
        writeln!(out, "the nightly run is {}: {}", run.conclusion, run.url)?;
        return Ok(0);
    }
    let id = run.id.to_string();
    let log = ok(r, "gh", &["run", "view", &id, "-R", repo, "--log-failed"]).unwrap_or_default();
    let mut gates: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for line in log.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        for w in words.windows(2) {
            if let [k, gate] = w {
                if matches!(*k, "FAIL" | "OVER") && gate.contains('/') {
                    gates.entry((*gate).to_string()).or_default().push(line.trim());
                }
            }
        }
    }
    if gates.is_empty() {
        gates.insert("the nightly run".into(), Vec::new());
    }
    for (gate, lines) in &gates {
        let report = format!(
            "The nightly run {} ended {}:\n\n```\n{}\n```",
            run.url,
            run.conclusion,
            lines.join("\n")
        );
        item(out, gate, &report)?;
    }
    Ok(1)
}

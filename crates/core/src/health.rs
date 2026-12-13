use crate::config::Config;
use crate::runner::{ok, Runner};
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

fn last_run(ctx: &Ctx, cfg: &Config, r: &dyn Runner, fleet: &str, event: &str) -> Result<Option<Run>> {
    let f = cfg.fleet(fleet)?;
    for wf in workflows(r) {
        let runs: Vec<Run> = serde_json::from_value(f.forge(ctx, r).last_run(&wf, &f.integration, event)?)?;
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

/// `drover integration <fleet> flaky`, the `flaky` job's check: each flaky test recorded on a local fleet or gatekeeper's last push run on the integration branch, one JSON line each; any: exit 1.
pub fn flaky(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    if crate::pipelines::home(f).is_some() {
        let seen = crate::flaky::local_list(ctx, fleet)?;
        if seen.is_empty() {
            writeln!(out, "no flaky test in {fleet}")?;
            return Ok(0);
        }
        for (test, report) in &seen {
            item(out, test, report)?;
        }
        return Ok(1);
    }
    let forge = f.forge(ctx, r);
    let Some(run) = last_run(ctx, cfg, r, fleet, "push")? else {
        writeln!(out, "no push run of a workflow on {GATES}")?;
        return Ok(0);
    };
    let names = forge.artifacts(&run.id.to_string())?;
    if !names.lines().any(|n| n == ARTIFACT) {
        writeln!(out, "no flaky test in {}", run.url)?;
        return Ok(0);
    }
    let dir = ctx.state.with_file_name(format!("{ARTIFACT}-{fleet}-{}", run.id));
    if !dir.exists() {
        let (id, d) = (run.id.to_string(), dir.to_string_lossy());
        forge.artifact(&id, ARTIFACT, &d)?;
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

/// `drover integration <fleet> nightly`, the `nightly` job's check: each red gate of the last nightly run on the integration branch (on a local fleet the last read sweep's nightly part, else gatekeeper's last scheduled run) as one JSON line; any: exit 1.
pub fn nightly(ctx: &Ctx, cfg: &Config, r: &dyn Runner, out: &mut dyn Write, fleet: &str) -> Result<i32> {
    let f = cfg.fleet(fleet)?;
    match f.nightly_target() {
        crate::config::NightlyTarget::Off => {
            writeln!(out, "{fleet} has nightly = \"off\"")?;
            return Ok(0);
        }
        crate::config::NightlyTarget::Mirror(_) | crate::config::NightlyTarget::OffHost if crate::ci::watched(f) => {
            return crate::ci::report(ctx, out, fleet, f);
        }
        _ => {}
    }
    if crate::pipelines::home(f).is_some() {
        return swept(ctx, out, fleet);
    }
    let forge = f.forge(ctx, r);
    let Some(run) = last_run(ctx, cfg, r, fleet, "schedule")? else {
        writeln!(out, "no scheduled run of a workflow on {GATES}")?;
        return Ok(0);
    };
    if !matches!(run.conclusion.as_str(), "failure" | "timed_out") {
        writeln!(out, "the nightly run is {}: {}", run.conclusion, run.url)?;
        return Ok(0);
    }
    let log = forge.run_log(&run.id.to_string()).unwrap_or_default();
    reds(
        out,
        &log,
        &format!("The nightly run {} ended {}", run.url, run.conclusion),
    )
}

fn swept(ctx: &Ctx, out: &mut dyn Write, fleet: &str) -> Result<i32> {
    use crate::pipelines::{plan, runs};
    let ended = runs::list(ctx, fleet, Some(plan::DAILY))?.into_iter();
    let mut ended = ended.filter(|run| ["success", "failure"].contains(&run.state.as_str()));
    let Some(run) = ended.next() else {
        writeln!(out, "no ended sweep run on {fleet}")?;
        return Ok(0);
    };
    let steps = runs::steps(ctx, run.id)?;
    let Some(step) = steps.iter().find(|s| s.name == plan::NIGHTLY) else {
        writeln!(out, "sweep run {} at {:.7} has no nightly part", run.id, run.sha)?;
        return Ok(0);
    };
    if step.state != "failure" {
        writeln!(
            out,
            "the nightly part of sweep run {} at {:.7} is {}",
            run.id, run.sha, step.state
        )?;
        return Ok(0);
    }
    let log = std::fs::read_to_string(&step.log_path).unwrap_or_default();
    let at = format!(
        "The nightly part of sweep run {} at {:.7} ended failure",
        run.id, run.sha
    );
    reds(out, &log, &at)
}

fn reds(out: &mut dyn Write, log: &str, at: &str) -> Result<i32> {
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
        let report = format!("{at}:\n\n```\n{}\n```", lines.join("\n"));
        item(out, gate, &report)?;
    }
    Ok(1)
}

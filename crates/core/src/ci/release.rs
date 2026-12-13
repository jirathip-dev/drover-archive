use super::{Cause, Trigger};
use crate::config::{Fleet, Mirror};

/// A watch over a mirror's CI: which fleets and mirrors it reads, on which branches, and how a red becomes an issue.
pub struct Watch {
    pub name: &'static str,
    pub trigger: Trigger,
    pub applies: fn(&Fleet, &Mirror) -> bool,
    pub branches: fn(&Fleet) -> Vec<String>,
    pub rerun_first: bool,
    pub one_issue: bool,
    pub holds_starts: bool,
    pub title: fn(&Red) -> String,
}

fn push_watch(f: &Fleet, m: &Mirror) -> bool {
    m.watches_role(f, "push")
}

fn release_branches(_: &Fleet) -> Vec<String> {
    vec!["staging".into(), "main".into()]
}

/// #2850: any failed pushed run on `staging` or `main`, one issue per fleet, mirror and job.
pub const RELEASE: Watch = Watch {
    name: "release",
    trigger: Trigger::Push,
    applies: push_watch,
    branches: release_branches,
    rerun_first: true,
    one_issue: false,
    holds_starts: false,
    title,
};

/// The red job a release issue is about.
pub struct Red<'a> {
    pub fleet: &'a str,
    pub mirror: &'a str,
    pub branch: &'a str,
    pub job: &'a str,
    pub sha: &'a str,
    pub url: &'a str,
    pub attempt: u32,
}

/// The issue's title, set once.
pub fn title(r: &Red) -> String {
    format!("release: {} {} red at {:.7}", r.fleet, r.job, r.sha)
}

fn clean(s: &str) -> String {
    s.replace('`', "'")
}

/// The issue's body: the run, step, first error, PRs since the last green run and the log tail (`leak`: the tail and error left out), then its AC with the prevention item.
pub fn body(r: &Red, c: &Cause, (green, prs): (Option<&str>, &str), leak: bool) -> String {
    let (step, error, tail) = match c {
        Cause::Code {
            step,
            first_error,
            tail,
        } => (step.as_deref(), first_error.as_str(), tail.as_str()),
        Cause::Infra(w) => (None, w.as_str(), ""),
    };
    let since = green.map_or_else(
        || "- PRs since the last green run: no green run of this job seen yet".to_string(),
        |g| format!("- PRs since the last green run ({g:.7}): {prs}"),
    );
    let mut b = format!(
        "The job `{}` failed twice in a row on `{}`'s `{}` branch on the mirror `{}`.\n\n- Run: {} (attempt {})\n- Step: `{}`\n",
        r.job,
        r.fleet,
        r.branch,
        r.mirror,
        r.url,
        r.attempt,
        clean(step.unwrap_or("the job's script"))
    );
    if leak {
        b.push_str("- First error and log tail: left out (they hold a private name); read them at the run link\n");
    } else {
        b.push_str(&format!("- First error: `{}`\n", clean(error)));
    }
    b.push_str(&since);
    b.push('\n');
    if !leak && !tail.is_empty() {
        b.push_str(&format!(
            "\n<details><summary>Log tail</summary>\n\n```\n{tail}\n```\n</details>\n"
        ));
    }
    b.push_str(&format!(
        "\n## Acceptance Criteria\n- The job `{}` is green on `{}` on the mirror `{}`.\n\
         - A cheap PR-time check that would have caught this failure is added. Where none is cheap, the PR body says \
         why under `## Prevention`.\n\n## Later failures\n",
        r.job, r.branch, r.mirror
    ));
    b
}

const LATER: &str = "## Later failures";
const KEEP: usize = 10;

/// One `## Later failures` line.
pub fn later(day: &str, r: &Red, c: &Cause) -> String {
    let step = match c {
        Cause::Code { step: Some(s), .. } => format!("step `{}`, ", clean(s)),
        _ => String::new(),
    };
    format!(
        "- {day} {} {:.7}: {step}`{}`. {}",
        r.branch,
        r.sha,
        clean(c.why()),
        r.url
    )
}

/// `body` with `line` added under `## Later failures`, keeping the last ten.
pub fn add_later(body: &str, line: &str) -> String {
    let (head, list) = body.split_once(LATER).unwrap_or((body.trim_end(), ""));
    let mut lines: Vec<&str> = list.lines().filter(|l| l.starts_with("- ")).collect();
    lines.push(line);
    let skip = lines.len().saturating_sub(KEEP);
    let kept: Vec<&str> = lines.into_iter().skip(skip).collect();
    format!("{}\n\n{LATER}\n{}\n", head.trim_end(), kept.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_failures_keep_the_last_ten() {
        let mut b = "intro\n\n## Later failures\n".to_string();
        for i in 0..12 {
            b = add_later(&b, &format!("- line {i}"));
        }
        assert!(b.starts_with("intro\n\n## Later failures\n- line 2\n"));
        assert!(b.trim_end().ends_with("- line 11"));
        assert_eq!(b.matches("- line").count(), 10);
    }
}

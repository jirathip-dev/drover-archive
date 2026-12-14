use super::{Forge, MayMerge, Rerun};
use crate::runner::{argv, json, ok, Out, Runner};
use anyhow::Result;
use serde_json::{json, Value};

/// The gh CLI's name, for code that reads or vets a lane's own `gh` commands.
pub const CLI: &str = "gh";

const PRS_QUERY: &str = "query($owner:String!,$name:String!,$endCursor:String){repository(owner:$owner,name:$name){\
pullRequests(states:OPEN,first:100,after:$endCursor){pageInfo{hasNextPage endCursor}nodes{number title body state \
baseRefName headRefName headRefOid isDraft mergeable mergeStateStatus labels(first:50){nodes{name}} commits(last:1){nodes{\
commit{statusCheckRollup{contexts(first:100){nodes{__typename ...on CheckRun{databaseId name status conclusion startedAt \
completedAt detailsUrl} ...on StatusContext{context state targetUrl}}}}}}}}}}}";
const PRS_JQ: &str = ".data.repository.pullRequests.nodes[] | .labels = .labels.nodes | .statusCheckRollup = \
[.commits.nodes[0].commit.statusCheckRollup.contexts.nodes[]?] | del(.commits)";
const CHECKS_JQ: &str =
    "[.check_runs[] | {__typename: \"CheckRun\", name, status: (.status | ascii_upcase), conclusion: \
        ((.conclusion // \"\") | ascii_upcase), databaseId: .id, startedAt: .started_at, completedAt: .completed_at, \
        detailsUrl: .details_url}]";

/// GitHub PRs, Actions and statuses through the `gh` CLI.
pub struct GhForge<'a> {
    r: &'a dyn Runner,
    repo: String,
    integration: String,
}

impl<'a> GhForge<'a> {
    /// GitHub repo `repo` (`owner/name`) whose integration branch is `integration`.
    pub fn new(r: &'a dyn Runner, repo: &str, integration: &str) -> Self {
        Self {
            r,
            repo: repo.to_string(),
            integration: integration.to_string(),
        }
    }

    fn ok(&self, a: &[&str]) -> Result<String> {
        ok(self.r, CLI, a)
    }

    fn json(&self, a: &[&str]) -> Result<Value> {
        json(self.r, CLI, a)
    }

    fn api(&self, path: &str, jq: &str) -> Result<String> {
        self.ok(&["api", &format!("repos/{}/{path}", self.repo), "--jq", jq])
    }

    fn probes(&self) -> [String; 3] {
        let r = &self.repo;
        [
            format!("repos/{r}/pulls?state=open&sort=updated&direction=desc&per_page=100"),
            format!("repos/{r}/actions/runs?per_page=50"),
            format!("repos/{r}/branches/{}", self.integration),
        ]
    }
}

impl Forge for GhForge<'_> {
    fn open_prs(&self) -> Result<Vec<Value>> {
        let (owner, name) = self.repo.split_once('/').unwrap_or_default();
        let v = [
            format!("owner={owner}"),
            format!("name={name}"),
            format!("query={PRS_QUERY}"),
        ];
        let a = [
            &["api", "graphql", "--paginate", "--jq", PRS_JQ][..],
            &["-f", &v[0], "-f", &v[1], "-f", &v[2]],
        ];
        let out = self.ok(&a.concat())?;
        Ok(out
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect())
    }

    fn unchanged(&self, etags: &mut Vec<Value>) -> bool {
        let tag = |l: &str| {
            Some(json!(l
                .split_once(':')
                .filter(|(k, _)| k.eq_ignore_ascii_case("etag"))?
                .1
                .trim()))
        };
        let mut new = vec![];
        for (i, path) in self.probes().iter().enumerate() {
            let old = etags.get(i).and_then(Value::as_str).unwrap_or_default();
            let h = format!("If-None-Match: {old}");
            let a: &[&str] = if old.is_empty() {
                &["api", "-i", path]
            } else {
                &["api", "-i", "-H", &h, path]
            };
            let out = self.r.run(CLI, &argv(a)).map(|o| o.stdout).unwrap_or_default();
            let mut lines = out.lines();
            let hit = !old.is_empty() && lines.next().is_some_and(|l| l.split(' ').nth(1) == Some("304"));
            new.push(if hit {
                json!(old)
            } else {
                lines.take_while(|l| !l.trim().is_empty()).find_map(tag).into()
            });
        }
        let same = new
            .iter()
            .zip(etags.iter())
            .filter(|(a, b)| a == b && !a.is_null())
            .count()
            == 3;
        *etags = new;
        same
    }

    fn pr_view(&self, pr: &str, fields: &str) -> Result<Value> {
        self.json(&["pr", "view", pr, "-R", &self.repo, "--json", fields])
    }

    fn pr_body(&self, pr: &str) -> Result<String> {
        self.ok(&["pr", "view", pr, "-R", &self.repo, "--json", "body", "--jq", ".body"])
    }

    fn pr_first_commit(&self, pr: &str) -> Result<String> {
        let q = ".commits[0] | .messageHeadline + \"\\n\" + .messageBody";
        self.ok(&["pr", "view", pr, "-R", &self.repo, "--json", "commits", "--jq", q])
    }

    fn pr_diff(&self, pr: &str) -> Result<String> {
        self.ok(&["pr", "diff", pr, "-R", &self.repo])
    }

    fn pr_files(&self, num: &str) -> Result<String> {
        let jq = r#".[] | [.filename, .previous_filename // empty] | join("\t")"#;
        let path = format!("repos/{}/pulls/{num}/files", self.repo);
        self.ok(&["api", &path, "--paginate", "--jq", jq])
    }

    fn pr_list(&self, state: &str, fields: &str) -> Result<Value> {
        self.json(&[
            "pr", "list", "-R", &self.repo, "--state", state, "--limit", "1000", "--json", fields,
        ])
    }

    fn pr_bodies(&self, search: &str) -> Result<String> {
        let a = [
            "pr", "list", "-R", &self.repo, "--state", "all", "--search", search, "--json", "body", "--jq", ".[].body",
        ];
        self.ok(&a)
    }

    fn pr_create(&self, base: &str, head: &str, title: &str, body: &str) -> Result<String> {
        let a = [
            "pr", "create", "-R", &self.repo, "--base", base, "--head", head, "--title", title, "--body", body,
        ];
        self.ok(&a)
    }

    fn pr_edit_body(&self, pr: &str, body: &str) -> Result<()> {
        self.ok(&["pr", "edit", pr, "-R", &self.repo, "--body", body]).map(drop)
    }

    fn pr_label(&self, pr: &str, add: bool, label: &str) -> Result<()> {
        let flag = if add { "--add-label" } else { "--remove-label" };
        self.ok(&["pr", "edit", pr, "-R", &self.repo, flag, label]).map(drop)
    }

    fn pr_ready(&self, pr: &str) -> Result<()> {
        self.ok(&["pr", "ready", pr, "-R", &self.repo]).map(drop)
    }

    fn pr_close(&self, pr: &str) -> Result<()> {
        self.ok(&["pr", "close", pr, "-R", &self.repo]).map(drop)
    }

    fn merge(&self, pr: &str, may: &MayMerge, flags: &[&str]) -> Result<()> {
        let head = may.head().to_string();
        let at = flags.iter().position(|x| *x == "--subject").unwrap_or(flags.len());
        let (how, message) = flags.split_at_checked(at).unwrap_or((flags, &[]));
        let pin = ["--match-head-commit", head.as_str()];
        self.ok(&[&["pr", "merge", pr, "-R", &self.repo][..], how, &pin, message].concat())
            .map(drop)
    }

    fn branch_head(&self, branch: &str) -> Result<String> {
        Ok(self
            .api(&format!("branches/{branch}"), ".commit.sha")?
            .trim()
            .to_string())
    }

    fn checks(&self, sha: &str) -> Result<Value> {
        let api = format!("repos/{}/commits/{sha}/check-runs?per_page=100", self.repo);
        self.json(&["api", &api, "--jq", CHECKS_JQ])
    }

    fn failed_runs(&self, head: &str) -> Result<String> {
        let jq = ".workflow_runs[] | select(.conclusion==\"failure\") | \"\\(.id) \\(.path|split(\"/\")|last)\"";
        self.api(&format!("actions/runs?head_sha={head}"), jq)
    }

    fn job_count(&self, run: &str) -> Result<String> {
        self.api(&format!("actions/runs/{run}/jobs"), ".total_count")
    }

    fn run_status(&self, run: &str) -> Result<String> {
        self.api(&format!("actions/runs/{run}"), ".status + \" \" + .updated_at")
    }

    fn head_runs(&self, head: &str) -> Result<String> {
        let jq = ".workflow_runs[] | \"\\(.id) \\(.workflow_id) \\(.status)\"";
        self.api(&format!("actions/runs?head_sha={head}"), jq)
    }

    fn commit_runs(&self, head: &str, fields: &str) -> Result<Value> {
        self.json(&["run", "list", "-R", &self.repo, "-c", head, "--json", fields])
    }

    fn branch_run(&self, branch: &str) -> Result<Value> {
        self.json(&[
            "run", "list", "-R", &self.repo, "--branch", branch, "--limit", "1", "--json", "url",
        ])
    }

    fn last_run(&self, workflow: &str, branch: &str, event: &str) -> Result<Value> {
        let a = [
            "run",
            "list",
            "-R",
            &self.repo,
            "-w",
            workflow,
            "-b",
            branch,
            "-e",
            event,
            "-s",
            "completed",
            "-L",
            "1",
            "--json",
            "databaseId,conclusion,url",
        ];
        self.json(&a)
    }

    fn workflow_run(&self, workflow: &str, sha: &str) -> Result<Value> {
        self.json(&[
            "run",
            "list",
            "-R",
            &self.repo,
            "-w",
            workflow,
            "-c",
            sha,
            "--json",
            "databaseId",
            "-L",
            "1",
        ])
    }

    fn run_view(&self, run: &str, fields: &str) -> Result<Value> {
        self.json(&["run", "view", run, "-R", &self.repo, "--json", fields])
    }

    fn run_log(&self, run: &str) -> Result<String> {
        self.ok(&["run", "view", run, "-R", &self.repo, "--log-failed"])
    }

    fn annotations(&self, job: &str) -> Result<Value> {
        self.json(&["api", &format!("repos/{}/check-runs/{job}/annotations", self.repo)])
    }

    fn rerun(&self, run: &str, how: Rerun) -> Result<()> {
        let repo = self.repo.as_str();
        match how {
            Rerun::All => self.ok(&["run", "rerun", run, "-R", repo]),
            Rerun::Failed => self.ok(&["run", "rerun", run, "-R", repo, "--failed"]),
            Rerun::Flaky => self.ok(&["run", "rerun", run, "--failed", "-R", repo]),
            Rerun::Job => self.ok(&["run", "rerun", "--job", run, "-R", repo]),
        }
        .map(drop)
    }

    fn dispatch(&self, workflow: &str, at: &str) -> Result<()> {
        self.ok(&["workflow", "run", workflow, "-R", &self.repo, "--ref", at])
            .map(drop)
    }

    fn artifacts(&self, run: &str) -> Result<String> {
        self.api(&format!("actions/runs/{run}/artifacts"), ".artifacts[].name")
    }

    fn artifact(&self, run: &str, name: &str, dir: &str) -> Result<()> {
        self.ok(&["run", "download", run, "-R", &self.repo, "-n", name, "-D", dir])
            .map(drop)
    }

    fn strict(&self, branch: &str) -> bool {
        let read = |path: &str, jq: &str| self.api(path, jq).ok();
        let rule =
            ".[] | select(.type == \"required_status_checks\") | .parameters.strict_required_status_checks_policy";
        (read(&format!("rules/branches/{branch}"), rule).filter(|o| !o.trim().is_empty()))
            .or_else(|| {
                read(
                    &format!("branches/{branch}/protection"),
                    ".required_status_checks.strict",
                )
            })
            .is_some_and(|o| o.trim() == "true")
    }

    fn protection(&self, branch: &str) -> Result<Out> {
        let path = format!("repos/{}/branches/{branch}/protection", self.repo);
        self.r.run(CLI, &argv(&["api", &path]))
    }

    fn set_status(&self, sha: &str, (state, context, text): (&str, &str, &str), url: Option<&str>) -> Result<()> {
        let mut a = vec![
            "api".to_string(),
            "-X".into(),
            "POST".into(),
            format!("repos/{}/statuses/{sha}", self.repo),
            "-f".into(),
            format!("state={state}"),
            "-f".into(),
            format!("context={context}"),
            "-f".into(),
            format!("description={text}"),
        ];
        if let Some(u) = url {
            a.extend(["-f".into(), format!("target_url={u}")]);
        }
        ok(self.r, CLI, &a).map(drop)
    }

    fn has_file(&self, path: &str, at: &str) -> bool {
        let api = format!("repos/{}/contents/{path}?ref={at}", self.repo);
        self.ok(&["api", &api, "--silent"]).is_ok()
    }

    fn visibility(&self) -> Result<Value> {
        self.json(&["repo", "view", &self.repo, "--json", "visibility"])
    }

    fn set_secret(&self, name: &str, value: &str) -> Result<Out> {
        self.r
            .run_in(CLI, &argv(&["secret", "set", name, "-R", &self.repo]), value)
    }

    fn labels(&self, search: &str) -> Result<Value> {
        self.json(&[
            "label", "list", "--repo", &self.repo, "--search", search, "--json", "name", "--limit", "100",
        ])
    }

    fn label_create(&self, label: &str) -> Result<()> {
        self.ok(&["label", "create", label, "--repo", &self.repo, "--force"])
            .map(drop)
    }

    fn release_sums(&self, tag: &str) -> Result<String> {
        self.ok(&[
            "release",
            "download",
            tag,
            "-R",
            &self.repo,
            "-p",
            "SHA256SUMS",
            "-O",
            "-",
        ])
    }

    fn release_asset(&self, tag: &str, name: &str) -> Result<crate::release::Source> {
        Ok(crate::release::Source::Url(crate::release::github_url(
            &self.repo, tag, name,
        )))
    }
}

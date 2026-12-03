use super::Tracker;
use crate::runner::{json, ok, Runner};
use anyhow::Result;
use serde_json::Value;

const ISSUES_QUERY: &str = "query($owner:String!,$name:String!,$since:DateTime,$endCursor:String){repository(owner:$owner,\
name:$name){issues(states:STATES,filterBy:{since:$since},first:100,after:$endCursor){pageInfo{hasNextPage endCursor}nodes{\
number title state body createdAt updatedAt labels(first:20){nodes{name}} timelineItems(itemTypes:[CROSS_REFERENCED_EVENT],\
first:20){nodes{...on CrossReferencedEvent{source{...on PullRequest{state}}}}}}}}}";
const ISSUES_JQ: &str =
    ".data.repository.issues.nodes[] | {number, title, state, created: .createdAt, updated: .updatedAt, \
labels: [.labels.nodes[].name], ac: (.body | test(\"acceptance criteria|(^|\\\\n)#+ *ac *(\\\\n|$)\"; \"i\")), \
pr: any(.timelineItems.nodes[].source.state?; . == \"MERGED\" or . == \"CLOSED\")}";

/// GitHub issues through the `gh` CLI.
pub struct GhTracker<'a> {
    r: &'a dyn Runner,
    repo: String,
}

impl<'a> GhTracker<'a> {
    /// The issues of GitHub repo `repo` (`owner/name`).
    pub fn new(r: &'a dyn Runner, repo: &str) -> Self {
        Self {
            r,
            repo: repo.to_string(),
        }
    }

    fn ok(&self, a: &[&str]) -> Result<String> {
        ok(self.r, "gh", a)
    }

    fn json(&self, a: &[&str]) -> Result<Value> {
        json(self.r, "gh", a)
    }
}

impl Tracker for GhTracker<'_> {
    fn view(&self, n: &str, fields: &str) -> Result<Value> {
        self.json(&["issue", "view", n, "-R", &self.repo, "--json", fields])
    }

    fn rest(&self, n: u64) -> Result<Value> {
        self.json(&["api", &format!("repos/{}/issues/{n}", self.repo)])
    }

    fn find_by_title(&self, title: &str, state: &str, fields: &str, limit: Option<&str>) -> Result<Value> {
        let search = format!("\"{title}\" in:title");
        let mut a = vec![
            "issue", "list", "-R", &self.repo, "--state", state, "--search", &search, "--json", fields,
        ];
        a.extend(limit.into_iter().flat_map(|l| ["--limit", l]));
        self.json(&a)
    }

    fn list(&self, state: &str, fields: &str) -> Result<Value> {
        self.json(&[
            "issue", "list", "-R", &self.repo, "--state", state, "--limit", "1000", "--json", fields,
        ])
    }

    fn backlog(&self, since: Option<&str>) -> Result<Vec<Value>> {
        let since = since.map(|s| format!("since={s}"));
        let q = ISSUES_QUERY.replace("STATES", if since.is_some() { "[OPEN,CLOSED]" } else { "OPEN" });
        let (owner, name) = self.repo.split_once('/').unwrap_or_default();
        let v = [format!("owner={owner}"), format!("name={name}"), format!("query={q}")];
        let mut a = ["api", "graphql", "--paginate", "--jq", ISSUES_JQ]
            .map(String::from)
            .to_vec();
        a.extend(v.into_iter().chain(since).flat_map(|x| ["-f".into(), x]));
        let out = ok(self.r, "gh", &a)?;
        Ok(out
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect())
    }

    fn closed(&self, ns: &[u64]) -> Result<Value> {
        let (owner, name) = self.repo.split_once('/').unwrap_or_default();
        let each: String = ns
            .iter()
            .map(|n| format!("i{n}:issueOrPullRequest(number:{n}){{__typename ...on Issue{{state}}}}"))
            .collect();
        let q = format!("query=query($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{{each}}}}}");
        let (o, n) = (format!("owner={owner}"), format!("name={name}"));
        self.json(&["api", "graphql", "-f", &o, "-f", &n, "-f", &q])
    }

    fn file(&self, title: &str, body: &str) -> Result<String> {
        self.ok(&["issue", "create", "-R", &self.repo, "--title", title, "--body", body])
    }

    fn amend(&self, n: u64, body: &str) -> Result<()> {
        self.ok(&["issue", "edit", &n.to_string(), "-R", &self.repo, "--body", body])
            .map(drop)
    }

    fn comment(&self, n: u64, body: &str) -> Result<()> {
        self.ok(&["issue", "comment", &n.to_string(), "-R", &self.repo, "--body", body])
            .map(drop)
    }

    fn close(&self, n: u64, reason: Option<&str>, comment: Option<&str>) -> Result<()> {
        let n = n.to_string();
        let mut a = vec!["issue", "close", &n, "-R", &self.repo];
        a.extend(reason.into_iter().flat_map(|r| ["--reason", r]));
        a.extend(comment.into_iter().flat_map(|c| ["--comment", c]));
        self.ok(&a).map(drop)
    }

    fn reopen(&self, n: u64) -> Result<()> {
        self.ok(&["issue", "reopen", &n.to_string(), "-R", &self.repo])
            .map(drop)
    }

    fn label(&self, n: u64, labels: &str) -> Result<()> {
        self.ok(&["issue", "edit", &n.to_string(), "-R", &self.repo, "--add-label", labels])
            .map(drop)
    }

    fn unlabel(&self, n: u64, label: &str) -> Result<()> {
        self.ok(&[
            "issue",
            "edit",
            &n.to_string(),
            "-R",
            &self.repo,
            "--remove-label",
            label,
        ])
        .map(drop)
    }

    fn retitle(&self, n: u64, title: &str) -> Result<()> {
        self.ok(&["issue", "edit", &n.to_string(), "-R", &self.repo, "--title", title])
            .map(drop)
    }

    fn command(&self, verb: &str, n: u64, extra: &str) -> String {
        let cmd = format!("gh issue {verb} {n} -R {}", self.repo);
        if extra.is_empty() {
            cmd
        } else {
            format!("{cmd} {extra}")
        }
    }
}

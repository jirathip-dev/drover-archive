use crate::config::{Fleet, ForgeKind, TrackerKind};

/// Where a link to a fleet's issue, PR or folder goes: drover's own sheet, or GitHub's page on a `github` fleet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Sheet { path: String, label: String },
    Url(String),
}

impl Link {
    /// The sheet's path or the page's url.
    pub fn target(&self) -> &str {
        match self {
            Link::Sheet { path, .. } => path,
            Link::Url(u) => u,
        }
    }

    /// As text: the page's url, or the sheet's plain label (`<fleet>#N`), never a url to a page that does not exist.
    pub fn text(&self) -> &str {
        match self {
            Link::Sheet { label, .. } => label,
            Link::Url(u) => u,
        }
    }
}

fn github(f: &Fleet, rest: &str) -> Link {
    Link::Url(format!("https://github.com/{}/{rest}", f.repo))
}

fn sheet(path: String, label: String) -> Link {
    Link::Sheet { path, label }
}

/// Issue `n` of `f`: its issue sheet on a `local` tracker.
pub fn issue(f: &Fleet, n: u64) -> Link {
    match f.tracker {
        TrackerKind::Gh => github(f, &format!("issues/{n}")),
        TrackerKind::Local => sheet(format!("/screens/issues/{}/{n}", f.name), format!("{}#{n}", f.name)),
    }
}

/// PR `n` of `f`: its PR sheet on a `local` forge.
pub fn pr(f: &Fleet, n: u64) -> Link {
    match f.forge {
        ForgeKind::Github => github(f, &format!("pull/{n}")),
        ForgeKind::Local => sheet(format!("/screens/prs/{}/{n}", f.name), format!("{} PR #{n}", f.name)),
    }
}

/// PR `n`'s checks: the PR sheet (its check rows) on a `local` forge.
pub fn checks(f: &Fleet, n: u64) -> Link {
    match f.forge {
        ForgeKind::Github => github(f, &format!("pull/{n}/checks")),
        ForgeKind::Local => pr(f, n),
    }
}

/// Commit `sha` of `f`: the bare sha on a `local` forge.
pub fn commit(f: &Fleet, sha: &str) -> String {
    match f.forge {
        ForgeKind::Github => github(f, &format!("commit/{sha}")).text().into(),
        ForgeKind::Local => sha.into(),
    }
}

/// Issue `n`'s design or ADR folder `dir` at `sha`: its folder sheet on a `local` forge.
pub fn folder(f: &Fleet, n: u64, sha: &str, dir: &str) -> Link {
    let dir = dir.trim_end_matches('/');
    match f.forge {
        ForgeKind::Github => github(f, &format!("tree/{sha}/{dir}/")),
        ForgeKind::Local => sheet(
            format!("/screens/designs/{}/{n}?sha={sha}&dir={dir}", f.name),
            format!("`{dir}/` at {sha:.7}"),
        ),
    }
}

fn portal(host: &str, port: Option<u16>, fleet: &str, kind: &str, n: u64) -> anyhow::Result<String> {
    let valid = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    let label = |s: &str| {
        !s.is_empty()
            && !s.starts_with('-')
            && !s.ends_with('-')
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let port = port.filter(|&p| p != 443);
    anyhow::ensure!(
        host.ends_with(".ts.net")
            && host.split('.').all(label)
            && port != Some(0)
            && valid(fleet)
            && n > 0
            && matches!(kind, "issue" | "pr"),
        "invalid private forge target"
    );
    let port = port.map_or_else(String::new, |p| format!(":{p}"));
    Ok(format!("https://{host}{port}/?forge={kind}/{fleet}/{n}"))
}

pub(crate) fn record(
    ctx: &crate::Ctx,
    cfg: &crate::config::Config,
    r: &dyn crate::runner::Runner,
    (fleet, kind, n, diff): (&str, &str, u64, bool),
) -> anyhow::Result<serde_json::Value> {
    let f = cfg.fleet(fleet)?;
    let host = cfg
        .serve
        .allowed_hosts
        .iter()
        .find(|h| h.ends_with(".ts.net"))
        .ok_or_else(|| anyhow::anyhow!("no private board host configured"))?;
    let url = portal(host, cfg.serve.tailscale_https_port, fleet, kind, n)?;
    let num = n.to_string();
    if kind == "issue" {
        anyhow::ensure!(
            f.tracker == TrackerKind::Local && !diff,
            "expected a local issue without --diff"
        );
        let issue = f
            .tracker(ctx, r)
            .view(&num, "number,title,state,body,labels,comments")?;
        return Ok(serde_json::json!({"url":url,"issue":issue}));
    }
    anyhow::ensure!(f.forge == ForgeKind::Local, "expected a local PR");
    let forge = f.forge(ctx, r);
    let pr = forge.pr_view(
        &num,
        "number,title,state,body,baseRefName,headRefName,headRefOid,statusCheckRollup",
    )?;
    let patch = diff.then(|| forge.pr_diff(&num)).transpose()?;
    if diff {
        anyhow::ensure!(
            pr.get("headRefOid") == forge.pr_view(&num, "headRefOid")?.get("headRefOid"),
            "PR moved during diff, retry"
        );
    }
    Ok(
        serde_json::json!({"url":url,"files":format!("{url}/files"),"checks":format!("{url}/checks"),"pr":pr,"diff":patch}),
    )
}

#[cfg(test)]
mod tests {
    use super::portal;

    #[test]
    fn private_links_reject_paths_and_other_hosts() {
        assert_eq!(
            portal("board.test.ts.net", None, "app", "pr", 42).ok().as_deref(),
            Some("https://board.test.ts.net/?forge=pr/app/42")
        );
        assert_eq!(
            portal("board.test.ts.net", Some(443), "app", "issue", 7)
                .ok()
                .as_deref(),
            Some("https://board.test.ts.net/?forge=issue/app/7")
        );
        assert_eq!(
            portal("board.test.ts.net", Some(7443), "app", "pr", 42).ok().as_deref(),
            Some("https://board.test.ts.net:7443/?forge=pr/app/42")
        );
        assert!(portal("example.org", None, "app", "pr", 42).is_err());
        assert!(portal(".ts.net", None, "app", "pr", 42).is_err());
        assert!(portal("-bad.ts.net", None, "app", "pr", 42).is_err());
        assert!(portal("bad_host.ts.net", None, "app", "pr", 42).is_err());
        assert!(portal("board.test.ts.net", Some(0), "app", "pr", 42).is_err());
        assert!(portal("board.test.ts.net", None, "../app", "issue", 1).is_err());
        assert!(portal("board.test.ts.net", None, "app", "issue", 0).is_err());
        assert!(portal("board.test.ts.net", None, "app", "commit", 1).is_err());
    }
}

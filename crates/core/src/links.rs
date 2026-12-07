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

/// The CI host a mirror's URL names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    Gitlab,
    Azure,
    Github,
}

impl Host {
    /// The host's name as rows and events show it.
    pub fn word(self) -> &'static str {
        match self {
            Host::Gitlab => "gitlab",
            Host::Azure => "azure",
            Host::Github => "github",
        }
    }
}

/// A mirror's project on its CI host: `group/sub/repo`, `org/project/repo` or `owner/repo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub host: Host,
    pub path: String,
}

fn split(url: &str) -> Option<(String, String)> {
    let u = url.trim();
    let (authority, path) = match u.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?,
        None => u.split_once(':')?,
    };
    let host = authority.rsplit('@').next()?.split(':').next()?.to_ascii_lowercase();
    let path = path.trim_matches('/').trim_end_matches(".git").trim_matches('/');
    Some((host, path.to_string()))
}

/// The project a mirror's URL names on a CI host drover reads; None: not watched.
pub fn project(url: &str) -> Option<Project> {
    let (host, path) = split(url)?;
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let (host, path) = match host.as_str() {
        "gitlab.com" if parts.len() >= 2 => (Host::Gitlab, parts.join("/")),
        "github.com" if parts.len() == 2 => (Host::Github, parts.join("/")),
        "ssh.dev.azure.com" => match parts.as_slice() {
            ["v3", org, project, repo] => (Host::Azure, format!("{org}/{project}/{repo}")),
            _ => return None,
        },
        "dev.azure.com" => match parts.as_slice() {
            [org, project, "_git", repo] => (Host::Azure, format!("{org}/{project}/{repo}")),
            _ => return None,
        },
        h if h.ends_with(".visualstudio.com") => match parts.as_slice() {
            [project, "_git", repo] => {
                let org = h.trim_end_matches(".visualstudio.com");
                (Host::Azure, format!("{org}/{project}/{repo}"))
            }
            _ => return None,
        },
        _ => return None,
    };
    Some(Project { host, path })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(url: &str) -> Option<(Host, String)> {
        project(url).map(|p| (p.host, p.path))
    }

    #[test]
    fn each_url_form_names_its_host_and_path() {
        let gl = Some((Host::Gitlab, "group/sub/repo".to_string()));
        assert_eq!(p("git@gitlab.com:group/sub/repo.git"), gl);
        assert_eq!(p("https://gitlab.com/group/sub/repo"), gl);
        assert_eq!(p("ssh://git@gitlab.com/group/sub/repo.git"), gl);
        let az = Some((Host::Azure, "org/project/repo".to_string()));
        assert_eq!(p("git@ssh.dev.azure.com:v3/org/project/repo"), az);
        assert_eq!(p("https://dev.azure.com/org/project/_git/repo"), az);
        assert_eq!(p("https://org@dev.azure.com/org/project/_git/repo"), az);
        assert_eq!(p("https://org.visualstudio.com/project/_git/repo"), az);
        let gh = Some((Host::Github, "owner/repo".to_string()));
        assert_eq!(p("git@github.com:owner/repo.git"), gh);
        assert_eq!(p("https://github.com/owner/repo"), gh);
    }

    #[test]
    fn any_other_url_is_not_watched() {
        for u in [
            "/srv/mirror.git",
            "file:///srv/mirror.git",
            "git@git.example.org:a/b.git",
            "https://github.com/owner",
            "https://dev.azure.com/org/project",
        ] {
            assert_eq!(p(u), None, "{u}");
        }
    }
}

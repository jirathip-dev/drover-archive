//! A local forge's releases folder (`release = "local"`, slice 1 step 8): `<forge_path's parent>/releases/<fleet>/<tag>/`
//! holds a release's binaries and its `SHA256SUMS`. The main host reads it in place; another host reads it over the
//! same ssh its `forge_url` takes (`ssh <main-host> cat …`), never a new service.
use crate::config::{Fleet, ReleaseKind};
use crate::release::Source;
use crate::runner::Runner;
use anyhow::{bail, Context, Result};
use std::path::PathBuf;

/// Its checksums file, beside the binaries.
pub const SUMS: &str = "SHA256SUMS";

/// Where this host finds a fleet's releases folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Folder {
    /// On this host (the main host: its bare repo is here).
    Here(PathBuf),
    /// On `host`, at `dir` (relative: under the login's home), read over ssh.
    Away { host: String, dir: String },
}

/// `(host, path)` of an ssh `forge_url`: `ssh://[user@]host/path` or `[user@]host:path`; a path under `~/` comes back
/// relative to the login's home. None: not an ssh url, or one with a port (drover's ssh never passes one).
pub fn ssh_parts(url: &str) -> Option<(String, String)> {
    let (host, path) = match url.strip_prefix("ssh://") {
        Some(rest) => {
            let (host, path) = rest.split_once('/')?;
            (host, format!("/{path}"))
        }
        None if !url.contains("://") => {
            let (host, path) = url.split_once(':')?;
            (host, path.to_string())
        }
        None => return None,
    };
    if host.is_empty() || host.contains(':') || path.trim_matches('/').is_empty() {
        return None;
    }
    let path = path
        .strip_prefix("/~/")
        .or_else(|| path.strip_prefix("~/"))
        .map_or(path.clone(), str::to_string);
    Some((host.to_string(), path))
}

/// Fleet `f`'s releases folder as this host reaches it: here when its bare repo is here, else over `forge_url`'s ssh.
pub fn folder(f: &Fleet) -> Result<Folder> {
    match f.release_mode() {
        ReleaseKind::Local => {}
        ReleaseKind::Mirror => bail!(
            "fleet {} has release = \"mirror\": its mirror's own pipeline publishes; no host reads its releases",
            f.name
        ),
        ReleaseKind::Github => bail!("fleet {} has release = \"github\": its releases are GitHub's", f.name),
    }
    if let Some(d) = f.releases_dir().filter(|_| f.forge_dir().is_some_and(|b| b.exists())) {
        return Ok(Folder::Here(d));
    }
    let url = f.forge_url.as_deref().with_context(|| {
        format!(
            "fleet {}: no bare repo on this host and no forge_url to reach the main host's releases",
            f.name
        )
    })?;
    let (host, path) = ssh_parts(url).with_context(|| format!("forge_url {url} is not an ssh url"))?;
    let parent = path.rsplit_once('/').map_or("", |(p, _)| p);
    let dir = if parent.is_empty() && path.starts_with('/') {
        "/releases".to_string()
    } else if parent.is_empty() {
        "releases".to_string()
    } else {
        format!("{parent}/releases")
    };
    Ok(Folder::Away {
        host,
        dir: format!("{dir}/{}", f.name),
    })
}

/// `name` of release `tag`'s file path in `folder`'s terms.
fn file(dir: &str, tag: &str, name: &str) -> String {
    format!("{dir}/{tag}/{name}")
}

/// The `cat` of `path` on `host` through drover's own ssh (`hosts::On`): its program and argv.
fn cat(r: &dyn Runner, host: &str, path: &str) -> (String, Vec<String>) {
    crate::hosts::On::new(r, Some(host)).wrap("cat", &[path.to_string()])
}

/// Release `tag`'s `SHA256SUMS` text.
pub fn sums(r: &dyn Runner, folder: &Folder, tag: &str) -> Result<String> {
    match folder {
        Folder::Here(d) => {
            let p = d.join(tag).join(SUMS);
            std::fs::read_to_string(&p).with_context(|| format!("local forge: no release {tag} ({})", p.display()))
        }
        Folder::Away { host, dir } => {
            let (prog, args) = cat(r, host, &file(dir, tag, SUMS));
            let o = r.run(&prog, &args)?;
            if o.code != 0 {
                bail!("local forge: no release {tag} on {host}: {}", o.stderr.trim());
            }
            Ok(o.stdout)
        }
    }
}

/// Where a host fetches asset `name` of release `tag`: the file itself here, `ssh <host> cat …` from another host.
pub fn source(r: &dyn Runner, folder: &Folder, tag: &str, name: &str) -> Source {
    match folder {
        Folder::Here(d) => Source::File(d.join(tag).join(name).to_string_lossy().into_owned()),
        Folder::Away { host, dir } => {
            let (prog, args) = cat(r, host, &file(dir, tag, name));
            Source::Command(crate::hosts::quote(&prog, &args))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ssh_parts;

    #[test]
    fn an_ssh_forge_url_gives_its_host_and_a_home_relative_or_absolute_path() {
        let p = |u: &str| ssh_parts(u).map(|(h, p)| format!("{h} {p}"));
        assert_eq!(
            p("ssh://mini/~/forge/herdsman.git").as_deref(),
            Some("mini forge/herdsman.git")
        );
        assert_eq!(
            p("ssh://me@mini/srv/forge/x.git").as_deref(),
            Some("me@mini /srv/forge/x.git")
        );
        assert_eq!(p("mini:~/forge/x.git").as_deref(), Some("mini forge/x.git"));
        assert_eq!(p("mini:forge/x.git").as_deref(), Some("mini forge/x.git"));
        assert_eq!(p("ssh://mini:2222/~/forge/x.git"), None);
        assert_eq!(p("https://gitlab.com/x.git"), None);
        assert_eq!(p("/abs/forge/x.git"), None);
    }
}

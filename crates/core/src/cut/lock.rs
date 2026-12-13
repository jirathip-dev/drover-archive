use super::spec::{Lockfile, Target};
use crate::gate::refused;
use crate::runner::{argv, Runner};
use anyhow::Result;
use std::collections::BTreeSet;
use std::path::Path;

/// Ecosystem lockfile refresher kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Cargo,
    Npm,
    Pnpm,
    Yarn,
}

/// Resolved lockfile refresher command scoped to one repo-relative directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub kind: Kind,
    pub dir: String,
}

impl Plan {
    /// Repo-relative lockfile path refreshed by this plan.
    pub fn file(&self) -> String {
        let name = match self.kind {
            Kind::Cargo => "Cargo.lock",
            Kind::Npm => "package-lock.json",
            Kind::Pnpm => "pnpm-lock.yaml",
            Kind::Yarn => "yarn.lock",
        };
        if self.dir.is_empty() {
            name.to_string()
        } else {
            format!("{}/{name}", self.dir)
        }
    }

    /// Fixed command and worktree-scoped arguments executed by this plan.
    pub fn cmd(&self, worktree: &Path) -> (&'static str, Vec<String>) {
        let target_dir = if self.dir.is_empty() {
            worktree.to_path_buf()
        } else {
            worktree.join(&self.dir)
        };
        let dir = target_dir.to_string_lossy().into_owned();
        match self.kind {
            Kind::Cargo => {
                let manifest = target_dir.join("Cargo.toml").to_string_lossy().into_owned();
                (
                    "cargo",
                    vec![
                        "update".into(),
                        "--manifest-path".into(),
                        manifest,
                        "--workspace".into(),
                        "--offline".into(),
                    ],
                )
            }
            Kind::Npm => (
                "npm",
                argv(&["--prefix", &dir, "install", "--package-lock-only", "--ignore-scripts"]),
            ),
            Kind::Pnpm => (
                "pnpm",
                argv(&["--dir", &dir, "install", "--lockfile-only", "--ignore-scripts"]),
            ),
            Kind::Yarn => ("yarn", argv(&["--cwd", &dir, "install", "--mode=update-lockfile"])),
        }
    }
}

fn target_dir(rel: &str) -> String {
    match Path::new(rel).parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_string_lossy().replace('\\', "/"),
        _ => String::new(),
    }
}

fn dirs_for(targets: &[Target], cargo: bool) -> Vec<String> {
    let mut seen = BTreeSet::new();
    for t in targets {
        match t {
            Target::Cargo { path } if cargo => {
                seen.insert(target_dir(path));
            }
            Target::PackageJson { path } if !cargo => {
                seen.insert(target_dir(path));
            }
            _ => {}
        }
    }
    if seen.is_empty() {
        seen.insert(String::new());
    }
    seen.into_iter().collect()
}

/// Resolve every lockfile refresher that applies under `root` and adjacent to `targets`.
pub fn resolve(root: &Path, mode: Lockfile, targets: &[Target]) -> Vec<Plan> {
    match mode {
        Lockfile::None => Vec::new(),
        Lockfile::Cargo => dirs_for(targets, true)
            .into_iter()
            .map(|dir| Plan { kind: Kind::Cargo, dir })
            .collect(),
        Lockfile::Npm => dirs_for(targets, false)
            .into_iter()
            .map(|dir| Plan { kind: Kind::Npm, dir })
            .collect(),
        Lockfile::Pnpm => dirs_for(targets, false)
            .into_iter()
            .map(|dir| Plan { kind: Kind::Pnpm, dir })
            .collect(),
        Lockfile::Yarn => dirs_for(targets, false)
            .into_iter()
            .map(|dir| Plan { kind: Kind::Yarn, dir })
            .collect(),
        Lockfile::Auto => {
            let mut out = Vec::new();
            let mut cargo_dirs: BTreeSet<String> = BTreeSet::from([String::new()]);
            let mut js_dirs: BTreeSet<String> = BTreeSet::from([String::new()]);
            for t in targets {
                match t {
                    Target::Cargo { path } => {
                        cargo_dirs.insert(target_dir(path));
                    }
                    Target::PackageJson { path } => {
                        js_dirs.insert(target_dir(path));
                    }
                    _ => {}
                }
            }
            for dir in cargo_dirs {
                let base = if dir.is_empty() {
                    root.to_path_buf()
                } else {
                    root.join(&dir)
                };
                if base.join("Cargo.lock").is_file() {
                    out.push(Plan { kind: Kind::Cargo, dir });
                }
            }
            for dir in js_dirs {
                let base = if dir.is_empty() {
                    root.to_path_buf()
                } else {
                    root.join(&dir)
                };
                if base.join("pnpm-lock.yaml").is_file() {
                    out.push(Plan { kind: Kind::Pnpm, dir });
                } else if base.join("package-lock.json").is_file() {
                    out.push(Plan { kind: Kind::Npm, dir });
                } else if base.join("yarn.lock").is_file() {
                    out.push(Plan { kind: Kind::Yarn, dir });
                }
            }
            out
        }
    }
}

/// Refresh lockfiles inside `worktree` using fixed argv through `Runner`.
pub fn refresh(r: &dyn Runner, worktree: &Path, mode: Lockfile, targets: &[Target]) -> Result<Vec<String>> {
    let plans = resolve(worktree, mode, targets);
    let mut touched = Vec::new();
    for plan in plans {
        let (bin, args) = plan.cmd(worktree);
        let out = match r.run(bin, &args) {
            Ok(o) => o,
            Err(e) => {
                return refused(
                    "LOCKFILE_FAILED",
                    format!("`{bin} {}` failed to start: {e}", args.join(" ")),
                );
            }
        };
        if out.code != 0 {
            let detail = if out.stderr.trim().is_empty() {
                out.stdout.trim()
            } else {
                out.stderr.trim()
            };
            let tail: Vec<&str> = detail.lines().rev().take(6).collect();
            let tail: Vec<&str> = tail.into_iter().rev().collect();
            return refused(
                "LOCKFILE_FAILED",
                format!("`{bin} {}` exited {}: {}", args.join(" "), out.code, tail.join(" | ")),
            );
        }
        let file = plan.file();
        if worktree.join(&file).is_file() {
            touched.push(file);
        }
    }
    Ok(touched)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::Refusal;
    use crate::runner::Out;
    use std::fs;

    struct FailStart;
    impl Runner for FailStart {
        fn run(&self, _prog: &str, _args: &[String]) -> Result<Out> {
            anyhow::bail!("binary not found")
        }
        fn sleep(&self, _secs: u64) {}
    }

    #[test]
    fn resolves_root_and_subdir_lockfiles_deterministically() {
        let d = std::env::temp_dir().join(format!("drover-cut-lock-{}", crate::runner::pid()));
        fs::remove_dir_all(&d).ok();
        fs::create_dir_all(d.join("web")).unwrap();
        let targets = vec![
            Target::Cargo {
                path: "Cargo.toml".into(),
            },
            Target::PackageJson {
                path: "web/package.json".into(),
            },
        ];
        assert_eq!(resolve(&d, Lockfile::Auto, &targets), Vec::<Plan>::new());
        fs::write(d.join("Cargo.lock"), "").unwrap();
        fs::write(d.join("web/pnpm-lock.yaml"), "").unwrap();
        assert_eq!(
            resolve(&d, Lockfile::Auto, &targets),
            vec![
                Plan {
                    kind: Kind::Cargo,
                    dir: String::new(),
                },
                Plan {
                    kind: Kind::Pnpm,
                    dir: "web".into(),
                },
            ]
        );
        assert_eq!(resolve(&d, Lockfile::None, &targets), Vec::<Plan>::new());
        let err = refresh(&FailStart, &d, Lockfile::Cargo, &targets).unwrap_err();
        assert_eq!(err.downcast_ref::<Refusal>().map(|r| r.code), Some("LOCKFILE_FAILED"));
        fs::remove_dir_all(&d).ok();
    }
}

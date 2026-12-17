use super::area::{Area, Built, Req};
use super::parts::{rows_list, section};
use crate::api::{DesignFile, DesignFleet, DesignFolder, DesignRenders, Designs};
use crate::config::{Fleet, TrackerKind};
use crate::events::{working, Event, Json};
use crate::serve::kit::{plain, sheet, text, titled, url, Kind};
use crate::serve::{Config, Ctx, Server};
use blocks_core as k;
use std::collections::BTreeMap;

pub(super) const AREA: Area = Area {
    screen,
    action: |_, _| None,
    owner: &[],
};

const DESIGN: &str = "refs/remotes/origin/design";

fn screen(s: &Server<'_>, ctx: &Ctx, r: &Req<'_>) -> Option<Built> {
    (r.path == "/screens/designs").then(|| Built::Block(list(&s.designs(ctx))))
}

pub(in crate::serve) fn is_folder(d: &str) -> bool {
    let named = d
        .split_once('-')
        .is_some_and(|(n, slug)| !slug.is_empty() && (n == "unknown" || n.parse::<u64>().is_ok()));
    named && !d.contains(['/', '\\']) && d != "." && d != ".."
}

fn issue_of(folder: &str) -> Option<u64> {
    folder.split_once('-')?.0.parse().ok()
}

fn approved<'a>(ev: &'a [Event], f: &str, folder: &str) -> Option<&'a str> {
    (ev.iter().rev())
        .find(|e| e.kind == "design-approved" && e.fleet == f && e.str("design_folder") == Some(folder))
        .and_then(|e| e.str("design_sha"))
}

fn title(ctx: &Ctx, f: &Fleet, n: u64) -> String {
    let t = match f.tracker {
        TrackerKind::Local => crate::tracker::local::LocalTracker::new(ctx, &f.name, f.issue_start.unwrap_or(1))
            .get(n)
            .ok()
            .flatten()
            .map(|i| i.title),
        TrackerKind::Gh => {
            crate::gh::cached_spec(ctx, &f.name, n).and_then(|v| v.at("title").as_str().map(String::from))
        }
    };
    t.unwrap_or_default()
}

fn kind(p: &str) -> &'static str {
    let ext = std::path::Path::new(p)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    match ext.as_deref() {
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "svg") => "image",
        Some("html" | "htm") => "page",
        _ => "file",
    }
}

fn list(d: &Designs) -> k::Block {
    let mut blocks: Vec<k::Block> = (d.fleets.iter().filter(|f| !f.folders.is_empty()))
        .map(|f| {
            let rows = (f.folders.iter())
                .map(|x| {
                    let head = x
                        .issue
                        .map_or_else(|| x.folder.clone(), |n| format!("#{n} {}", x.title));
                    let n = x.issue.unwrap_or(0);
                    titled(format!("design-{}-{}", f.fleet, x.folder), head.trim())
                        .subtitle(plain(format!("{} · {} · {} renders", x.folder, x.state, x.renders)))
                        .tap(sheet(format!("/screens/designs/{}/{n}?dir={}", f.fleet, x.folder)))
                        .block()
                })
                .collect();
            section(
                &format!("designs-{}", f.fleet),
                &f.fleet,
                vec![rows_list(&format!("designs-{}-list", f.fleet), rows)],
            )
        })
        .collect();
    if blocks.is_empty() {
        blocks.push(text("designs-none", "No folder on a `design` branch read yet."));
    }
    k::Screen::new().id("designs").title("Designs").blocks(blocks).block()
}

impl Server<'_> {
    fn design_git(&self, f: &Fleet, a: &[&str]) -> Option<String> {
        let repo = f.local_path().to_string_lossy().into_owned();
        let out = crate::runner::ok(&self.r, "git", &[&["-C", repo.as_str()], a].concat()).ok()?;
        Some(out.trim().to_string()).filter(|o| !o.is_empty())
    }

    pub(in crate::serve) fn designs(&self, ctx: &Ctx) -> Designs {
        let ev = working(&ctx.state).unwrap_or_default();
        let fleets = Config::kept(ctx).map(|c| c.fleet).unwrap_or_default();
        let fleets = (fleets.values())
            .map(|f| {
                let names = self
                    .design_git(f, &["ls-tree", "-r", "--name-only", DESIGN])
                    .unwrap_or_default();
                let mut count: BTreeMap<&str, u64> = BTreeMap::new();
                for (d, rest) in names.lines().filter_map(|l| l.split_once('/')) {
                    *count.entry(d).or_default() += u64::from(!rest.to_ascii_lowercase().ends_with(".md"));
                }
                let mut folders: Vec<DesignFolder> = (count.into_iter().filter(|(d, _)| is_folder(d)))
                    .map(|(d, renders)| {
                        let issue = issue_of(d);
                        let st = issue
                            .and_then(|n| ev.states.get(&(f.name.clone(), n)))
                            .map(|s| s.state.as_str());
                        let state = match st {
                            Some("merged") => "merged",
                            _ if approved(&ev, &f.name, d).is_some() => "approved",
                            Some(s) => s,
                            None => "not tracked",
                        };
                        DesignFolder {
                            folder: d.into(),
                            issue,
                            title: issue.map(|n| title(ctx, f, n)).unwrap_or_default(),
                            state: state.into(),
                            renders,
                        }
                    })
                    .collect();
                folders.sort_by(|a, b| b.issue.cmp(&a.issue).then_with(|| a.folder.cmp(&b.folder)));
                DesignFleet {
                    fleet: f.name.clone(),
                    sha: self.design_git(f, &["rev-parse", "--verify", "-q", DESIGN]),
                    folders,
                }
            })
            .collect();
        Designs { fleets }
    }

    pub(in crate::serve) fn design_renders(
        &self,
        ctx: &Ctx,
        f: &Fleet,
        folder: &str,
        sha: Option<&str>,
    ) -> Option<(DesignRenders, String)> {
        let ev = working(&ctx.state).unwrap_or_default();
        let ok = approved(&ev, &f.name, folder);
        let sha = match sha.or(ok) {
            Some(s) => s.to_string(),
            None => self.design_git(f, &["rev-parse", "--verify", "-q", DESIGN])?,
        };
        if !is_folder(folder) || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let names = self
            .design_git(f, &["ls-tree", "-r", "--name-only", &sha, "--", &format!("{folder}/")])
            .unwrap_or_default();
        let files = (names.lines())
            .filter_map(|p| p.strip_prefix(folder)?.strip_prefix('/'))
            .filter(|p| !p.to_ascii_lowercase().ends_with(".md"))
            .map(|p| DesignFile {
                path: p.into(),
                src: format!("/api/v1/design/{}/{folder}/{sha}/{p}", f.name),
                kind: kind(p).into(),
            })
            .collect();
        let r = DesignRenders {
            fleet: f.name.clone(),
            folder: folder.into(),
            issue: issue_of(folder),
            approved: ok == Some(sha.as_str()),
            sha,
            files,
        };
        Some((r, names))
    }

    pub(super) fn design_sheet(&self, ctx: &Ctx, f: &Fleet, sha: Option<&str>, dir: &str) -> Option<k::Block> {
        let (r, names) = self.design_renders(ctx, f, dir, sha)?;
        let sha = r.sha.as_str();
        let state = if r.approved {
            format!("Approved: `{dir}/` on `design` at {sha:.7}.")
        } else {
            format!("Not approved: `{dir}/` on `design` at {sha:.7}, the latest read.")
        };
        let mut blocks = vec![text("design-state", state)];
        blocks.extend(self.design_readme(f, sha, dir, &names));
        blocks.extend(render_sections(&r.files));
        let head = r.issue.map_or_else(|| dir.to_string(), |n| format!("#{n} {dir}/"));
        Some(
            k::Modal::new(format!("{head} at {sha:.7}"), blocks)
                .id(format!("designs-{}-{dir}", f.name))
                .cancel("Done")
                .block(),
        )
    }

    fn design_readme(&self, f: &Fleet, sha: &str, dir: &str, names: &str) -> Option<k::Block> {
        let md = (names.lines())
            .find(|p| p.to_ascii_lowercase().ends_with(".md"))
            .map_or_else(
                || {
                    let slug = dir.split_once('-').map_or(dir, |d| d.1);
                    let at = format!("refs/remotes/origin/{}:docs/design/{slug}/README.md", f.integration);
                    (
                        format!("docs/design/{slug}/README.md"),
                        self.design_git(f, &["show", &at]),
                    )
                },
                |p| (p.to_string(), self.design_git(f, &["show", &format!("{sha}:{p}")])),
            );
        let (p, body) = md;
        let body = body?;
        Some(section(
            "design-readme",
            &p,
            super::sheets::markdown("design-readme-body", &body),
        ))
    }
}

fn render_sections(files: &[DesignFile]) -> Vec<k::Block> {
    let mut blocks = vec![];
    let images: Vec<k::Image> = (files.iter().filter(|x| x.kind == "image"))
        .map(|x| k::Image {
            src: x.src.clone(),
            alt: Some(x.path.clone()),
            caption: Some(x.path.clone()),
            badge: None,
        })
        .collect();
    if !images.is_empty() {
        blocks.push(section(
            "pngs",
            "renders",
            vec![k::Images::new(images).id("png-list").block()],
        ));
    }
    let pages: Vec<k::Block> = (files.iter().filter(|x| x.kind == "page"))
        .enumerate()
        .map(|(i, x)| super::parts::link(&format!("page-{i}"), &x.path, url(x.src.as_str())).block())
        .collect();
    if !pages.is_empty() {
        blocks.push(section(
            "pages",
            "mockups (sandboxed)",
            vec![rows_list("page-list", pages)],
        ));
    }
    blocks
}

use super::{chat, ctype, disk_file, form, header, Server, JSON};
use crate::events::{Event, Json};
use crate::Ctx;
use serde_json::json;

type Res = (&'static str, &'static str, Vec<u8>);

pub(in crate::serve) fn base(a: &Event) -> Option<String> {
    let (d, s) = (a.str("design_folder")?, a.str("design_sha")?);
    Some(format!("/api/v1/design/{}/{d}/{s}/", a.fleet))
}

pub(in crate::serve) fn src(base: Option<&str>, name: &str) -> Option<String> {
    Some(format!("{}{}", base?, name.split_once('/')?.1))
}

fn plain(rel: &str) -> bool {
    std::path::Path::new(rel)
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
}

pub(super) fn csp(head: &str, dir: &str) -> String {
    let at = format!("{}{dir}/", header(head, "host").unwrap_or_default());
    format!("Content-Security-Policy: default-src {at} 'unsafe-inline' data:; connect-src 'none'; form-action 'none'; base-uri 'none'; frame-ancestors 'self'; sandbox allow-scripts\r\nX-Content-Type-Options: nosniff\r\n")
}

pub(super) fn file_csp(head: &str, (method, path): (&str, &str), ctype: &str, file: bool) -> String {
    let page = file && method == "GET" && ctype.starts_with("text/html");
    if page {
        csp(head, path.rsplit_once('/').map_or("/", |d| d.0))
    } else {
        String::new()
    }
}

impl Server<'_> {
    pub(super) fn blob(&self, dir: &std::path::Path, spec: &str) -> Option<Vec<u8>> {
        let args = crate::runner::argv(&["-C", &dir.to_string_lossy(), "cat-file", "--batch"]);
        let mut b = vec![];
        std::io::Read::read_to_end(&mut self.r.r.stream("git", &args, &format!("{spec}\n")).ok()?, &mut b).ok()?;
        let (head, body) = b.split_at(b.iter().position(|&c| c == b'\n')? + 1);
        let head = String::from_utf8_lossy(head);
        let mut w = head.split_whitespace();
        let size = (w.nth(1)? == "blob").then(|| w.next()?.parse().ok())??;
        body.get(..size).map(<[u8]>::to_vec)
    }

    pub(super) fn design_store(&self, ctx: &Ctx, head: &str, at: &str, extra: &mut String) -> Res {
        let miss = ("404 Not Found", "text/plain", b"no such design file\n".to_vec());
        if !self.allowed(ctx, head) {
            return (
                "403 Forbidden",
                "text/plain",
                b"forbidden: foreign Host or Origin\n".to_vec(),
            );
        }
        let dec = |s: &str| form(&format!("v={s}")).remove("v").unwrap_or_default();
        let mut it = at.splitn(4, '/');
        let (rf, rd, sha, rel) = (
            it.next().unwrap_or_default(),
            it.next().unwrap_or_default(),
            it.next().unwrap_or_default(),
            it.next(),
        );
        let (f, folder) = (dec(rf), dec(rd));
        if sha.is_empty() {
            return miss;
        }
        let n = folder.split_once('-').and_then(|(n, _)| n.parse().ok());
        let ev = n.map_or_else(Vec::new, |n| {
            crate::events::issue(&ctx.state, (&f, n), &["design-review"]).unwrap_or_default()
        });
        let kept = ev.iter().rev().find(|e| {
            e.str("design_folder") == Some(folder.as_str())
                && e.str("design_sha") == Some(sha)
                && e.str("design_store").is_some()
        });
        let Some(e) = kept else {
            let rel = rel
                .map(dec)
                .filter(|r| plain(r) && super::screens::is_design_folder(&folder));
            let hex = sha.chars().all(|c| c.is_ascii_hexdigit());
            let cfg = crate::config::Config::kept(ctx).ok();
            let repo = cfg
                .as_ref()
                .and_then(|c| c.fleet.get(&f))
                .map(crate::config::Fleet::local_path);
            let Some(b) = (repo.zip(rel.as_ref()).filter(|_| hex))
                .and_then(|(repo, r)| self.blob(&repo, &format!("{sha}:{folder}/{r}")))
            else {
                return miss;
            };
            *extra += &csp(head, &format!("/api/v1/design/{rf}/{rd}/{sha}"));
            return ("200 OK", ctype(rel.as_deref().unwrap_or_default()), b);
        };
        let files: Vec<&str> = (e.val("design_files").as_array().into_iter().flatten())
            .filter_map(|v| v.as_str())
            .collect();
        match rel.map(dec).filter(|r| !r.is_empty()) {
            None => ("200 OK", JSON, json!({ "files": files }).to_string().into_bytes()),
            Some(r) if plain(&r) => {
                *extra += &csp(head, &format!("/api/v1/design/{rf}/{rd}/{sha}"));
                let store = std::path::Path::new(e.str("design_store").unwrap_or_default());
                disk_file(&ctx.limits(), Some(store.join(&r)), ctype(&r), "no such design file\n")
            }
            Some(_) => miss,
        }
    }

    pub(super) fn design_round(&self, ctx: &Ctx, at: &str) -> Res {
        let mut it = at.splitn(4, '/');
        let (f, n, i, q) = (
            it.next().unwrap_or_default(),
            it.next().unwrap_or_default(),
            it.next().unwrap_or_default(),
            it.next().filter(|s| !s.is_empty()),
        );
        let f = form(&format!("f={f}")).remove("f").unwrap_or_default();
        let n = n.parse().unwrap_or(0);
        let ask = |e: &Event| {
            crate::design::is_ask(e) && e.fleet == f && e.issue == Some(n) && q.is_none_or(|q| e.str("id") == Some(q))
        };
        let ev = crate::events::issue(&ctx.state, (&f, n), &["needs-decision", "design-review"]).unwrap_or_default();
        let k = ev.iter().rposition(ask);
        let at = k.and_then(|k| {
            chat::files_of(ev.get(k)?)
                .nth(i.parse().ok()?)?
                .at("path")
                .as_str()
                .map(String::from)
        });
        let sha = k
            .filter(|_| q.is_some())
            .and_then(|k| ev.get(..k)?.iter().rfind(|e| e.is("design-review", &f, n))?.str("sha"));
        self.round_file(sha, at.as_deref(), "no such design file\n")
    }
}

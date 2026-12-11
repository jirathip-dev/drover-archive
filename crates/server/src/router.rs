use crate::assets::{ASSETS, FILES, HTML, JSON, PNG, SVG, SW, VER};
use crate::config::Config;
use crate::theme::{theme, THEME};
use crate::{desk, devices, Ctx, Edge};
use serde_json::json;
use std::cell::OnceCell;
use std::collections::BTreeMap;

type Auth = Result<devices::Device, String>;
type Res = (&'static str, &'static str, Vec<u8>);

fn busy(a: &Auth) -> bool {
    a.as_ref().is_err_and(|w| w.starts_with("db error: "))
}

type File = (&'static str, &'static str, &'static [u8]);

fn asset(path: &str) -> Option<(&'static File, &'static str)> {
    let hashed = ASSETS
        .iter()
        .chain(desk::WEB)
        .find(|a| path == format!("/a/{VER:08x}/{}", a.0));
    hashed.map(|a| (a, "public, max-age=31536000, immutable")).or_else(|| {
        FILES
            .iter()
            .find(|f| path.strip_prefix('/') == Some(f.0))
            .map(|f| (f, "public, max-age=86400"))
    })
}

fn mine(method: &str, path: &str) -> bool {
    match method {
        "GET" => {
            ["/", "/play", "/desk", "/pair/status", "/sw.js"].contains(&path)
                || path.starts_with("/themes/")
                || asset(path).is_some()
        }
        "POST" => ["/pair/request", "/pair/claim", "/push/subscribe"].contains(&path),
        _ => false,
    }
}

impl Edge<'_> {
    /// The answer to a request the page's server owns (the shell, its files, themes, pairing, push); none: relay it.
    pub fn own(&self, req: &str, now: u64) -> Option<Vec<u8>> {
        let (head, body) = req.split_once("\r\n\r\n").unwrap_or((req, ""));
        let mut w = head.split_whitespace();
        let (method, target) = (w.next().unwrap_or_default(), w.next().unwrap_or_default());
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        if !mine(method, path) {
            return None;
        }
        let ctx = &Ctx {
            now,
            ..self.ctx.clone()
        };
        let a = OnceCell::new();
        let auth = || a.get_or_init(|| devices::check(ctx, header(head, "cookie").unwrap_or_default()));
        let (status, ctype, body, extra, cache) = self.arm(ctx, (head, body), (method, path, query), &auth);
        let mut extra = extra;
        if a.get().is_some_and(Result::is_ok) {
            extra += "X-Paired: 1\r\n";
        }
        denied(ctx, (status, &body), a.get(), (method, path));
        let allow = if self.addr.is_some() { "GET, POST" } else { "GET" };
        let mut res = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nAllow: {allow}\r\nX-Build: {VER:08x}\r\n{extra}Cache-Control: {cache}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        res.extend(body);
        Some(res)
    }

    fn arm<'c>(
        &self,
        ctx: &Ctx,
        (head, body): (&str, &str),
        (method, path, query): (&str, &str, &str),
        auth: &dyn Fn() -> &'c Auth,
    ) -> (&'static str, &'static str, Vec<u8>, String, &'static str) {
        let text = |s: &str| s.as_bytes().to_vec();
        let fail = |e: anyhow::Error| {
            (
                "500 Internal Server Error",
                "text/plain",
                format!("{e:#}\n").into_bytes(),
            )
        };
        let mut extra = String::new();
        let dev = || auth().as_ref().ok();
        let deny = |msg: &str| -> Res {
            if busy(auth()) {
                ("503 Service Unavailable", "text/plain", text("board busy, retrying\n"))
            } else {
                ("401 Unauthorized", "text/plain", text(msg))
            }
        };
        let loopback =
            header(head, "host").is_some_and(|h| ["127.0.0.1", "localhost", "[::1]"].iter().any(|l| names(l, h)));
        let (status, ctype, out): Res = match (method, path) {
            ("POST", _) if self.addr.is_none() => ("405 Method Not Allowed", "text/plain", text("read-only: GET only\n")),
            ("POST", _) if !self.allowed(ctx, head) => ("403 Forbidden", "text/plain", text("forbidden: foreign Host or Origin\n")),
            ("GET", "/pair/status") if busy(auth()) => deny(""),
            ("GET", p @ ("/" | "/play")) => self
                .page(ctx, &form(query), dev().is_some(), p)
                .map_or_else(fail, |b| ("200 OK", HTML, b.into_bytes())),
            ("GET", "/desk") => ("200 OK", HTML, desk::page("/").into_bytes()),
            ("GET", "/pair/status") => ("200 OK", JSON, json!({"paired": dev().is_some()}).to_string().into_bytes()),
            ("GET", p) if p.starts_with("/themes/") => themed(ctx, p),
            ("GET", "/sw.js") => ("200 OK", "text/javascript", text(&SW.replace("@V", &format!("{VER:08x}")))),
            ("GET", p) => match asset(p) {
                Some((f, cache)) => return ("200 OK", f.1, f.2.to_vec(), extra, cache),
                None => ("404 Not Found", "text/plain", text("not found\n")),
            },
            ("POST", "/pair/request") => match devices::cancel(ctx, header(head, "cookie").unwrap_or_default())
                .and_then(|()| devices::request(ctx, &kind(head), client(head)))
            {
                Ok(Some((code, t))) => {
                    extra = format!("Set-Cookie: hd={t}; Path=/; Max-Age=600; HttpOnly; Secure; SameSite=Strict\r\n");
                    let hint = Config::kept(ctx).ok().and_then(|c| c.serve.approve_hint).unwrap_or_default();
                    let host = loopback && client(head).parse::<std::net::IpAddr>().is_ok_and(|p| p.is_loopback());
                    let line = if host { format!("drover serve approve {code}\n") } else { String::new() };
                    ("200 OK", "text/plain", format!("{code}\n{}\n{line}", hint.replace("{code}", &code)).into_bytes())
                }
                Ok(None) => ("429 Too Many Requests", "text/plain", text("4 pairing requests open (2 per address), or a code clash: approve one, tap Pair again or wait 10 min\n")),
                Err(e) => fail(e),
            },
            ("POST", "/pair/claim") => match dev() {
                Some(d) => {
                    let hd = header(head, "cookie").unwrap_or_default().split(';').map(str::trim).find(|c| c.starts_with("hd=")).unwrap_or_default();
                    extra = format!("Set-Cookie: {hd}; Path=/; Max-Age=31536000; HttpOnly; Secure; SameSite=Strict\r\n");
                    ("200 OK", "text/plain", format!("paired as {}\n", d.label).into_bytes())
                }
                None => ("403 Forbidden", "text/plain", text("not approved yet: `drover serve approve <code>` on the Mac\n")),
            },
            ("POST", "/push/subscribe") if dev().is_none() => deny("pair this device first\n"),
            ("POST", "/push/subscribe") => {
                let sub = Config::kept(ctx).ok().and_then(|c| c.webpush_sub().map(String::from));
                match crate::webpush::subscribe((&ctx.state, &ctx.limits()), &form(body.trim()), &kind(head), ctx.now, sub.as_deref()) {
                    Ok(msg) => ("200 OK", "text/plain", format!("{msg}\n").into_bytes()),
                    Err(e) => ("400 Bad Request", "text/plain", format!("error: {e:#}\n").into_bytes()),
                }
            }
            _ => ("404 Not Found", "text/plain", text("not found\n")),
        };
        (status, ctype, out, extra, "no-store")
    }

    fn allowed(&self, ctx: &Ctx, head: &str) -> bool {
        let mut hosts = vec![self.addr.clone().unwrap_or_default()];
        hosts.extend(Config::kept(ctx).map(|c| c.serve.allowed_hosts).unwrap_or_default());
        let host = header(head, "host").unwrap_or_default();
        let origin =
            header(head, "origin").map(|o| o.strip_prefix("https://").or(o.strip_prefix("http://")).unwrap_or("\0"));
        hosts.iter().any(|h| names(h, host)) && origin.is_none_or(|o| hosts.iter().any(|h| names(h, o)))
    }
}

fn themed(ctx: &Ctx, p: &str) -> Res {
    let file = p
        .strip_prefix("/themes/")
        .and_then(|p| p.split_once('/'))
        .filter(|(n, f)| !n.is_empty() && THEME.contains(f));
    let Some((n, f)) = file else {
        return ("404 Not Found", "text/plain", b"not a theme file\n".to_vec());
    };
    let ctype = match (f.ends_with("json"), f.ends_with("png")) {
        (_, true) => PNG,
        (true, _) => JSON,
        _ => SVG,
    };
    theme(ctx, n, f)
        .0
        .map_or(("404 Not Found", "text/plain", b"not in this theme\n".to_vec()), |b| {
            ("200 OK", ctype, b)
        })
}

fn denied(ctx: &Ctx, (status, body): (&str, &[u8]), a: Option<&Auth>, (method, path): (&str, &str)) {
    if ["401", "503"].iter().any(|c| status.starts_with(c)) {
        let why = match a {
            Some(Err(w)) if status.starts_with("401") || w.starts_with("db error: ") => w.clone(),
            _ => String::from_utf8_lossy(body)
                .lines()
                .next()
                .unwrap_or_default()
                .to_string(),
        };
        devices::denied(ctx, status.get(..3).unwrap_or_default(), method, path, &why);
    }
}

fn kind(head: &str) -> String {
    let ua = header(head, "user-agent").unwrap_or_default();
    let k = |l: &[&'static str], d| l.iter().copied().find(|k| ua.contains(k)).unwrap_or(d);
    format!(
        "{} {}",
        k(&["iPhone", "iPad", "Android", "Mac", "Windows", "Linux"], "device"),
        k(&["Firefox", "Edg", "Chrome", "Safari"], "")
    )
    .trim_end()
    .into()
}

pub(crate) fn header<'h>(head: &'h str, name: &str) -> Option<&'h str> {
    head.lines().skip(1).find_map(|l| {
        l.split_once(':')
            .filter(|(k, _)| k.trim().eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim())
    })
}

pub(crate) fn names(name: &str, v: &str) -> bool {
    v == name
        || v.rsplit_once(':')
            .is_some_and(|(n, p)| n == name && p.chars().all(|c| c.is_ascii_digit()))
}

fn client(head: &str) -> &str {
    let peer = header(head, "x-peer").unwrap_or_default();
    let fwd = header(head, "x-forwarded-for")
        .and_then(|f| f.rsplit(',').next())
        .map(str::trim);
    let fwd = fwd
        .or_else(|| header(head, "tailscale-user-login"))
        .filter(|f| !f.is_empty());
    peer.parse::<std::net::IpAddr>()
        .is_ok_and(|p| p.is_loopback())
        .then_some(fwd)
        .flatten()
        .unwrap_or(peer)
}

fn form(s: &str) -> BTreeMap<String, String> {
    let dec = |v: &str| {
        let (b, mut out, mut i) = (v.as_bytes(), vec![], 0);
        while let Some(&c) = b.get(i) {
            match (c, v.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())) {
                (b'%', Some(x)) => (out.push(x), i += 2).1,
                (b'+', _) => out.push(b' '),
                (c, _) => out.push(c),
            }
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    };
    s.split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (dec(k), dec(v)))
        .collect()
}

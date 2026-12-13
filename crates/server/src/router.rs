use crate::assets::{build, ASSETS, FILES, HTML, JSON, PLAY_MANIFEST, PNG, SVG, SW};
use crate::json::Json;
use crate::theme::{theme, THEME};
use crate::{desk, Edge, Engine};
use serde_json::{json, Value};
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::path::Path;

type Res = (&'static str, &'static str, Vec<u8>);

pub(crate) struct Facts<'e> {
    engine: &'e dyn Engine,
    head: String,
    hello: OnceCell<Value>,
    device: OnceCell<(String, Value)>,
}

impl<'e> Facts<'e> {
    pub(crate) fn ask(engine: &'e dyn Engine, req: &str) -> Self {
        let req = crate::relay::viewer(req);
        let head = req.split("\r\n\r\n").next().unwrap_or_default();
        let head = head.split("\r\n").skip(1).filter(|l| {
            let n = l.split(':').next().unwrap_or_default().trim();
            !n.eq_ignore_ascii_case("content-length")
        });
        Facts {
            engine,
            head: head.map(|l| format!("{l}\r\n")).collect(),
            hello: OnceCell::new(),
            device: OnceCell::new(),
        }
    }

    fn call(&self, method: &str, route: &str, body: &str) -> (String, Vec<u8>) {
        let req = format!(
            "{method} /api/v1/{route} HTTP/1.1\r\n{}Content-Length: {}\r\n\r\n{body}",
            self.head,
            body.len()
        );
        let res = self.engine.ask(&req);
        let at = res.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(res.len());
        let first = res
            .get(..at)
            .unwrap_or_default()
            .split(|b| *b == b'\r')
            .next()
            .unwrap_or_default();
        let status = String::from_utf8_lossy(first.get(9..).unwrap_or_default()).into_owned();
        (status, res.get(at + 4..).unwrap_or_default().to_vec())
    }

    fn json(&self, method: &str, route: &str, body: &str) -> (String, Value) {
        let (status, b) = self.call(method, route, body);
        (status, serde_json::from_slice(&b).unwrap_or_default())
    }

    fn hello(&self) -> &Value {
        self.hello.get_or_init(|| self.json("GET", "hello", "").1)
    }

    fn serve(&self, k: &str) -> &Value {
        self.hello().at("serve").at(k)
    }

    pub(crate) fn hosts(&self, k: &str) -> Vec<String> {
        let all = self.serve(k).as_array().into_iter().flatten();
        all.filter_map(Value::as_str).map(String::from).collect()
    }

    pub(crate) fn theme(&self) -> String {
        self.serve("theme").as_str().unwrap_or("farm").into()
    }

    fn device(&self) -> &(String, Value) {
        self.device.get_or_init(|| self.json("GET", "device", ""))
    }

    pub(crate) fn busy(&self) -> bool {
        self.device().0.starts_with("503")
    }

    pub(crate) fn paired(&self) -> bool {
        self.device().1.at("paired").as_bool().unwrap_or(false)
    }

    pub(crate) fn others(&self) -> bool {
        self.device().1.at("others").as_bool().unwrap_or(false)
    }

    pub(crate) fn layout(&self) -> String {
        let (status, b) = self.call("GET", "layout", "");
        let places = String::from_utf8_lossy(&b).into_owned();
        if status.starts_with("200") {
            places
        } else {
            "[]".into()
        }
    }

    pub(crate) fn key(&self) -> Option<String> {
        self.json("GET", "push/key", "").1.at("key").as_str().map(String::from)
    }
}

type File = (&'static str, &'static str, &'static [u8]);

fn asset(path: &str) -> Option<(&'static File, &'static str)> {
    let ver = build();
    let hashed = ASSETS
        .iter()
        .chain(desk::WEB)
        .find(|a| path == format!("/a/{ver:08x}/{}", a.0));
    hashed.map(|a| (a, "public, max-age=31536000, immutable")).or_else(|| {
        FILES
            .iter()
            .chain(std::iter::once(&PLAY_MANIFEST))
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

impl Edge {
    /// The answer to a request the page's server owns (the shell, its files, themes, pairing, push); none: relay it.
    pub fn own(&self, engine: &dyn Engine, req: &str, now: u64) -> Option<Vec<u8>> {
        let (head, body) = req.split_once("\r\n\r\n").unwrap_or((req, ""));
        let mut w = head.split_whitespace();
        let (method, target) = (w.next().unwrap_or_default(), w.next().unwrap_or_default());
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        if !mine(method, path) {
            return None;
        }
        let facts = Facts::ask(engine, req);
        let (status, ctype, body, extra, cache) = self.arm(&facts, (head, body), (method, path, query), now);
        let mut extra = extra;
        if facts.device.get().is_some() && facts.paired() {
            extra += "X-Paired: 1\r\n";
        }
        let allow = if self.addr.is_some() { "GET, POST" } else { "GET" };
        let ver = build();
        let mut res = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nAllow: {allow}\r\nX-Build: {ver:08x}\r\n{extra}Cache-Control: {cache}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        res.extend(body);
        Some(res)
    }

    fn arm(
        &self,
        facts: &Facts<'_>,
        (head, body): (&str, &str),
        (method, path, query): (&str, &str, &str),
        now: u64,
    ) -> (String, &'static str, Vec<u8>, String, &'static str) {
        let text = |s: &str| s.as_bytes().to_vec();
        let fail = |e: anyhow::Error| {
            (
                "500 Internal Server Error".to_string(),
                "text/plain",
                format!("{e:#}\n").into_bytes(),
            )
        };
        let res = |(s, c, b): Res| (s.to_string(), c, b);
        let mut extra = String::new();
        let (status, ctype, out) = match (method, path) {
            ("POST", _) if self.addr.is_none() => {
                res(("405 Method Not Allowed", "text/plain", text("read-only: GET only\n")))
            }
            ("POST", _) if !self.allowed(facts, head) => res((
                "403 Forbidden",
                "text/plain",
                text("forbidden: foreign Host or Origin\n"),
            )),
            ("GET", "/pair/status") if facts.busy() => {
                res(("503 Service Unavailable", "text/plain", text("board busy, retrying\n")))
            }
            ("GET", "/") => {
                let to = if form(query).contains_key("scene") {
                    "/play"
                } else {
                    "/desk"
                };
                let q = if query.is_empty() { "" } else { "?" };
                extra = format!("Location: {to}{q}{query}\r\n");
                res(("302 Found", "text/plain", text("moved to /desk\n")))
            }
            ("GET", "/play") => self
                .page(facts, &form(query), facts.paired(), "/play", now)
                .map_or_else(fail, |b| ("200 OK".into(), HTML, b.into_bytes())),
            ("GET", "/desk") => res(("200 OK", HTML, desk::page("/").into_bytes())),
            ("GET", "/pair/status") => res((
                "200 OK",
                JSON,
                json!({"paired": facts.paired()}).to_string().into_bytes(),
            )),
            ("GET", p) if p.starts_with("/themes/") => res(themed(&self.config_dir, p)),
            ("GET", "/sw.js") => res((
                "200 OK",
                "text/javascript",
                text(&SW.replace("@V", &format!("{:08x}", build()))),
            )),
            ("GET", p) => match asset(p) {
                Some((f, cache)) => return ("200 OK".into(), f.1, f.2.to_vec(), extra, cache),
                None => res(("404 Not Found", "text/plain", text("not found\n"))),
            },
            ("POST", "/pair/request") => {
                let (status, raw) = facts.call("POST", "pair/request", "");
                let b: Value = serde_json::from_slice(&raw).unwrap_or_default();
                let got = |k: &str| b.at(k).as_str().unwrap_or_default().to_string();
                if status.starts_with("200") {
                    let max = b.at("max_age").as_u64().unwrap_or(600);
                    extra = format!(
                        "Set-Cookie: hd={}; Path=/; Max-Age={max}; HttpOnly; Secure; SameSite=Strict\r\n",
                        got("token")
                    );
                    let body = format!("{}\n{}", got("code"), got("hint"));
                    (status, "text/plain", body.into_bytes())
                } else {
                    (status, "text/plain", raw)
                }
            }
            ("POST", "/pair/claim") => {
                let (status, b) = facts.json("POST", "pair/claim", "");
                match b.at("paired").as_bool() {
                    Some(true) => {
                        let hd = header(head, "cookie")
                            .unwrap_or_default()
                            .split(';')
                            .map(str::trim)
                            .find(|c| c.starts_with("hd="))
                            .unwrap_or_default();
                        let max = b.at("max_age").as_u64().unwrap_or_default();
                        extra =
                            format!("Set-Cookie: {hd}; Path=/; Max-Age={max}; HttpOnly; Secure; SameSite=Strict\r\n");
                        let label = b.at("label").as_str().unwrap_or_default();
                        (
                            "200 OK".into(),
                            "text/plain",
                            format!("paired as {label}\n").into_bytes(),
                        )
                    }
                    Some(false) => res((
                        "403 Forbidden",
                        "text/plain",
                        text("not approved yet: `drover serve approve <code>` on the Mac\n"),
                    )),
                    None => (status, "text/plain", serde_json::to_vec(&b).unwrap_or_default()),
                }
            }
            ("POST", "/push/subscribe") => {
                let (status, b) = facts.call("POST", "push/subscribe", body);
                (status, "text/plain", b)
            }
            _ => res(("404 Not Found", "text/plain", text("not found\n"))),
        };
        (status, ctype, out, extra, "no-store")
    }

    fn allowed(&self, facts: &Facts<'_>, head: &str) -> bool {
        let mut hosts = vec![self.addr.clone().unwrap_or_default()];
        hosts.extend(facts.hosts("allowed_hosts"));
        let host = header(head, "host").unwrap_or_default();
        let origin =
            header(head, "origin").map(|o| o.strip_prefix("https://").or(o.strip_prefix("http://")).unwrap_or("\0"));
        hosts.iter().any(|h| names(h, host)) && origin.is_none_or(|o| hosts.iter().any(|h| names(h, o)))
    }
}

fn themed(dir: &Path, p: &str) -> Res {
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
    theme(dir, n, f)
        .0
        .map_or(("404 Not Found", "text/plain", b"not in this theme\n".to_vec()), |b| {
            ("200 OK", ctype, b)
        })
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

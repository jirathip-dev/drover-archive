use crate::config::Config;
use crate::serve::{busy, form, header, mtime, names, page_places, Auth, Server, JSON};
use crate::{devices, webpush, Ctx};
use serde::Serialize;
use serde_json::json;

type Res = (&'static str, &'static str, Vec<u8>);

pub(super) const ROUTES: [(&str, &str); 7] = [
    ("GET", "hello"),
    ("GET", "layout"),
    ("GET", "device"),
    ("POST", "pair/request"),
    ("POST", "pair/claim"),
    ("GET", "push/key"),
    ("POST", "push/subscribe"),
];

#[derive(Serialize)]
struct Hello {
    sha: &'static str,
    version: &'static str,
    config: String,
    read_only: bool,
    serve: ServeFacts,
}

#[derive(Serialize)]
struct ServeFacts {
    allowed_hosts: Vec<String>,
    device_hosts: Vec<String>,
    theme: String,
    approve_hint: String,
    heartbeat_secs: u64,
}

#[derive(Serialize)]
struct Device {
    paired: bool,
    label: Option<String>,
    max_age: Option<u64>,
    others: bool,
}

#[derive(Serialize)]
struct Pairing {
    token: String,
    code: String,
    hint: String,
    max_age: u64,
}

fn out(status: &'static str, v: &impl Serialize) -> Res {
    (status, JSON, serde_json::to_vec(v).unwrap_or_default())
}

fn text(status: &'static str, s: &str) -> Res {
    (status, "text/plain", s.as_bytes().to_vec())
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

impl Server<'_> {
    pub(super) fn edge(&self, ctx: &Ctx, head: &str, (method, route): (&str, &str), body: &str, auth: &Auth) -> Res {
        let cfg = Config::kept(ctx).unwrap_or_default();
        let device = |max_age| Device {
            paired: auth.is_ok(),
            label: auth.as_ref().ok().map(|d| d.label.clone()),
            max_age: auth.is_ok().then_some(max_age).flatten(),
            others: devices::load(ctx).iter().any(|d| d.code.is_none()),
        };
        match (method, route) {
            ("GET", "hello") => out(
                "200 OK",
                &Hello {
                    sha: crate::SHA,
                    version: crate::VERSION,
                    config: mtime(ctx),
                    read_only: self.addr.is_none(),
                    serve: ServeFacts {
                        allowed_hosts: cfg.serve.allowed_hosts.clone(),
                        device_hosts: cfg.serve.device_hosts.clone(),
                        theme: cfg.serve.theme.clone().unwrap_or_else(|| "farm".into()),
                        approve_hint: cfg.serve.approve_hint.clone().unwrap_or_default(),
                        heartbeat_secs: crate::serve::heartbeat().as_secs().max(1),
                    },
                },
            ),
            ("GET", "layout") => out("200 OK", &page_places()),
            _ if busy(auth) => text("503 Service Unavailable", "board busy, retrying\n"),
            ("GET", "device") => out("200 OK", &device(None)),
            ("POST", "pair/claim") => out("200 OK", &device(Some(devices::YEAR))),
            ("POST", "pair/request") => {
                let asked = devices::cancel(ctx, header(head, "drover-device").unwrap_or_default())
                    .and_then(|()| devices::request(ctx, &kind(head), client(head)));
                match asked {
                    Ok(Some((code, token))) => {
                        let loopback = header(head, "host")
                            .is_some_and(|h| ["127.0.0.1", "localhost", "[::1]"].iter().any(|l| names(l, h)));
                        let host =
                            loopback && client(head).parse::<std::net::IpAddr>().is_ok_and(|p| p.is_loopback());
                        let line = if host { format!("drover serve approve {code}\n") } else { String::new() };
                        let hint = cfg.serve.approve_hint.unwrap_or_default().replace("{code}", &code);
                        let hint = format!("{hint}\n{line}");
                        out("200 OK", &Pairing { token, code, hint, max_age: 600 })
                    }
                    Ok(None) => text("429 Too Many Requests", "4 pairing requests open (2 per address), or a code clash: approve one, tap Pair again or wait 10 min\n"),
                    Err(e) => text("500 Internal Server Error", &format!("{e:#}\n")),
                }
            }
            ("GET", "push/key") => {
                let key = auth.is_ok().then(|| webpush::vapid(&ctx.state).ok()).flatten();
                let key = key.map(|k| {
                    base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, webpush::public(&k))
                });
                out("200 OK", &json!({ "key": key }))
            }
            ("POST", "push/subscribe") if auth.is_err() => text("401 Unauthorized", "pair this device first\n"),
            ("POST", "push/subscribe") => {
                let sub = cfg.webpush_sub().map(String::from);
                let got = webpush::subscribe(
                    (&ctx.state, &ctx.limits()),
                    &form(body.trim()),
                    &kind(head),
                    ctx.now,
                    sub.as_deref(),
                );
                match got {
                    Ok(msg) => text("200 OK", &format!("{msg}\n")),
                    Err(e) => text("400 Bad Request", &format!("error: {e:#}\n")),
                }
            }
            _ => text("404 Not Found", "not found\n"),
        }
    }
}

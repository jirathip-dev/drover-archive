use crate::config::Config;
use crate::handover::Handover;
use crate::router::{header, names};
use crate::{Ctx, Edge, Engine};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::time::Duration;

impl Edge<'_> {
    pub(crate) fn device(&self, engine: &dyn Engine, l: &TcpListener, ho: Option<&Handover>) {
        for mut s in l.incoming().flatten() {
            s.set_read_timeout(Some(Duration::from_secs(5))).ok();
            let res = head(&mut s).map_or_else(|e| e, |head| self.device_reply(engine, &head));
            drop(s.write_all(&res));
            if ho.is_some_and(Handover::stopping) {
                break;
            }
        }
        ho.map(Handover::left);
    }

    fn device_reply(&self, engine: &dyn Engine, head: &str) -> Vec<u8> {
        let mut w = head.split_whitespace();
        let (method, target) = (w.next().unwrap_or_default(), w.next().unwrap_or_default());
        let ctx = Ctx {
            now: crate::now(),
            ..self.ctx.clone()
        };
        let hosts = Config::kept(&ctx).map(|c| c.serve.device_hosts).unwrap_or_default();
        if !lan_host(header(head, "host").unwrap_or_default(), &hosts) {
            return answer(
                "403 Forbidden",
                "text/plain",
                b"forbidden: Host is no IP or device_hosts name\n",
            );
        }
        if method != "GET" {
            return answer("405 Method Not Allowed", "text/plain", b"GET only\n");
        }
        if target.split('?').next() != Some("/screens/scene") {
            return answer("404 Not Found", "text/plain", b"only /screens/scene here\n");
        }
        let host = self.addr.as_deref().unwrap_or_default();
        engine.ask(&format!("GET /screens/scene HTTP/1.1\r\nHost: {host}\r\n\r\n"))
    }
}

fn lan_host(host: &str, hosts: &[String]) -> bool {
    let bare = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    host.parse::<SocketAddr>().is_ok() || bare.parse::<IpAddr>().is_ok() || hosts.iter().any(|h| names(h, host))
}

fn answer(status: &str, ctype: &str, body: &[u8]) -> Vec<u8> {
    let n = body.len();
    let mut res = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {n}\r\nAllow: GET\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
    )
    .into_bytes();
    res.extend_from_slice(body);
    res
}

fn head(s: &mut dyn Read) -> Result<String, Vec<u8>> {
    let (mut buf, mut chunk) = (vec![], [0u8; 8192]);
    loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            return Ok(String::from_utf8_lossy(buf.get(..i).unwrap_or_default()).into_owned());
        }
        match s.read(&mut chunk) {
            Ok(n) if n > 0 && buf.len() < 16_384 => buf.extend_from_slice(chunk.get(..n).unwrap_or_default()),
            _ => return Err(answer("400 Bad Request", "text/plain", b"bad request\n")),
        }
    }
}

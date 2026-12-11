mod core_uses;
pub use core_uses::*;
pub mod assets;
mod conn;
mod desk;
mod device;
pub mod engine;
pub mod handover;
pub mod relay;
mod router;
mod shell;
pub mod theme;
mod wire;

pub use engine::Engine;
use handover::Handover;
use std::collections::BTreeMap;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::channel;

const BUSY: &[u8] = b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 1\r\nContent-Length: 0\r\n\r\n";
const TOO_LARGE: &[u8] = b"HTTP/1.1 413 Payload Too Large\r\nContent-Type: application/json\r\nContent-Length: 33\r\n\r\n{\"line\":\"request body too large\"}";

/// The page's server: what it is started with; it reaches drover's views and actions only through an `Engine`.
pub struct Edge<'e> {
    /// drover's paths and the request's moment.
    pub ctx: &'e Ctx,
    /// The page's address; none: read-only.
    pub addr: Option<String>,
    /// The places the page shows, as the API's manifest lists them (JSON).
    pub places: String,
    /// `serve --export` (true: the demo): relative links and no pairing.
    pub export: Option<bool>,
}

/// Override the HTTP request read timeout in milliseconds.
pub fn tune_read_timeout(ms: u64) {
    conn::set_read_timeout_ms(ms);
}

impl Edge<'_> {
    /// Serve `l` (and the scene device on `device`) until a successor takes over (`ho`), passing what it does not own to `engine`.
    pub fn run(
        &self,
        engine: &dyn Engine,
        l: TcpListener,
        ho: Option<&Handover>,
        device: Option<&TcpListener>,
    ) -> anyhow::Result<()> {
        std::thread::scope(|sc| {
            if let Some(d) = device {
                sc.spawn(move || self.device(engine, d, ho));
            }
            let sock = ho.and_then(Handover::ready);
            if let Some((h, sock)) = ho.zip(sock) {
                sc.spawn(move || h.control(&sock));
            }
            let (jobs, todo) = channel::<conn::Job>();
            sc.spawn(move || {
                for j in todo {
                    sc.spawn(move || {
                        j.answer(|st, req, over| self.one(engine, st, req, over).unwrap_or(false));
                        engine.done();
                    });
                }
            });
            conn::accept(
                l,
                jobs,
                BUSY,
                || engine.shed(),
                |idle| {
                    if let Some(h) = ho.filter(|h| h.stopping()) {
                        engine.close();
                        h.left();
                        h.finish(|| idle() && engine.settled());
                    }
                },
            )
        })?;
        Ok(())
    }

    fn one(&self, engine: &dyn Engine, s: &mut TcpStream, buf: &[u8], over: bool) -> std::io::Result<bool> {
        if over {
            return s.write_all(TOO_LARGE).map(|()| false);
        }
        let peer = s.peer_addr().map(|a| a.ip().to_string()).unwrap_or_default();
        let req = String::from_utf8_lossy(buf).replacen("\r\n", &format!("\r\nX-Peer: {peer}\r\n"), 1);
        let mut w = req.split_whitespace();
        let (method, target) = (w.next().unwrap_or_default(), w.next().unwrap_or_default());
        let path = target.split_once('?').map_or(target, |p| p.0);
        if relay::streamed(method, path) {
            return engine.follow(&req, s).map(|()| false);
        }
        let out = self.own(&req, crate::now()).unwrap_or_else(|| engine.ask(&req));
        let head = req.split("\r\n\r\n").next().unwrap_or_default();
        let keep = wire::keep(head);
        s.write_all(&wire::finish(out, path, wire::gzip(head), keep))
            .map(|()| keep)
    }

    /// The page's own files for `serve --export`: the shell, the desk, the service worker, the embedded files and the themes.
    pub fn files(&self) -> anyhow::Result<Vec<(String, Vec<u8>)>> {
        let ctx = self.ctx;
        let demo = self.export == Some(true);
        let page = self.page(ctx, &BTreeMap::new(), demo, "/")?;
        let page = if demo {
            page.replace("</body>", &format!("<script>{}</script></body>", assets::AUDIT))
        } else {
            page
        };
        let v = format!("a/{:08x}/", assets::VER);
        let mut files = vec![
            ("index.html".to_string(), page.into_bytes()),
            ("desk/index.html".into(), desk::page("../").into_bytes()),
            (
                "sw.js".into(),
                assets::SW.replace("@V", &format!("{:08x}", assets::VER)).into_bytes(),
            ),
        ];
        files.extend(assets::FILES.iter().map(|f| (f.0.to_string(), f.2.to_vec())));
        files.extend(
            assets::ASSETS
                .iter()
                .chain(desk::WEB)
                .map(|a| (v.clone() + a.0, a.2.to_vec())),
        );
        let name = theme::active(ctx);
        let names = theme::BUILT.iter().copied().chain([name.as_str()]);
        for n in names.filter(|n| !n.contains(['/', '\\', '.'])) {
            for f in theme::THEME {
                if let Some(b) = theme::theme(ctx, n, f).0 {
                    files.push((format!("themes/{n}/{f}"), b));
                }
            }
        }
        Ok(files)
    }
}

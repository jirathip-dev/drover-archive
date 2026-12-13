use super::hub::{Key, Queue};
use super::screens::{line, Res};
use super::{form, hash, header, hung_up, lock, sent, sse, Ctx, Server, JSON};
use serde_json::json;
use std::collections::BTreeMap;
use std::io::Write;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PER_DEVICE: usize = 4;
const KEYS: usize = 16;

/// The device streams open now, oldest first (screen-hub's `GET /stream`).
#[derive(Default)]
pub struct Devs {
    live: Mutex<Vec<Arc<Dev>>>,
    made: AtomicU64,
}

struct Dev {
    sid: String,
    who: String,
    label: Option<String>,
    paired: bool,
    q: Arc<Queue>,
    keys: Mutex<BTreeMap<String, Open>>,
    evicted: AtomicBool,
}

struct Open {
    k: String,
    key: Key,
    have: u64,
}

fn data(event: Option<&str>, body: &str) -> String {
    event.map_or(String::new(), |e| format!("event: {e}\n")) + &format!("data: {body}\n\n")
}

fn whole(k: &str, rev: u64, screen: &str) -> String {
    format!("{{\"k\":{},\"rev\":{rev},\"screen\":{screen}}}", json!(k))
}

impl Server<'_> {
    fn who(&self, head: &str) -> (String, bool, Option<String>) {
        match crate::devices::check(self.ctx, header(head, "drover-device").unwrap_or_default()) {
            Ok(d) => (d.hash, true, Some(d.label)),
            Err(_) => (header(head, "x-peer").unwrap_or_default().to_string(), false, None),
        }
    }

    pub(super) fn device_stream(&self, s: &mut TcpStream, req: &str) -> std::io::Result<()> {
        let head = req.split("\r\n\r\n").next().unwrap_or_default();
        if !self.allowed(self.ctx, head) {
            let body = r#"{"line":"foreign Host or Origin"}"#;
            let n = body.len();
            return write!(
                s,
                "HTTP/1.1 403 Forbidden\r\nContent-Type: {JSON}\r\nContent-Length: {n}\r\nConnection: close\r\n\r\n{body}"
            );
        }
        let (who, paired, label) = self.who(head);
        let n = self.devs.made.fetch_add(1, Relaxed);
        let sid = format!(
            "{:016x}{:06x}",
            hash(&(crate::clock::instant(), crate::now(), n, &who)),
            n & 0xff_ffff
        );
        let dev = Arc::new(Dev {
            sid: sid.clone(),
            who: who.clone(),
            label,
            paired,
            q: Arc::default(),
            keys: Mutex::default(),
            evicted: AtomicBool::new(false),
        });
        {
            let mut live = lock(&self.devs.live);
            let mine: Vec<&Arc<Dev>> = live.iter().filter(|d| d.who == who).collect();
            for d in mine.iter().take((mine.len() + 1).saturating_sub(PER_DEVICE)) {
                d.evicted.store(true, Relaxed);
                d.q.wake();
            }
            live.push(dev.clone());
        }
        let hello = json!({"v": blocks::SCHEMA_VERSION, "sid": sid, "epoch": self.hub.epoch(), "keys": KEYS});
        let msg = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\n\r\n".to_string()
            + &data(Some("hello"), &hello.to_string());
        let out = self.device_loop(s, head, &dev, msg);
        lock(&self.devs.live).retain(|d| d.sid != dev.sid);
        for o in lock(&dev.keys).values() {
            self.hub.release(&o.key, &dev.q);
        }
        out
    }

    fn device_loop(&self, s: &mut TcpStream, head: &str, dev: &Dev, mut msg: String) -> std::io::Result<()> {
        let ctx = || Ctx {
            now: crate::now(),
            ..self.ctx.clone()
        };
        let mut z = sse::Stream::new(head);
        let (mut ping, mut missed) = (crate::clock::instant(), 0);
        loop {
            let end = crate::clock::instant() + super::heartbeat().saturating_mul(2);
            if !z.frame(&msg).is_ok_and(|b| sent(s, &b, end)) || msg.contains("event: bye\n") {
                return Ok(());
            }
            msg.clear();
            while msg.is_empty() {
                let bye = if self.hub.closed() {
                    Some("handover")
                } else {
                    dev.evicted.load(Relaxed).then_some("evicted")
                };
                if let Some(why) = bye {
                    msg = data(Some("bye"), &json!({"why": why}).to_string());
                    break;
                }
                if hung_up(s) {
                    return Ok(());
                }
                let beat = super::heartbeat();
                let (frames, lag) = dev.q.take(beat.min(Duration::from_millis(500)));
                let mut keys = lock(&dev.keys);
                let mut stale = vec![];
                for (from, rev, ops, _, w) in &frames {
                    let Some(o) = keys.get_mut(&**w) else { continue };
                    if *rev <= o.have {
                        continue;
                    }
                    if lag || *from != o.have {
                        stale.push(w.to_string());
                        continue;
                    }
                    msg += &data(
                        None,
                        &format!("{{\"k\":{},\"from\":{from},\"rev\":{rev},\"ops\":{ops}}}", json!(o.k)),
                    );
                    o.have = *rev;
                }
                if lag {
                    stale = keys.keys().cloned().collect();
                }
                for w in stale {
                    let Some(o) = keys.get_mut(&w) else { continue };
                    if let Some((rev, _, j)) = self.hub.read(self, &ctx(), &o.key, 0).filter(|r| r.0 != o.have) {
                        msg += &data(None, &whole(&o.k, rev, &j));
                        o.have = rev;
                    }
                }
                drop(keys);
                if msg.is_empty() && ping.elapsed() >= beat {
                    missed = if drover_sys::unsent(s) > 0 { missed + 1 } else { 0 };
                    if missed >= 2 {
                        return Ok(());
                    }
                    (msg, ping) = (": ping\n\n".into(), crate::clock::instant());
                }
            }
        }
    }

    pub(super) fn stream_sync(&self, ctx: &Ctx, head: &str, sid: &str, body: &str) -> Res {
        if !self.allowed(ctx, head) {
            return line("403 Forbidden", "foreign Host or Origin");
        }
        let who = self.who(head).0;
        let dev = lock(&self.devs.live)
            .iter()
            .find(|d| d.sid == sid && d.who == who)
            .cloned();
        let Some(dev) = dev else {
            return line("404 Not Found", "no such stream");
        };
        let Ok(sync) = serde_json::from_str::<blocks::wire::Sync>(body) else {
            return line(
                "400 Bad Request",
                "not a sync: {\"open\": [{\"k\", \"rev\"}], \"close\": [k]}",
            );
        };
        let states = crate::runner::request(|| super::build(|| self.sync(ctx, &dev, sync)));
        ("200 OK", JSON, json!({"keys": states}).to_string().into_bytes())
    }

    fn sync(&self, ctx: &Ctx, dev: &Dev, sync: blocks::wire::Sync) -> Vec<serde_json::Value> {
        let mut keys = lock(&dev.keys);
        for k in &sync.close {
            if let Some(w) = keys.iter().find(|(_, o)| o.k == *k).map(|(w, _)| w.clone()) {
                if let Some(o) = keys.remove(&w) {
                    self.hub.release(&o.key, &dev.q);
                }
            }
        }
        let mut out = vec![];
        for h in sync.open {
            let (path, query) = h.k.split_once('?').unwrap_or((&h.k, ""));
            let q = super::screens::fill(ctx, dev.label.as_deref(), path, form(query));
            let key = Key::new(path, &q, dev.paired);
            let w = key.wire();
            let gone = if !path.starts_with("/screens/") || path.ends_with("/stream") || path.ends_with("/older") {
                Some(404)
            } else if path.starts_with("/screens/lanes/") && !dev.paired {
                Some(401)
            } else if keys.len() >= KEYS && !keys.contains_key(&w) {
                Some(429)
            } else {
                None
            };
            let read = gone.map_or_else(|| self.hub.read(self, ctx, &key, 0).ok_or(404), Err);
            match read {
                Err(code) => out.push(json!({"k": h.k, "gone": code})),
                Ok((rev, _, j)) => {
                    if !keys.contains_key(&w) {
                        self.hub.hold(&key, &dev.q);
                    }
                    let state = if h.rev == Some(rev) {
                        json!({"k": h.k, "rev": rev})
                    } else {
                        serde_json::from_str(&whole(&h.k, rev, &j)).unwrap_or_default()
                    };
                    out.push(state);
                    keys.insert(w, Open { k: h.k, key, have: rev });
                }
            }
        }
        out
    }
}

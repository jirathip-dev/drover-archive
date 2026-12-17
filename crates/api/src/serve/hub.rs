use super::kit::ops;
use super::screens::{line, pages, Res};
use super::{form, hash, header, hung_up, lock, sent, sse, Auth, Ctx, Server, JSON};
use crate::api::ScreenKey;
use crate::events::Json;
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

pub(super) static POLL_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1_000);

pub(super) fn poll() -> Duration {
    Duration::from_millis(POLL_MS.load(Relaxed))
}

const UNHELD: usize = 64;
const UNHELD_SECS: u64 = 60;
const FRAMES: usize = 64;
const FRAME_BYTES: usize = 1 << 20;
const STREAMS_PER_DEVICE: usize = 16;
const LOG: u8 = 1;
const READS: u8 = 1 << 2;
const CONFIG: u8 = 1 << 3;
const CLOCK: u8 = 1 << 5;
const ALL: u8 = 0b11_1111;
const TAIL: u8 = 1 << 6;
const PROMPT: u8 = LOG | CONFIG | TAIL;

type Q = BTreeMap<String, String>;
pub(super) type Frame = (u64, u64, Arc<str>, Arc<str>, Arc<str>);
pub(super) type Snap = (u64, Arc<str>, Arc<str>);

/// One screen as every client of its kind sees it: its path, its query without empty values, paired or not.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    path: String,
    q: Q,
    paired: bool,
}

impl Key {
    pub(super) fn new(path: &str, q: &Q, paired: bool) -> Key {
        let mut q = q.clone();
        q.retain(|_, v| !v.is_empty());
        Key {
            path: path.into(),
            q,
            paired,
        }
    }

    pub(super) fn wire(&self) -> String {
        let q: Vec<String> = self.q.iter().map(|(k, v)| format!("{k}={v}")).collect();
        [self.path.clone(), q.join("&")].join(if q.is_empty() { "" } else { "?" })
    }

    fn deps(&self) -> u8 {
        match self.path.as_str() {
            p if p == "/screens/threads" || p.starts_with("/screens/threads/") => LOG | READS | CONFIG | CLOCK,
            p if p.starts_with("/screens/lanes/") => ALL | TAIL,
            _ => ALL,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct Signals([u64; 7]);

impl Signals {
    fn moved(self, now: Signals, deps: u8) -> bool {
        self.0
            .iter()
            .zip(now.0)
            .enumerate()
            .any(|(i, (a, b))| deps >> i & 1 == 1 && *a != b)
    }
}

#[derive(Default)]
struct Entry {
    built: bool,
    rev: u64,
    json: Option<Arc<str>>,
    val: Option<Arc<Value>>,
    tag: Arc<str>,
    seen: Signals,
    building: bool,
    holders: Vec<Weak<Queue>>,
    read_at: u64,
    builds: u64,
    built_at: u64,
}

/// One stream's outbound frames (from, rev, ops, tag): the hub pushes, the stream's thread writes.
#[derive(Default)]
pub struct Queue {
    out: Mutex<(VecDeque<Frame>, usize, bool)>,
    wake: Condvar,
}

impl Queue {
    pub(super) fn wake(&self) {
        self.wake.notify_one();
    }

    fn push(&self, f: Frame) {
        let mut o = lock(&self.out);
        if o.0.len() >= FRAMES || o.1 + f.2.len() + f.3.len() > FRAME_BYTES {
            *o = (VecDeque::new(), 0, true);
        } else {
            o.1 += f.2.len() + f.3.len();
            o.0.push_back(f);
        }
        self.wake.notify_one();
    }

    pub(super) fn take(&self, wait: Duration) -> (VecDeque<Frame>, bool) {
        let o = lock(&self.out);
        let mut o = (self.wake.wait_timeout_while(o, wait, |o| o.0.is_empty() && !o.2))
            .unwrap_or_else(PoisonError::into_inner)
            .0;
        let (frames, _, lag) = std::mem::take(&mut *o);
        (frames, lag)
    }
}

/// Every screen built once per change, for all its readers; one publisher rebuilds the held ones.
pub struct Hub {
    keys: Mutex<BTreeMap<Key, Entry>>,
    built: Condvar,
    slots: (Mutex<()>, Mutex<()>),
    kicked: (Mutex<bool>, Condvar),
    epoch: String,
    closed: AtomicBool,
}

fn wait<'m, T>(c: &Condvar, g: MutexGuard<'m, T>) -> MutexGuard<'m, T> {
    c.wait(g).unwrap_or_else(PoisonError::into_inner)
}

impl Hub {
    pub fn new() -> Hub {
        Hub {
            keys: Mutex::default(),
            built: Condvar::new(),
            slots: (Mutex::new(()), Mutex::new(())),
            kicked: (Mutex::new(false), Condvar::new()),
            epoch: format!("{:08x}", hash(&(crate::clock::instant(), crate::now())) & 0xffff_ffff),
            closed: AtomicBool::new(false),
        }
    }

    fn tag(&self, json: &str) -> Arc<str> {
        format!("\"{}.{:016x}\"", self.epoch, hash(&json)).into()
    }

    /// A successor took over: each open stream ends, so its page reconnects to the new serve.
    pub fn close(&self) {
        self.closed.store(true, Relaxed);
    }

    /// Wake the publisher now: something was written.
    pub fn kick(&self) {
        *lock(&self.kicked.0) = true;
        self.kicked.1.notify_one();
    }

    pub(super) fn read(&self, s: &Server, ctx: &Ctx, k: &Key, settle: u64) -> Option<Snap> {
        if let Some(a) = k.path.strip_prefix("/screens/lanes/") {
            s.tails.watch(a, ctx.now);
        }
        let now = s.signals(ctx, k);
        let mut m = lock(&self.keys);
        let old = loop {
            let e = m.entry(k.clone()).or_default();
            e.read_at = ctx.now;
            let deps = if e.built_at.saturating_add(settle) > ctx.now {
                k.deps() & PROMPT
            } else {
                k.deps()
            };
            if e.built && !e.seen.moved(now, deps) {
                return e.json.clone().map(|j| (e.rev, e.tag.clone(), j));
            }
            if !e.building {
                e.building = true;
                break e.json.clone().zip(e.val.clone());
            }
            m = wait(&self.built, m);
        };
        Self::trim(&mut m, ctx.now);
        drop(m);
        self.build(s, ctx, k, now, old.as_ref().map(|(j, v)| (j.as_ref(), v.as_ref())))
    }

    fn build(&self, s: &Server, ctx: &Ctx, k: &Key, now: Signals, old: Option<(&str, &Value)>) -> Option<Snap> {
        let new = {
            let s0 = || lock(&self.slots.0);
            let _slot = self
                .slots
                .0
                .try_lock()
                .or_else(|_| self.slots.1.try_lock())
                .unwrap_or_else(|_| s0());
            crate::runner::request(|| super::build(|| s.build_screen(ctx, &k.path, &k.q, k.paired)))
        }
        .map(Arc::new);
        let text: Option<Arc<str>> = new.as_ref().map(|v| v.to_string().into());
        let tag = text.as_deref().map(|t| self.tag(t)).unwrap_or_default();
        let delta = old
            .zip(new.as_deref())
            .filter(|((o, _), _)| Some(*o) != text.as_deref());
        let delta = delta.and_then(|((_, o), new)| {
            let mut d = ops(o, new);
            let badge = new.at("badge").as_u64().filter(|n| Some(*n) != o.at("badge").as_u64());
            d.extend(badge.map(|count| super::kit::wire(&blocks_core::Op::Badge { count })));
            Some(d).filter(|d| !d.is_empty())
        });
        let mut m = lock(&self.keys);
        let e = m.entry(k.clone()).or_default();
        (e.built, e.building, e.seen, e.builds, e.built_at) = (true, false, now, e.builds + 1, ctx.now);
        if e.json.is_none() && text.is_some() || delta.is_some() {
            e.rev += 1;
        }
        if let Some(d) = delta {
            let f: Frame = (
                e.rev - 1,
                e.rev,
                Value::Array(d).to_string().into(),
                tag.clone(),
                k.wire().into(),
            );
            e.holders.retain(|h| h.upgrade().map(|q| q.push(f.clone())).is_some());
        }
        e.json.clone_from(&text);
        e.val = new;
        e.tag = tag;
        let out = text.map(|j| (e.rev, e.tag.clone(), j));
        drop(m);
        self.built.notify_all();
        s.mark_read(ctx, &k.path, k.paired);
        out
    }

    fn trim(m: &mut BTreeMap<Key, Entry>, now: u64) {
        let idle = |e: &Entry| e.holders.is_empty() && !e.building;
        m.retain(|_, e| !idle(e) || e.read_at + UNHELD_SECS >= now);
        let mut unheld: Vec<(u64, Key)> = m
            .iter()
            .filter(|e| idle(e.1))
            .map(|(k, e)| (e.read_at, k.clone()))
            .collect();
        unheld.sort();
        for (_, k) in unheld.iter().rev().skip(UNHELD) {
            m.remove(k);
        }
    }

    pub(super) fn hold(&self, k: &Key, q: &Arc<Queue>) {
        let mut m = lock(&self.keys);
        m.entry(k.clone()).or_default().holders.push(Arc::downgrade(q));
        drop(m);
        self.kick();
    }

    pub(super) fn release(&self, k: &Key, q: &Arc<Queue>) {
        let mut m = lock(&self.keys);
        if let Some(e) = m.get_mut(k) {
            e.holders.retain(|h| !std::ptr::eq(h.as_ptr(), Arc::as_ptr(q)));
        }
    }

    pub(super) fn epoch(&self) -> &str {
        &self.epoch
    }

    pub(super) fn closed(&self) -> bool {
        self.closed.load(Relaxed)
    }

    fn pass(&self, s: &Server) -> bool {
        let ctx = Ctx {
            now: crate::now(),
            ..s.ctx.clone()
        };
        let mut held: Vec<(usize, bool, Key)> = {
            let mut m = lock(&self.keys);
            m.values_mut().for_each(|e| e.holders.retain(|h| h.strong_count() > 0));
            Self::trim(&mut m, ctx.now);
            m.iter()
                .map(|(k, e)| (e.holders.len(), e.built_at < ctx.now, k.clone()))
                .filter(|h| h.0 > 0)
                .collect()
        };
        held.sort_by_key(|h| std::cmp::Reverse(h.0));
        let settle = ctx.limits().serve_rebuild_secs;
        for (_, _, k) in held.iter().filter(|h| h.1) {
            drop(self.read(s, &ctx, k, settle));
        }
        !held.is_empty()
    }

    /// The publisher: asleep while no stream holds a key, else a pass each poll interval (1 s) or at once on `kick`; a screen built this second waits for the next, one moved only by a slow signal waits `serve_rebuild_secs`.
    pub fn publish(&self, s: &Server) {
        loop {
            let held = self.pass(s);
            let k = lock(&self.kicked.0);
            let mut k = if held {
                let w = self.kicked.1.wait_timeout_while(k, poll(), |k| !*k);
                w.unwrap_or_else(PoisonError::into_inner).0
            } else {
                (self.kicked.1.wait_while(k, |k| !*k)).unwrap_or_else(PoisonError::into_inner)
            };
            *k = false;
        }
    }

    /// Each key kept: its size, rev, holders and builds.
    pub fn keys(&self) -> Vec<ScreenKey> {
        let m = lock(&self.keys);
        m.iter()
            .map(|(k, e)| ScreenKey {
                key: k.wire(),
                paired: k.paired,
                bytes: e.json.as_ref().map_or(0, |j| j.len().try_into().unwrap_or(u64::MAX)),
                rev: e.rev,
                holders: e.holders.len().try_into().unwrap_or(u64::MAX),
                builds: e.builds,
            })
            .collect()
    }
}

fn frame(seq: u64, tag: &str, ops: &str) -> String {
    let build = super::page_build();
    format!("id: {tag}\ndata: {{\"build\":\"{build:08x}\",\"ops\":{ops},\"seq\":{seq}}}\n\n")
}

fn whole(j: &str) -> String {
    let badge = serde_json::from_str::<Value>(j)
        .ok()
        .and_then(|v| v.at("badge").as_u64());
    let badge = badge.map(|n| format!(",{{\"count\":{n},\"op\":\"badge\"}}"));
    format!("[{{\"op\":\"screen\",\"screen\":{j}}}{}]", badge.unwrap_or_default())
}

struct StreamSlot<'a>(&'a Mutex<BTreeMap<String, usize>>, String);

impl<'a> StreamSlot<'a> {
    fn take(m: &'a Mutex<BTreeMap<String, usize>>, who: String) -> Option<Self> {
        let mut held = lock(m);
        let n = held.entry(who.clone()).or_default();
        (*n < STREAMS_PER_DEVICE).then(|| {
            *n = n.saturating_add(1);
            Self(m, who)
        })
    }
}

impl Drop for StreamSlot<'_> {
    fn drop(&mut self) {
        let mut held = lock(self.0);
        if let Some(n) = held.get_mut(&self.1) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                held.remove(&self.1);
            }
        }
    }
}

impl Server<'_> {
    fn signals(&self, ctx: &Ctx, k: &Key) -> Signals {
        let at = |p: &std::path::Path| hash(&std::fs::metadata(p).and_then(|m| m.modified()).ok());
        let reads = if self.r.defer {
            self.r.changes.load(Relaxed)
        } else {
            self.r.changes.fetch_add(1, Relaxed)
        };
        Signals([
            crate::db::last_seq(&ctx.state),
            crate::db::stamp(&ctx.state, "board").unwrap_or(0),
            reads,
            at(&ctx.config),
            at(&ctx.state.with_file_name("cache")),
            ctx.now / 30,
            k.path
                .strip_prefix("/screens/lanes/")
                .map_or(0, |a| self.tails.version(a)),
        ])
    }

    pub(super) fn screen_get(
        &self,
        ctx: &Ctx,
        head: &str,
        path: &str,
        query: &str,
        auth: &Auth,
        extra: &mut String,
    ) -> Res {
        if !self.allowed(ctx, head) {
            return line("403 Forbidden", "foreign Host or Origin");
        }
        let paired = auth.is_ok();
        if path.starts_with("/screens/lanes/") && !paired {
            return line("401 Unauthorized", "pair this device first");
        }
        if let Some(a) = path
            .strip_prefix("/screens/lanes/")
            .and_then(|p| p.strip_suffix("/older"))
        {
            let page = self.tails.page(a, form(query).get("before").map_or("", String::as_str));
            let gone = || line("410 Gone", "the tail was read again: open the lane once more");
            return page.map_or_else(gone, |v| ("200 OK", JSON, v.to_string().into_bytes()));
        }
        let q = super::screens::fill(ctx, auth.as_ref().ok().map(|d| d.label.as_str()), path, form(query));
        let Some((_, tag, json)) = self.hub.read(self, ctx, &Key::new(path, &q, paired), 0) else {
            return line("404 Not Found", "no such screen");
        };
        *extra += &format!("ETag: {tag}\r\n");
        if header(head, "if-none-match") == Some(&*tag) {
            return ("304 Not Modified", JSON, vec![]);
        }
        ("200 OK", JSON, json.as_bytes().to_vec())
    }

    pub(super) fn stream(&self, s: &mut TcpStream, req: &str, path: &str, query: &str) -> std::io::Result<()> {
        let (head, base) = (
            req.split("\r\n\r\n").next().unwrap_or_default(),
            path.trim_end_matches("/stream"),
        );
        let ctx = || Ctx {
            now: crate::now(),
            ..self.ctx.clone()
        };
        let dev = crate::devices::check(self.ctx, header(head, "drover-device").unwrap_or_default());
        let paired = dev.is_ok();
        let label = dev.as_ref().ok().map(|d| d.label.clone());
        let who = match dev {
            Ok(d) => d.hash,
            Err(_) => s.peer_addr().map(|a| a.ip().to_string()).unwrap_or_default(),
        };
        let slot = StreamSlot::take(&self.streams, who);
        let q = super::screens::fill(self.ctx, label.as_deref(), base, form(query));
        let mine = Arc::new(Queue::default());
        let first = (slot.is_some() && self.allowed(self.ctx, head))
            .then(|| self.hub.read(self, &ctx(), &Key::new(base, &q, paired), 0))
            .flatten()
            .and_then(|(_, _, j)| {
                let key = Key::new(base, &pages::window(q, &serde_json::from_str(&j).ok()?), paired);
                self.hub.hold(&key, &mine);
                Some((self.hub.read(self, &ctx(), &key, 0)?, key))
            });
        let Some(((mut have, tag, json), key)) = first else {
            let st = if slot.is_some() {
                "404 Not Found"
            } else {
                "503 Service Unavailable"
            };
            let body = r#"{"line":"no stream"}"#;
            let n = body.len();
            return write!(
                s,
                "HTTP/1.1 {st}\r\nContent-Type: {JSON}\r\nContent-Length: {n}\r\nConnection: close\r\n\r\n{body}"
            );
        };
        let mut seq = 1;
        let mut msg = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\n\r\n"
            .to_string()
            + &frame(seq, &tag, &whole(&json));
        let mut ping = crate::clock::instant();
        let mut z = sse::Stream::new(head);
        let mut missed = 0;
        'out: loop {
            let end = crate::clock::instant() + super::heartbeat().saturating_mul(2);
            if !z.frame(&msg).is_ok_and(|b| sent(s, &b, end)) {
                break;
            }
            msg.clear();
            while msg.is_empty() {
                if hung_up(s) || self.hub.closed.load(Relaxed) {
                    break 'out;
                }
                let beat = super::heartbeat();
                let (frames, mut lag) = mine.take(beat.min(Duration::from_millis(500)));
                for (from, rev, ops, tag, _) in &frames {
                    if *rev <= have {
                        continue;
                    }
                    lag |= *from != have;
                    if !lag {
                        seq += 1;
                        msg += &frame(seq, tag, ops);
                        have = *rev;
                    }
                }
                let caught_up = lag.then(|| self.hub.read(self, &ctx(), &key, 0)).flatten();
                if let Some((rev, tag, j)) = caught_up.filter(|r| r.0 != have) {
                    seq += 1;
                    msg += &frame(seq, &tag, &whole(&j));
                    have = rev;
                }
                if msg.is_empty() && ping.elapsed() >= beat {
                    missed = if drover_sys::unsent(s) > 0 { missed + 1 } else { 0 };
                    if missed >= 2 {
                        break 'out;
                    }
                    (msg, ping) = (": ping\n\n".into(), crate::clock::instant());
                }
            }
        }
        Ok(())
    }
}

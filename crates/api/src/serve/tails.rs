use super::{lanes, lock, working, Config, Ctx, Server};
use crate::api::Block;
use crate::session::transcript::{archived, read_many, Transcript};
use crate::shed::proto::{Cursor, Logged};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::Duration;

const SHOWN: u64 = 200;
const CHUNK: u64 = 50;
const DEEP: usize = 5000;
const WATCHED_BYTES: usize = 512 << 10;
const ALL_BYTES: usize = 16 << 20;
const WATCH_SECS: u64 = 600;

pub(super) fn window<T: std::fmt::Debug>(v: &[T], n: usize, kb: usize) -> &[T] {
    let (mut size, mut k) = (0, 0);
    for x in v.iter().rev().take(n) {
        size += format!("{x:?}").len();
        k += usize::from(k == 0 || size <= kb << 10);
    }
    v.get(v.len() - k..).unwrap_or_default()
}

#[derive(Default)]
struct Tail {
    gen: u32,
    lines: VecDeque<(u64, String)>,
    bytes: usize,
    more: bool,
    deep: bool,
    archived: bool,
    pid: Option<i32>,
    cursor: Option<Cursor>,
    watched_at: u64,
    read_at: u64,
    ver: u64,
}

#[derive(Clone, Copy)]
enum Source {
    Live(Option<(Option<i32>, Cursor, bool)>),
    Archived,
}

impl Tail {
    fn watched(&self, now: u64) -> bool {
        self.watched_at > 0 && self.watched_at + WATCH_SECS >= now
    }

    fn pop(&mut self) -> usize {
        let n = self.lines.pop_front().map_or(0, |l| l.1.len());
        self.bytes = self.bytes.saturating_sub(n);
        self.more = true;
        n
    }

    fn replace(&mut self, lines: VecDeque<(u64, String)>, more: bool) {
        self.gen = self.gen.saturating_add(1);
        self.bytes = lines.iter().map(|l| l.1.len()).sum();
        (self.lines, self.more) = (lines, more);
    }

    fn events(&mut self, new: &[Logged], incremental: bool) -> bool {
        let line = |e: &Logged| (e.seq, serde_json::to_string(e).unwrap_or_default());
        let (front, back) = (self.lines.front().map(|l| l.0), self.lines.back().map(|l| l.0));
        if back.is_none() {
            self.replace(new.iter().map(line).collect(), new.first().is_some_and(|e| e.seq > 1));
            return !new.is_empty();
        }
        let older: Vec<(u64, String)> = new
            .iter()
            .filter(|e| front.is_some_and(|f| e.seq < f))
            .map(line)
            .collect();
        let newer: Vec<(u64, String)> = new
            .iter()
            .filter(|e| back.is_some_and(|b| e.seq > b))
            .map(line)
            .collect();
        let changed = !older.is_empty() || !newer.is_empty();
        if !incremental {
            self.more = new.first().is_some_and(|e| e.seq > 1) || (older.is_empty() && self.more);
        }
        self.bytes += older.iter().chain(&newer).map(|l| l.1.len()).sum::<usize>();
        older.into_iter().rev().for_each(|l| self.lines.push_front(l));
        self.lines.extend(newer);
        changed
    }

    fn trim(&mut self, now: u64) {
        let (n, max) = if self.watched(now) {
            (DEEP, WATCHED_BYTES)
        } else {
            self.deep = false;
            (usize::try_from(SHOWN).unwrap_or(DEEP), usize::MAX)
        };
        while self.lines.len() > n || self.bytes > max && self.lines.len() > 1 {
            self.pop();
        }
    }

    fn blocks(&self, agent: &str, from: u64, to: u64) -> Vec<Value> {
        let lines = self.lines.iter().filter(|l| (from..to).contains(&l.0));
        let id = |n: u64| format!("t{}-{n}", self.gen);
        let ev: Vec<Logged> = lines.filter_map(|l| serde_json::from_str(&l.1).ok()).collect();
        let said = |(n, b): &(u64, Block)| super::screens::said(agent, &id(*n), b);
        super::v1::acp_numbered(&ev).iter().map(said).collect()
    }
}

type LiveRead<'a> = (&'a lanes::Lane, usize, Option<Cursor>);
type ArchRead<'a> = (&'a lanes::Lane, usize);

/// Each lane's last lines, numbered and masked, fed in the background; a lane sheet reads only these.
#[derive(Default)]
pub struct Tails {
    lanes: Mutex<BTreeMap<String, Tail>>,
    changes: AtomicU64,
}

impl Tails {
    /// A lane sheet is open on `agent` at `now`: its tail is read deep and often for 10 min.
    pub fn watch(&self, agent: &str, now: u64) {
        lock(&self.lanes).entry(agent.into()).or_default().watched_at = now;
    }

    /// Bumped when `agent`'s kept lines change.
    pub fn version(&self, agent: &str) -> u64 {
        lock(&self.lanes).get(agent).map_or(0, |t| t.ver)
    }

    /// Lane `l`'s transcript blocks: its last 200 lines from a 50-line boundary, each block `t<gen>-<first line>`.
    pub fn sheet(&self, l: &lanes::Lane) -> Vec<Value> {
        let mut m = lock(&self.lanes);
        if let Some(t) = m.get_mut(&l.name).filter(|_| l.session.is_some()) {
            t.archived = false;
        }
        let Some((t, last)) = m.get(&l.name).and_then(|t| Some((t, t.lines.back()?.0))) else {
            let fed = m.get(&l.name).is_some_and(|t| t.read_at > 0);
            return match l.session {
                Some(_) if !fed => vec![json!({"type": "row", "id": "loading", "title": "transcript loading…"})],
                _ => vec![],
            };
        };
        let lo = last.saturating_sub(SHOWN - 1).max(1);
        let from = (lo - 1) / CHUNK * CHUNK + 1;
        let shown: Vec<&(u64, String)> = t.lines.iter().filter(|l| l.0 >= from).collect();
        let fit = window(&shown, shown.len(), 32).first().map_or(from, |l| l.0);
        let up = fit.saturating_sub(1).div_ceil(CHUNK) * CHUNK + 1;
        t.blocks(
            &l.name,
            if fit > from {
                up.min((last - 1) / CHUNK * CHUNK + 1)
            } else {
                from
            },
            last + 1,
        )
    }

    /// The 200 kept lines before block `before` (`t<gen>-<n>`) of `agent`'s tail; None once its gen moved on.
    pub fn page(&self, agent: &str, before: &str) -> Option<Value> {
        let (gen, n) = before.strip_prefix('t')?.split_once('-')?;
        let (gen, n) = (gen.parse::<u32>().ok()?, n.parse::<u64>().ok()?);
        let m = lock(&self.lanes);
        let t = m.get(agent).filter(|t| t.gen == gen)?;
        let from = n.saturating_sub(SHOWN).max(1);
        let more = t.lines.front().is_some_and(|f| f.0 < from) || t.more;
        Some(json!({"blocks": t.blocks(agent, from, n), "more": more}))
    }

    fn put_one(&self, agent: &str, got: Option<Transcript>, asked: usize, now: u64, src: Source) -> bool {
        let mut m = lock(&self.lanes);
        let t = m.entry(agent.into()).or_default();
        let (archived, meta) = match src {
            Source::Live(meta) => (false, meta),
            Source::Archived => (true, None),
        };
        t.read_at = now;
        t.archived = archived;
        t.deep |= asked == DEEP && (got.is_some() || archived);
        let incremental = meta.as_ref().is_some_and(|x| x.2);
        if let Some((pid, cursor, _)) = meta.filter(|_| got.is_some()) {
            t.pid = pid;
            t.cursor = (cursor.seq > 0).then_some(cursor);
        }
        let changed = got.is_some_and(|ev| {
            t.events(
                ev.get(ev.len().saturating_sub(asked)..).unwrap_or_default(),
                incremental,
            )
        });
        if changed {
            t.ver = self.changes.fetch_add(1, Relaxed) + 1;
        }
        changed
    }

    #[cfg(test)]
    fn put(&self, agent: &str, got: Option<Transcript>, asked: usize, now: u64) -> bool {
        let changed = self.put_one(agent, got, asked, now, Source::Live(None));
        Self::bound(&mut lock(&self.lanes), now);
        changed
    }

    fn any_due(&self, now: u64) -> bool {
        let m = lock(&self.lanes);
        m.is_empty()
            || m.values()
                .any(|t| t.read_at == 0 || t.watched(now) && (!t.archived && t.read_at < now || !t.deep))
    }

    fn due<'a>(&self, all: &'a [lanes::Lane], now: u64) -> (Vec<LiveRead<'a>>, Vec<ArchRead<'a>>) {
        let names: std::collections::HashSet<&str> = all.iter().map(|l| l.name.as_str()).collect();
        let mut live: Vec<LiveRead<'a>> = vec![];
        let mut arch: Vec<ArchRead<'a>> = vec![];
        let mut m = lock(&self.lanes);
        m.retain(|k, _| names.contains(k.as_str()));
        for l in all {
            let t = m.entry(l.name.clone()).or_default();
            let w = t.watched(now);
            let due = if l.session.is_some() {
                t.read_at == 0 || w && (t.read_at < now || !t.deep)
            } else {
                t.read_at == 0 || !t.archived || w && !t.deep
            };
            if !due {
                continue;
            }
            let n = if w && (!t.deep || l.session.is_none() && !t.archived) {
                DEEP
            } else {
                200
            };
            if let Some(s) = &l.session {
                let since = ((!w || t.deep) && t.pid == s.pid).then_some(t.cursor).flatten();
                live.push((l, n, since));
            } else {
                arch.push((l, n));
            }
        }
        (live, arch)
    }

    fn bound(m: &mut BTreeMap<String, Tail>, now: u64) {
        for t in m.values_mut() {
            t.trim(now);
        }
        let mut total: usize = m.values().map(|t| t.bytes).sum();
        let mut order: Vec<&mut Tail> = m.values_mut().collect();
        order.sort_by_key(|t| t.watched_at);
        for t in order {
            while total > ALL_BYTES && t.lines.len() > 1 {
                total = total.saturating_sub(t.pop());
            }
        }
    }
}

impl Server<'_> {
    pub(super) fn feed_tails(&self) {
        loop {
            let now = crate::now();
            if self.tails.any_due(now) {
                self.feed(now);
            }
            crate::clock::sleep(Duration::from_secs(1));
        }
    }

    pub(super) fn feed(&self, now: u64) {
        let (Ok(cfg), Ok(ev)) = (Config::kept(self.ctx), working(&self.ctx.state)) else {
            return;
        };
        let ctx = Ctx {
            now,
            ..self.ctx.clone()
        };
        let Some(list) = self.recent_sessions(now, &cfg) else {
            return;
        };
        let all = crate::snapshot::lanes(&ctx, &cfg, (&ev, &ev.states), &list);
        let (live, arch) = self.tails.due(&all, now);
        if live.is_empty() && arch.is_empty() {
            return;
        }
        let changed = self.read_due(&ctx, live, arch, now);
        if changed {
            self.hub.kick();
        }
        Tails::bound(&mut lock(&self.tails.lanes), now);
    }

    fn read_due(&self, ctx: &Ctx, live: Vec<LiveRead<'_>>, arch: Vec<ArchRead<'_>>, now: u64) -> bool {
        let reqs: Vec<(&str, Option<Cursor>, Option<usize>)> = live
            .iter()
            .filter_map(|(l, n, c)| Some((l.session.as_ref()?.name.as_str(), *c, Some(*n))))
            .collect();
        let mut changed = false;
        for ((l, n, c), got) in live.into_iter().zip(read_many(&self.r, &reqs)) {
            let pid = l.session.as_ref().and_then(|s| s.pid);
            let (ev, meta) = match got {
                Some((ev, cur)) => (Some(ev), Some((pid, cur, c.is_some()))),
                None => (None, None),
            };
            changed |= self.tails.put_one(&l.name, ev, n, now, Source::Live(meta));
        }
        for (l, n) in arch {
            changed |= self
                .tails
                .put_one(&l.name, archived(ctx, &l.name), n, now, Source::Archived);
        }
        changed
    }

    pub(super) fn tick(&self) {
        let mut w = lock(&self.watch);
        let now = crate::now();
        let log = Some((crate::db::last_seq(&self.ctx.state), None));
        let kicked = self.kick.swap(false, Relaxed);
        if kicked {
            self.purge();
        }
        if self.addr.is_none() {
            return;
        }
        let log_changed = log != w.log;
        if log_changed {
            w.log = log;
            w.queued = working(&self.ctx.state).is_ok_and(|e| super::chat::has_queued(&e));
        }
        if !w.queued {
            return;
        }
        let driving = crate::drive::running(self.ctx, "");
        let mut changed = kicked || log_changed || driving != w.driving;
        w.driving = driving;
        let at = self.snapshot().0;
        if at.is_some() {
            changed |= super::hash(&at) != w.agents.1;
            w.agents = (now, super::hash(&at));
        } else if now >= w.agents.0 + 2 {
            let sig = self.session_sig(now);
            changed |= sig != w.agents.1;
            w.agents = (now, sig);
        }
        let at = &Ctx {
            now,
            ..self.ctx.clone()
        };
        let agents = changed.then(|| self.sessions(now)).flatten();
        for job in agents.map(|a| super::chat::flush(at, &a.running())).unwrap_or_default() {
            super::chat::deliver(at, &self.r, &job);
        }
    }

    pub(super) fn session_sig(&self, now: u64) -> u64 {
        let kept = lock(&self.listed).clone();
        let got = kept.filter(|(t, a)| now < t + 2 && a.listed()).map_or_else(
            || {
                let a = crate::session::Sessions(crate::session::on(&self.r).map_err(|e| format!("{e:#}")));
                if a.listed() {
                    *lock(&self.listed) = Some((now, a.clone()));
                }
                a
            },
            |(_, a)| a,
        );
        if !got.listed() {
            return 0;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for s in got.live() {
            std::hash::Hash::hash(&(s.name.as_str(), s.pid, s.life, s.note.as_deref()), &mut h);
        }
        std::hash::Hasher::finish(&h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(n: u64, text: &str) -> Logged {
        serde_json::from_value(json!({"seq": n, "event": "turn", "prompt": text})).unwrap()
    }

    #[test]
    fn the_tails_stay_under_their_bound() {
        let (tails, now) = (Tails::default(), 1_000_000);
        let line = "abc def ".repeat(1536);
        let log: Vec<Logged> = (1..=5000).map(|i| said(i, &format!("{i} {line}"))).collect();
        for i in 0..10 {
            let agent = format!("lane-{i}");
            if i < 3 {
                tails.watch(&agent, now);
            }
            let asked = if i < 3 { DEEP } else { 200 };
            tails.put(&agent, Some(log.clone()), asked, now);
        }
        let m = lock(&tails.lanes);
        let total: usize = m.values().map(|t| t.bytes).sum();
        assert!(total <= ALL_BYTES, "{total}");
        assert_eq!(
            total,
            m.values()
                .map(|t| t.lines.iter().map(|l| l.1.len()).sum::<usize>())
                .sum::<usize>()
        );
        let one = json!(log[4999]).to_string().len();
        for i in 0..3 {
            let b = m[&format!("lane-{i}")].bytes;
            assert!(
                b <= WATCHED_BYTES && b + one > WATCHED_BYTES,
                "watched lanes keep 512 KB: {b}"
            );
        }
        let lines = |i: usize| m[&format!("lane-{i}")].lines.len();
        assert!(
            (3..10).all(|i| lines(i) <= 200),
            "unwatched lanes keep 200 events at most"
        );
        assert!((3..10).any(|i| lines(i) < 200), "unwatched lanes shrink first");
        assert!(m.values().all(|t| t.more), "the oldest events went");
    }

    #[test]
    fn a_sheet_of_long_events_keeps_32_kb_from_a_block_boundary() {
        let (tails, now) = (Tails::default(), 1_000_000);
        let log: Vec<Logged> = (1..=300)
            .map(|i| said(i, &format!("{i} {}", "ab ".repeat(100))))
            .collect();
        tails.watch("lane", now);
        tails.put("lane", Some(log), DEEP, now);
        let l = lanes::Lane {
            name: "lane".into(),
            ..lanes::Lane::default()
        };
        let sheet = tails.sheet(&l);
        let first = sheet.first().and_then(|b| b["id"].as_str()).unwrap();
        assert_eq!(first, "t1-251", "{sheet:?}");
        assert_eq!(sheet.last().and_then(|b| b["id"].as_str()), Some("t1-300"), "{sheet:?}");
        assert!(json!(sheet).to_string().len() <= 32 << 10);
    }

    #[test]
    fn watched_archived_tail_stops_being_due_after_deep_read() {
        let (tails, now) = (Tails::default(), 1_000_000);
        tails.put_one("lane", Some(vec![said(1, "hi")]), 200, now, Source::Live(None));
        assert!(!tails.any_due(now + 1));
        tails.watch("lane", now + 1);
        assert!(tails.any_due(now + 1));
        tails.put_one(
            "lane",
            Some(vec![said(1, "hi"), said(2, "done")]),
            DEEP,
            now + 1,
            Source::Archived,
        );
        assert!(!tails.any_due(now + 2));
        tails.watch("missing", now + 1);
        tails.put_one("missing", None, DEEP, now + 1, Source::Archived);
        assert!(!tails.any_due(now + 2));
    }

    struct StubShed {
        ls: Value,
        calls: std::sync::atomic::AtomicUsize,
    }

    impl crate::runner::Runner for StubShed {
        fn run(&self, _prog: &str, _args: &[String]) -> anyhow::Result<crate::runner::Out> {
            Ok(crate::runner::Out::default())
        }
        fn run_in(&self, _prog: &str, _args: &[String], _stdin: &str) -> anyhow::Result<crate::runner::Out> {
            self.calls.fetch_add(1, Relaxed);
            let hello = crate::shed::proto::Response::ok(
                json!(1),
                json!({"product": "shed", "protocol": crate::shed::proto::PROTOCOL, "version": "0.1.0"}),
            );
            let ls = crate::shed::proto::Response::ok(json!(2), self.ls.clone());
            Ok(crate::runner::Out {
                code: 0,
                stdout: format!(
                    "{}\n{}\n",
                    serde_json::to_string(&hello).unwrap(),
                    serde_json::to_string(&ls).unwrap()
                ),
                stderr: String::new(),
            })
        }
        fn shed(&self) -> Option<crate::shed::Shed> {
            Some(crate::shed::Shed {
                wire: crate::shed::Wire::Connect,
                acp: None,
                policy: String::new(),
            })
        }
    }

    #[test]
    fn session_sig_matches_across_cache_miss_and_hit_with_exited_sessions() {
        let terms = json!([
            {
                "name": "drover-impl-1",
                "labels": {"fleet": "drover"},
                "cwd": "/wt/1",
                "cmd": ["sh"],
                "keep": true,
                "state": "running",
                "pid": 101,
                "exit": null,
                "flow": {"state": "running", "since": 0, "row": ""},
                "reported": {"state": "working"}
            },
            {
                "name": "drover-impl-2",
                "labels": {"fleet": "drover"},
                "cwd": "/wt/2",
                "cmd": ["sh"],
                "keep": true,
                "state": "exited",
                "pid": 102,
                "exit": 0,
                "flow": {"state": "exited", "since": 0, "row": ""},
                "reported": {"state": "done"}
            }
        ]);
        let r = StubShed {
            ls: terms,
            calls: std::sync::atomic::AtomicUsize::new(0),
        };
        let ctx = Ctx {
            config: std::path::PathBuf::new(),
            state: std::path::PathBuf::new(),
            worktrees: std::path::PathBuf::new(),
            exe: String::new(),
            now: 100,
            home: std::path::PathBuf::new(),
        };
        let s = Server::new(&ctx, &r, None);
        let miss = s.session_sig(100);
        let hit = s.session_sig(101);
        assert_ne!(miss, 0);
        assert_eq!(miss, hit, "cache miss and cache hit must produce the same signature");
        assert_eq!(r.calls.load(Relaxed), 1, "second call uses cached session list");
    }
}

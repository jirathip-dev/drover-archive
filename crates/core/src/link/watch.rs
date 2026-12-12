use super::frame::{Body, Frame, Report, Seen, Verdict, Watch, Worktree, V};
use crate::runner::{ok, Runner};
use std::path::Path;

const VERDICT_MAX: usize = 64 * 1024;

fn head(r: &dyn Runner, wt: &str) -> Option<(String, u64)> {
    let g = ok(r, "git", &["-C", wt, "log", "-1", "--format=%H %ct"]).ok()?;
    let (h, t) = g.trim().split_once(' ')?;
    Some((h.into(), t.parse().ok()?))
}

fn verdict(wt: &str) -> Option<Verdict> {
    let p = Path::new(wt).join("verdict.md");
    let at = std::fs::metadata(&p).ok()?.modified().ok()?;
    let mut text = std::fs::read_to_string(&p).ok()?;
    let cut = (0..=VERDICT_MAX.min(text.len()))
        .rev()
        .find(|i| text.is_char_boundary(*i));
    text.truncate(cut.unwrap_or_default());
    let at = at.duration_since(std::time::UNIX_EPOCH).ok()?;
    let mtime_ms = u64::try_from(at.as_millis()).unwrap_or(u64::MAX);
    Some(Verdict {
        mtime: at.as_secs(),
        text,
        mtime_ms,
    })
}

/// This host's whole truth for `watch`: its shed's sessions and each named worktree's facts.
pub fn report(r: &dyn Runner, watch: &Watch) -> Report {
    let looked = crate::session::list::wire(r).and_then(|w| crate::session::look::now(r, &w));
    let (mut sessions, words, shed) = match looked {
        Ok(l) => (l.terms.clone(), l.words.clone(), None),
        Err(e) => (vec![], None, Some(format!("{e:#}"))),
    };
    let mut lanes = vec![];
    let dead: Vec<&String> = (watch.roots.iter())
        .filter(|d| !crate::runner::answers(r.limits(), Path::new(d)))
        .collect();
    for wt in watch
        .worktrees
        .iter()
        .filter(|w| !dead.iter().any(|r| Path::new(w).starts_with(r)))
    {
        let head = head(r, wt);
        if head.is_none() && !Path::new(wt).exists() {
            continue;
        }
        let worktree = Worktree {
            path: wt.clone(),
            head,
            dirty: crate::spawn::dirty(r, Path::new(wt)),
            verdict: verdict(wt),
        };
        let at = sessions.iter().position(|s| s.cwd.starts_with(wt));
        lanes.push(Seen {
            session: at.map(|i| sessions.remove(i)),
            worktree: Some(worktree),
        });
    }
    lanes.extend(sessions.into_iter().map(|s| Seen {
        session: Some(s),
        worktree: None,
    }));
    Report {
        build: crate::VERSION.into(),
        shed,
        lanes,
        sample: crate::host::own(r),
        words,
    }
}

/// This host's `Report` for `watch` as a frame of its own boot.
pub fn frame(r: &dyn Runner, watch: &Watch) -> anyhow::Result<Frame> {
    let boot = (crate::clock::nanos() ^ u128::from(crate::runner::pid())) % (1 << 64);
    let at = u64::try_from(crate::clock::nanos() / 1_000_000)?;
    let body = Body::Report(report(r, watch));
    Ok(Frame {
        v: V,
        boot: format!("{boot:016x}"),
        n: 1,
        at,
        body,
    })
}

fn own(r: &dyn Runner) -> Option<crate::shed::With<'_>> {
    r.shed().is_none().then(|| {
        let sh = crate::shed::Shed {
            wire: crate::shed::Wire::Connect,
            acp: None,
            policy: "ask".into(),
        };
        crate::shed::With(r, sh)
    })
}

fn stamp(r: &dyn Runner, watch: &Watch) -> String {
    let seen = crate::session::list::on(r).map(|all| {
        let one = |s: &crate::session::Session| format!("{} {:?}", s.name, s.life);
        all.iter().map(one).collect::<Vec<_>>()
    });
    let stat = |wt: &String| {
        let m = std::fs::metadata(Path::new(wt).join("verdict.md")).ok();
        format!("{wt} {:?}", m.map(|m| (m.len(), m.modified().ok())))
    };
    format!("{seen:?} {:?}", watch.worktrees.iter().map(stat).collect::<Vec<_>>())
}

/// `drover hosts watch`: the `Watch` on `stdin`'s first line answered with a `Report`, then one a change and a `Beat` when idle, until a frame cannot be written or `stdin` closes. Each later line of `stdin` is a new `Watch`.
pub fn watch(
    r: &dyn Runner,
    stdin: &mut (dyn std::io::Read + Send),
    out: &mut dyn std::io::Write,
) -> anyhow::Result<()> {
    let own = own(r);
    let r: &dyn Runner = own.as_ref().map_or(r, |w| w);
    let mut stdin = std::io::BufReader::new(stdin);
    let mut first = String::new();
    std::io::BufRead::read_line(&mut stdin, &mut first)?;
    let mut w: Watch = serde_json::from_str(&first)?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        s.spawn(move || {
            std::io::BufRead::lines(stdin)
                .map_while(Result::ok)
                .try_for_each(|l| tx.send(l))
        });
        let Frame { boot, body, .. } = frame(r, &w)?;
        let (mut n, mut body, mut last, mut sampled) = (0, body, stamp(r, &w), crate::clock::instant());
        loop {
            n += 1;
            let at = u64::try_from(crate::clock::nanos() / 1_000_000)?;
            let f = Frame {
                v: V,
                boot: boot.clone(),
                n,
                at,
                body,
            };
            writeln!(out, "{}", serde_json::to_string(&f)?)?;
            out.flush()?;
            let said = crate::clock::instant();
            body = loop {
                crate::clock::sleep(std::time::Duration::from_millis(w.poll_millis.max(1)));
                let mut fresh = false;
                loop {
                    match rx.try_recv() {
                        Ok(l) if l.starts_with('{') => (w, fresh) = (serde_json::from_str(&l)?, true),
                        Ok(_) => {}
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => return Ok(()),
                    }
                }
                let now = stamp(r, &w);
                if fresh || now != last || sampled.elapsed().as_secs() >= w.sample_secs {
                    (last, sampled) = (now, crate::clock::instant());
                    break Body::Report(report(r, &w));
                }
                if said.elapsed().as_secs() >= w.beat_secs {
                    break Body::Beat;
                }
            };
        }
    })
}

/// `drover hosts report`, or `drover hosts watch` when `kept_open` (on the process's own `stdin`, read on a thread).
pub fn answer(
    r: &dyn Runner,
    kept_open: bool,
    stdin: &mut dyn std::io::Read,
    out: &mut dyn std::io::Write,
) -> anyhow::Result<()> {
    if kept_open {
        watch(r, &mut std::io::stdin(), out)
    } else {
        serve(r, stdin, out)
    }
}

/// `drover hosts report`: the `Watch` on `stdin` answered with one frame line on `out`; with no shed runtime set, the host's own shed (`shed connect`).
pub fn serve(r: &dyn Runner, stdin: &mut dyn std::io::Read, out: &mut dyn std::io::Write) -> anyhow::Result<()> {
    let own = own(r);
    let r: &dyn Runner = own.as_ref().map_or(r, |w| w);
    let mut w = String::new();
    stdin.read_to_string(&mut w)?;
    writeln!(
        out,
        "{}",
        serde_json::to_string(&frame(r, &serde_json::from_str(&w)?)?)?
    )?;
    Ok(())
}

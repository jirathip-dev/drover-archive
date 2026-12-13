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

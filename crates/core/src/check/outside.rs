use crate::config::Config;
use crate::events::{emit, fold, working, Event, Json, Log};
use crate::gh;
use crate::runner::Runner;
use crate::Ctx;
use anyhow::Result;
use serde_json::json;
use std::io::Write;
use std::sync::Arc;

pub(crate) fn closed_on_github(
    (ctx, cfg, r, out): (&Ctx, &Config, &dyn Runner, &mut dyn Write),
    ev: Arc<Log>,
    only: Option<&str>,
) -> Result<Arc<Log>> {
    let st = fold(&ev);
    let mut any = false;
    for (name, f) in cfg.fleet.iter().filter(|(n, _)| only.is_none_or(|o| o == *n)) {
        let state = |n: u64| st.get(&(name.clone(), n));
        let mut open: Vec<u64> = (st.values().filter(|s| s.fleet == *name && !s.done()))
            .map(|s| s.issue)
            .collect();
        let queue: Vec<u64> = crate::queue::replay(&ev, name).iter().map(|i| i.issue).collect();
        open.extend(queue.iter().filter(|n| state(**n).is_none()));
        let watched: Vec<u64> = (crate::epic::watched(&ev, &st, name).into_iter())
            .filter(|n| !open.contains(n))
            .collect();
        open.extend(watched);
        open.retain(|n| gh::cached_pr(ctx, name, *n).at("state") != "MERGED");
        let shut: Vec<u64> = (queue.into_iter())
            .filter(|n| state(*n).is_some_and(|s| s.state == "closed"))
            .collect();
        let asked = [open.as_slice(), &shut].concat();
        let (Ok(closed), Ok(back)) = (
            gh::closed(ctx, r, f, name, &asked, ctx.now),
            gh::open(ctx, r, f, name, &shut, ctx.now),
        ) else {
            continue;
        };
        for n in back {
            writeln!(out, "{name} #{n} reopened outside drover")?;
            emit(
                &ctx.state,
                cfg,
                Event::new(ctx.now, name, Some(n), "reopened", json!({"by": "external"})),
            )?;
            any = true;
        }
        for (n, pr) in closed.into_iter().filter(|(n, _)| open.contains(n)) {
            let (said, why) = if pr {
                ("is a pull request, not an issue", "a pull request, not an issue")
            } else {
                ("closed on GitHub", "issue closed on GitHub")
            };
            writeln!(out, "{name} #{n} {said}")?;
            let d = json!({"by": "external", "why": why});
            emit(&ctx.state, cfg, Event::new(ctx.now, name, Some(n), "closed-other", d))?;
            if !pr {
                let ended = crate::issue::closed(ctx, cfg, r, out, (name, n), ("closed outside drover", "external"));
                if let Err(e) = ended {
                    writeln!(out, "{name} #{n}: {e:#}")?;
                }
            }
            any = true;
        }
    }
    if any {
        return working(&ctx.state);
    }
    Ok(ev)
}

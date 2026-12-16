use crate::sched::World;

/// A hard state a run must reach: each gate scenario aims at one, and the nightly's random seeds must hit each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reach {
    Stuck,
    RespawnLoop,
    BaseRed,
    StaleHeadRefused,
    HeadMovedAfterPass,
    MergeAfterRetriedVerdict,
    DoneRefusedCard,
}

impl Reach {
    pub const ALL: &'static [Reach] = &[
        Reach::Stuck,
        Reach::RespawnLoop,
        Reach::BaseRed,
        Reach::StaleHeadRefused,
        Reach::HeadMovedAfterPass,
        Reach::MergeAfterRetriedVerdict,
        Reach::DoneRefusedCard,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Reach::Stuck => "stuck",
            Reach::RespawnLoop => "respawn-loop",
            Reach::BaseRed => "base-red",
            Reach::StaleHeadRefused => "stale-head-refused",
            Reach::HeadMovedAfterPass => "head-moved-after-pass",
            Reach::MergeAfterRetriedVerdict => "merge-after-retried-verdict",
            Reach::DoneRefusedCard => "done-refused-card",
        }
    }
}

/// After each append: the hard states its event shows.
pub fn on_append(w: &mut World) {
    let Some(ev) = w.wrote.last().map(|x| x.ev.clone()) else {
        return;
    };
    let n = ev.issue.unwrap_or(0);
    let data = serde_json::to_string(&ev.data).unwrap_or_default();
    let hit = match ev.kind.as_str() {
        "needs-human" if ev.str("code") == Some("STUCK") => Some(Reach::Stuck),
        "needs-human" if ev.str("code") == Some("DONE_REFUSED") && data.contains("PR_BODY") => {
            Some(Reach::DoneRefusedCard)
        }
        "start-held" => Some(Reach::RespawnLoop),
        "base-red" if ev.data.get("red").and_then(serde_json::Value::as_bool) == Some(true) => Some(Reach::BaseRed),
        "merged" => {
            let mut agents: Vec<&str> = (w.wrote.iter())
                .filter(|x| x.ev.kind == "spawn" && x.ev.issue == Some(n))
                .filter(|x| matches!(x.ev.str("role"), Some("rev" | "verify")))
                .filter_map(|x| x.ev.str("agent"))
                .collect();
            let all = agents.len();
            agents.sort_unstable();
            agents.dedup();
            (agents.len() < all).then_some(Reach::MergeAfterRetriedVerdict)
        }
        _ => None,
    };
    w.model.reached.extend(hit);
}

/// As a process exits: a drive or merge refused at a stale head.
pub fn on_exit(w: &mut World, me: usize) {
    let p = &w.procs[me];
    let refused = p.out.contains("REFUSED STALE_VERDICT") || p.out.contains("REFUSED STALE_SHA");
    if refused && matches!(p.args.first().map(String::as_str), Some("drive" | "merge" | "kick")) {
        w.model.reached.insert(Reach::StaleHeadRefused);
    }
}

/// `branch`'s PR head moved off `old`, which had a PASS.
pub fn moved(w: &mut World, branch: &str, old: &str) {
    let n: u64 = branch.trim_start_matches("issue-").parse().unwrap_or(0);
    let pass = |x: &crate::sched::Wrote| {
        x.ev.kind == "verdict"
            && x.ev.issue == Some(n)
            && x.ev.str("sha") == Some(old)
            && x.ev.str("verdict") == Some("PASS")
    };
    if w.wrote.iter().any(pass) {
        w.model.reached.insert(Reach::HeadMovedAfterPass);
    }
}

/// Each of `want` no run in `outs` reached, as a failure line.
pub fn unreached(outs: &[crate::Outcome], want: &[Reach]) -> Vec<String> {
    let seeds: Vec<u64> = outs.iter().map(|o| o.seed).collect();
    (want.iter())
        .filter(|r| !outs.iter().any(|o| o.reached.contains(*r)))
        .map(|r| format!("reach {}: never reached in seeds {seeds:?}", r.name()))
        .collect()
}

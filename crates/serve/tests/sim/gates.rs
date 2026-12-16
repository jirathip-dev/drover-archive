use crate::model::{Ev, Model, Script, FLEET};
use crate::scenario::{args, config, timers, T0};
use crate::sched::{Rng, World};

/// A gate that dies instead of answering, one scenario per seed (`world`).
pub const SCENARIOS: &[(u64, &str)] = &[
    (9591, "a rev lane exits before it writes a verdict"),
    (9592, "a rev lane hangs past its limit"),
    (9593, "a verdict file cut off mid-write"),
    (9594, "a verdict for an older head than the PR's"),
    (9595, "a verify lane dies after rev's PASS"),
    (9596, "CI turns red after the PASS, before the merge"),
    (9597, "drive dies between GitHub's merge call and the merged event"),
    (9598, "every reviewer FAILs: the limit of 3 refuses round 3"),
    (9599, "the impl pushes again right after the PASS, before the merge"),
    (
        9600,
        "the PR body never names the head: 3 refused dones are one owner card, no review",
    ),
    (9601, "staging's own CI is red under the PR's red check: base red"),
    (9602, "every impl lane fails to start: the respawn loop is held"),
    (
        9603,
        "the impl pushes right after the PASS while the owner merges: refused at a stale head",
    ),
];

/// Gate scenarios a real bug keeps from holding every law: each with the fix's issue and the hard state it aims at, excused in the PR tier until it unparks.
pub const PARKED: &[(u64, u64, crate::reach::Reach)] = &[(9602, 3014, crate::reach::Reach::RespawnLoop)];

const N: u64 = 959;

/// What an issue's head does once rev's PASS lands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AfterPass {
    CiRed,
    Push,
    PushThenMerge,
}

fn review(pass: bool) -> Script {
    Script::Review {
        secs: 300,
        pass,
        proof: true,
        heeds: true,
    }
}

fn fleet(seed: u64, issues: &[u64], flags: &[&str], rev: Vec<Script>) -> Model {
    let mut rng = Rng::new(seed);
    let mut m = Model::default();
    let s = m.sha();
    m.origin.insert("staging".into(), s);
    m.load = 1;
    m.ci_secs = Some(300);
    timers(&mut m, &mut rng, T0 + 1);
    let mut add = args(&["queue", FLEET, "add"]);
    add.extend(issues.iter().map(ToString::to_string));
    add.extend(args(flags));
    m.at(T0, Ev::Run(add));
    let push = Script::Push {
        secs: 600,
        green: true,
        ci: None,
    };
    m.scripts.insert("impl".into(), vec![push; 6]);
    m.scripts.insert("rev".into(), rev);
    m
}

/// Scenario `seed`'s fleet and fleet.toml.
pub fn world(seed: u64) -> (Model, String) {
    let one = |rev| fleet(seed, &[N], &[], rev);
    let then_pass = |first| vec![first, review(true)];
    let mut cfg = config(4, 3);
    let m = match seed {
        9591 => one(then_pass(Script::Die { secs: 120 })),
        9592 => one(then_pass(Script::Hang)),
        9593 => one(then_pass(Script::Bad {
            secs: 200,
            stale: false,
        })),
        9594 => one(then_pass(Script::Bad { secs: 200, stale: true })),
        9595 => {
            cfg += &format!("\n[fleet.{FLEET}.role.verify]\nharness = \"claude\"\nprofile = \"fleet-verify\"\n");
            let mut m = fleet(seed, &[N], &["--verify"], vec![review(true)]);
            m.scripts.insert("verify".into(), then_pass(Script::Die { secs: 120 }));
            m
        }
        9596 => {
            let mut m = one(vec![review(true)]);
            m.after_pass.push((N, AfterPass::CiRed));
            m
        }
        9597 => {
            let mut m = one(vec![review(true)]);
            m.crash_on_merge = true;
            m
        }
        9598 => one(vec![review(false); 6]),
        9599 => {
            let mut m = one(vec![review(true); 6]);
            m.after_pass.push((N, AfterPass::Push));
            m
        }
        9600 => {
            let mut m = one(vec![review(true)]);
            m.unanchored.push(N);
            m
        }
        9601 => {
            let mut m = one(vec![review(true)]);
            let base = m.origin["staging"].clone();
            m.ci.insert(base, Some(false));
            let red = Script::Push {
                secs: 600,
                green: false,
                ci: None,
            };
            m.scripts.insert("impl".into(), vec![red; 6]);
            m
        }
        9602 => {
            let mut m = one(vec![review(true)]);
            m.broken_starts.push(N);
            m
        }
        9603 => {
            let mut m = one(vec![review(true); 6]);
            m.after_pass.push((N, AfterPass::PushThenMerge));
            m
        }
        _ => panic!("no gate scenario for seed {seed}"),
    };
    (m, cfg)
}

/// After each append: the scenario's faults keyed to it, and a done-refused card that came with a review or twice.
pub fn on_append(w: &mut World) {
    let Some(ev) = w.wrote.last().map(|x| x.ev.clone()) else {
        return;
    };
    let n = ev.issue.unwrap_or(0);
    let data = serde_json::to_string(&ev.data).unwrap_or_default();
    if ev.kind == "needs-human" && ev.str("code") == Some("DONE_REFUSED") && data.contains("PR_BODY") {
        let reviewed = (w.wrote.iter()).any(|x| x.ev.kind == "pushed" && x.ev.issue == Some(n));
        let cards = (w.wrote.iter())
            .filter(|x| x.ev.kind == "needs-human" && x.ev.issue == Some(n))
            .count();
        if reviewed || cards > 1 {
            w.fail(format!(
                "#{n}: a review or a second card for a head no `turn done` passed"
            ));
        }
    }
    match ev.kind.as_str() {
        "verdict" if ev.str("verdict") == Some("PASS") => {
            let Some(at) = w.model.after_pass.iter().position(|(i, _)| *i == n) else {
                return;
            };
            let (_, fault) = w.model.after_pass.remove(at);
            let sha = ev.str("sha").unwrap_or_default().to_string();
            match fault {
                AfterPass::CiRed => drop(w.model.ci.insert(sha.clone(), Some(false))),
                AfterPass::Push => push(w, n),
                AfterPass::PushThenMerge => {
                    push(w, n);
                    let t = w.now + 60;
                    w.model.at(t, Ev::Run(args(&["merge", FLEET, &n.to_string()])));
                }
            }
            w.model.version += 1;
            w.log(&format!("model: after the PASS at {sha:.7}: {fault:?}"));
        }
        _ => {}
    }
}

fn push(w: &mut World, n: u64) {
    let branch = format!("issue-{n}");
    let sha = w.model.sha();
    let on = w.model.origin.get("staging").cloned().unwrap_or_default();
    w.model.base.insert(sha.clone(), on);
    w.model.origin.insert(branch.clone(), sha.clone());
    let Some(old) = (w.model.prs.get_mut(&branch)).map(|p| std::mem::replace(&mut p.head, sha.clone())) else {
        return;
    };
    let t = w.model.ci_start(&sha, w.now, None, &mut w.rng);
    w.model.at(t, Ev::Ci { sha, green: true });
    crate::reach::moved(w, &branch, &old);
}

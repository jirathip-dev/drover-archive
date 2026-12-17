use crate::model::{Ev, Model, Script, FLEET};
use crate::scenario::{args, timers, T0};
use crate::sched::Rng;

/// Seed 1 (issue 370, 2026-11-04 22:11:25): a reviewer's FAIL without Proof blocks, refused `NO_PROOF` while one kick runs pass after pass on its start's `Ctx.now`. The reviewer ignores the prompt; every reviewer after it writes the same FAIL within seconds (and adds the Proof once told). Before the fix the kick superseded each new reviewer at once: 25 supersedes stamped with one second.
pub const INCIDENT: u64 = 1;

/// Seed 1's fleet: issue 370 queued, its impl pushes, its first reviewer writes a FAIL without Proof and ignores the refusal; each reviewer after it writes the same FAIL 5 s in.
pub fn incident() -> (Model, (u64, u64)) {
    let mut rng = Rng::new(INCIDENT);
    let mut m = Model::default();
    let s = m.sha();
    m.origin.insert("staging".into(), s);
    timers(&mut m, &mut rng, T0 + 5);
    m.at(T0, Ev::Run(args(&["queue", FLEET, "add", "370"])));
    let first = Script::Review {
        secs: 60,
        pass: false,
        proof: false,
        heeds: false,
    };
    let again = Script::Review {
        secs: 5,
        pass: false,
        proof: false,
        heeds: true,
    };
    let mut rev = vec![first];
    rev.extend(std::iter::repeat_n(again, 40));
    m.scripts.insert("rev".into(), rev);
    let push = Script::Push {
        secs: 200,
        green: true,
        ci: None,
    };
    m.scripts.insert("impl".into(), vec![push; 6]);
    (m, (4, 3))
}

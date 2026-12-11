use super::rules::{binds_who, Who, RULES};
use crate::gate::{decide_verdict_refusal, shape, VERDICT_REFUSALS};

#[kani::proof]
fn hook_who_partition_laws() {
    let flags: [bool; 5] = kani::any();
    let [_orchestrator, reviewer, design, triage, local] = flags;

    assert!(binds_who(Who::All, flags));
    assert!(binds_who(Who::Deny, flags));

    let is_orch = binds_who(Who::Orchestrator, flags);
    let is_lane = binds_who(Who::Lanes, flags);
    assert!(is_orch ^ is_lane);

    assert_eq!(binds_who(Who::Reviewer, flags), reviewer);
    assert_eq!(binds_who(Who::Design, flags), design);
    assert_eq!(binds_who(Who::Triage, flags), triage);
    assert_eq!(binds_who(Who::Local, flags), local);
}

#[kani::proof]
fn hook_rules_wellformed_laws() {
    let r_idx: usize = kani::any();
    kani::assume(r_idx < RULES.len());
    if let Some(rule) = RULES.get(r_idx) {
        assert!(!rule.id.is_empty());
        assert!(!rule.reason.is_empty());
        assert!(!rule.blocks.is_empty());
    }
}

#[kani::proof]
#[kani::unwind(16)]
fn gate_verdict_refusal_laws() {
    for v_code in VERDICT_REFUSALS {
        assert!(!shape::of(v_code).is_empty());
    }

    let v_idx: usize = kani::any();
    kani::assume(v_idx < VERDICT_REFUSALS.len());
    if let Some(&v_code) = VERDICT_REFUSALS.get(v_idx) {
        let pass: bool = kani::any();
        let has_unfit: bool = kani::any();
        let has_reflow: bool = kani::any();
        let unfit_code = has_unfit.then_some(v_code);
        let decided = decide_verdict_refusal(pass, unfit_code, has_reflow);

        if !pass && has_unfit {
            assert_eq!(decided.map(str::as_ptr), Some(v_code.as_ptr()));
            assert_eq!(decided.map(str::len), Some(v_code.len()));
        } else if has_reflow {
            assert_eq!(decided.map(str::len), Some("PAPERWORK".len()));
            assert!(decided.is_some());
        } else {
            assert!(decided.is_none());
        }
    }
}

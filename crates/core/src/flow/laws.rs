use super::decide::{is_out, next_level, next_rung, on_try, LevelKind, Rung};
use super::table::{Action, Escalate};

fn any_escalate() -> Escalate {
    match kani::any::<u8>() % 3 {
        0 => Escalate::Ladder,
        1 => Escalate::Orchestrator,
        _ => Escalate::Owner,
    }
}

fn any_level() -> LevelKind {
    match kani::any::<u8>() % 3 {
        0 => LevelKind::Auto,
        1 => LevelKind::Orchestrator,
        _ => LevelKind::Owner,
    }
}

fn any_action() -> Action {
    match kani::any::<u8>() % 11 {
        0 => Action::Wait,
        1 => Action::Start,
        2 => Action::SpawnBuild,
        3 => Action::SpawnCheck,
        4 => Action::Respawn,
        5 => Action::RespawnCheck,
        6 => Action::Move,
        7 => Action::Update,
        8 => Action::Nudge,
        9 => Action::Merge,
        _ => Action::RaiseCard,
    }
}

#[kani::proof]
fn flow_state_transition_laws() {
    let act = any_action();
    let then0 = any_action();
    let then1 = any_action();
    let then = [then0, then1];
    let spent: u8 = kani::any();
    let picked = on_try(act, &then, spent);

    if spent == 0 {
        assert_eq!(picked, Some(act));
    } else if spent < 3 {
        assert!(picked.is_some());
    } else {
        assert!(picked.is_none());
    }

    let esc = any_escalate();
    let out = is_out(esc, spent, picked);
    if !picked.is_some_and(Action::starts) {
        if spent >= 3 || picked == Some(Action::RaiseCard) || (esc != Escalate::Ladder && spent >= 1) {
            assert!(out);
        }
    } else {
        assert!(!out);
    }

    let answered: bool = kani::any();
    let rung = next_rung(esc, answered);
    if esc == Escalate::Owner || answered {
        assert_eq!(rung, Rung::Owner);
    } else {
        assert_eq!(rung, Rung::Orchestrator);
    }

    let current = any_level();
    let has_at: bool = kani::any();
    let at: u64 = kani::any();
    let escalated_at = has_at.then_some(at);
    let now: u64 = kani::any();
    let escalate_minutes: u64 = kani::any();
    let exhausted: bool = kani::any();
    let next = next_level(current, esc, answered, escalated_at, (now, escalate_minutes), exhausted);

    assert!(next >= current);
    if current == LevelKind::Owner {
        assert_eq!(next, LevelKind::Owner);
    }
    if current == LevelKind::Orchestrator && has_at && now >= at.saturating_add(escalate_minutes.saturating_mul(60)) {
        assert_eq!(next, LevelKind::Owner);
    }
    if exhausted {
        assert!(next >= LevelKind::Orchestrator);
        if rung == Rung::Owner {
            assert_eq!(next, LevelKind::Owner);
        }
    }
}

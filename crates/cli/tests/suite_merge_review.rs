#[macro_use]
#[path = "common/mod.rs"]
mod common;
#[path = "batch.rs"]
mod batch;
#[path = "check_clean.rs"]
mod check_clean;
#[path = "ci_split.rs"]
mod ci_split;
#[path = "ci_stuck.rs"]
mod ci_stuck;
#[path = "ci_templates.rs"]
mod ci_templates;
#[path = "commit_status.rs"]
mod commit_status;
#[path = "design_orphan.rs"]
mod design_orphan;
#[path = "design_stage.rs"]
mod design_stage;
#[path = "done_close.rs"]
mod done_close;
#[path = "done_gate.rs"]
mod done_gate;
#[path = "gate_clock.rs"]
mod gate_clock;
#[path = "gate_unit.rs"]
mod gate_unit;
#[path = "land.rs"]
mod land;
#[path = "merge.rs"]
mod merge;
#[path = "narrow_refspec.rs"]
mod narrow_refspec;
#[path = "overlap.rs"]
mod overlap;
#[path = "playbooks.rs"]
mod playbooks;
#[path = "pr_snapshot.rs"]
mod pr_snapshot;
#[path = "proof.rs"]
mod proof;
#[path = "protection.rs"]
mod protection;
#[path = "remote_verdict.rs"]
mod remote_verdict;
#[path = "repro.rs"]
mod repro;
#[path = "repro_host.rs"]
mod repro_host;
#[path = "rev_no_verdict.rs"]
mod rev_no_verdict;
#[path = "rollout.rs"]
mod rollout;
#[path = "round_images.rs"]
mod round_images;
#[path = "stale_rev.rs"]
mod stale_rev;
#[path = "turn.rs"]
mod turn;
#[path = "verify_stage.rs"]
mod verify_stage;

use super::{beacon, designing, drive, git, kinds, spawned, state, turn_done, ONE};
use crate::common::*;
use std::path::Path;

const HARNESS_FILE: &str = "skills/system/run-workflow/SKILL.md";

fn write(w: &Path, f: &str, text: &str) {
    std::fs::create_dir_all(w.join(f).parent().unwrap()).unwrap();
    std::fs::write(w.join(f), text).unwrap();
}

fn push_design(w: &Path) -> String {
    write(w, "docs/design/meter/index.html", "<p>meter</p>\n");
    git(w, &["add", "docs"]);
    git(w, &["commit", "-qm", "design"]);
    git(w, &["push", "-q", "origin", "issue-12"]);
    git(w, &["rev-parse", "HEAD"])
}

#[test]
fn a_harness_written_untracked_file_never_holds_the_design_hand_off() {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (c, w, _sh, r) = designing(&tmpdir("design-harness-file"));
    write(&w, HARNESS_FILE, "# run-workflow\n");
    push_design(&w);
    turn_done(&c, &r, "design");
    let out = drive(&c, &r);
    assert_eq!(state(&c, 12), "design-review", "{out}");
    assert_eq!(kinds(&c, "design-review").len(), 1);
    assert_eq!(kinds(&c, "needs-decision").len(), 1);
    assert!(kinds(&c, "design-held").is_empty());
    let st = git(&w, &["status", "--porcelain", "--untracked-files=all"]);
    assert!(!st.contains("skills/"), "git never shows the harness file: {st}");
}

#[test]
fn a_design_hand_off_held_for_dirt_logs_it_once_shows_it_on_waiting_and_never_respawns() {
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut c, w, sh, r) = designing(&tmpdir("design-held-dirt"));
    let head = push_design(&w);
    write(&w, "notes.txt", "scratch\n");
    turn_done(&c, &r, "design");
    drive(&c, &r);
    beacon(&c, &sh, "design");
    c.now += 3600;
    drive(&c, &r);
    drive(&c, &r);
    assert_eq!(state(&c, 12), "design");
    let holds = kinds(&c, "design-held");
    assert_eq!(holds.len(), 1, "once per head");
    assert_eq!(holds[0].str("sha"), Some(head.as_str()));
    assert_eq!(holds[0].val("paths"), &serde_json::json!(["notes.txt"]));
    let (code, out) = run(&c, &r, &["waiting", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("design hand-off held: dirty notes.txt"), "{out}");
    assert!(!out.contains("respawning"), "{out}");
    assert_eq!(spawned(&c, "design"), 1, "never respawned for this head");
    assert!(kinds(&c, "respawn").is_empty() && kinds(&c, "needs-human").is_empty());
}

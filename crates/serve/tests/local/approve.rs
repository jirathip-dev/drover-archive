use super::{go, pass, pass_at, pipeline, started, steps, world, Host, World};
use crate::common::*;
use drover::config::Config;
use drover::pipelines::runs;
use std::process::Command;

fn leaked(w: &World) -> Vec<String> {
    let cfg = Config::load(&w.c.config).unwrap();
    let home = drover::pipelines::home(cfg.fleet("sendmeter").unwrap()).unwrap();
    let dirs = std::fs::read_dir(w.c.state.parent().unwrap()).unwrap().flatten();
    let mut left: Vec<String> = dirs
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("pipeline-sendmeter-"))
        .collect();
    let list = Command::new("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(&home)
        .output()
        .unwrap();
    let list = String::from_utf8(list.stdout).unwrap();
    left.extend(
        list.lines()
            .filter(|l| l.contains("pipeline-sendmeter-"))
            .map(String::from),
    );
    left
}

#[test]
fn an_approved_step_runs_in_the_working_tree_the_earlier_steps_left() {
    let w = world("pl-same-tree");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let toml = "on = [\"card\"]\n[[step]]\nname = \"a\"\n\
        run = \"mkdir -p out && echo made > out/x\"\nheavy = false\n\n\
        [[step]]\nname = \"b\"\nrun = \"cat out/x\"\nheavy = false\napprove = true\nsecrets = []\n";
    pipeline(&w, "publish", toml);
    let (id, code, out) = started(&w, &r, "publish");
    assert_eq!(code, 0, "{out}");
    assert_eq!(steps(&w, id)[1].1, "waiting-approval", "{out}");
    let cfg = Config::load(&w.c.config).unwrap();
    drover::card::settle(&w.c, &cfg, &r, "r1", true, None).unwrap();
    let approve = ["pipeline", "approve", "sendmeter", &id.to_string(), "b"];
    assert_eq!(run(&w.c, &r, &approve).0, 0);
    let (code, out) = go(&w, &r, id);
    let log = std::fs::read_to_string(&runs::steps(&w.c, id).unwrap()[1].log_path).unwrap();
    assert_eq!(code, 0, "{out}\n{log}");
    assert_eq!(steps(&w, id)[1].1, "success", "{log}");
    assert!(log.contains("made"), "{log}");
    assert_eq!(leaked(&w), Vec::<String>::new(), "a finished run drops its checkout");
}

#[test]
fn a_denied_or_expired_approval_drops_the_waiting_checkout() {
    let w = world("pl-wait-drop");
    let fake = Fake::default();
    let r = Host::new(&fake);
    let toml = "on = [\"card\"]\n[[step]]\nname = \"a\"\n\
        run = \"mkdir -p out && echo made > out/x\"\nheavy = false\n\n\
        [[step]]\nname = \"b\"\nrun = \"cat out/x\"\nheavy = false\napprove = true\nsecrets = []\n";
    pipeline(&w, "publish", toml);
    let (id, code, out) = started(&w, &r, "publish");
    assert_eq!(code, 0, "{out}");
    let cfg = Config::load(&w.c.config).unwrap();
    drover::card::settle(&w.c, &cfg, &r, "r1", false, None).unwrap();
    let out = pass(&w, &r);
    assert!(out.contains("cancelled: the owner denied its run card (r1)"), "{out}");
    assert_eq!(leaked(&w), Vec::<String>::new(), "denied");

    assert_eq!(run(&w.c, &r, &["pipeline", "rerun", "sendmeter", &id.to_string()]).0, 0);
    go(&w, &r, id);
    assert_eq!(runs::get(&w.c, id).unwrap().unwrap().state, "waiting-approval");
    let mut later = w.c.clone();
    later.now += drover::card::TTL + 1;
    let out = pass_at(&later, &r);
    assert!(out.contains("cancelled: its run card expired"), "{out}");
    assert_eq!(leaked(&w), Vec::<String>::new(), "expired");
}

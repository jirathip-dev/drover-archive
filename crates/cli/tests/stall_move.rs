use crate::common;
use common::*;
use drover::config::Config;
use drover::events::{append, read, Event};
use drover::hosts::place;
use serde_json::json;

const NOW: u64 = 1_000_000;
const SSH: &str = "ssh -oBatchMode=yes -oConnectTimeout=10 -oControlMaster=auto -oControlPath=/tmp/drover-ssh-%C -oControlPersist=10m bazzite -- ";
const WT: &str = "/home/me/.local/share/drover/work/sendmeter/issue-12";
const IMPL: &str = "sendmeter-impl-12";

fn config(extra: &str) -> String {
    let base = CONFIG.replace("harness  =  \"claude\"", "harness = \"claude\"");
    format!("{base}\n[hosts.host_a]\ntags = [\"fast\"]\n\n[hosts.bazzite]\nmachine = \"bazzite\"\n{extra}")
}

fn setup(name: &str, extra: &str, bazzite_up: bool, seen: u64) -> drover::Ctx {
    let c = ctx(&tmpdir(name), &config(extra));
    let st = c.state.parent().unwrap();
    std::fs::create_dir_all(st).unwrap();
    let cache = json!({
        "host_a": {"tags": ["os:macos", "arch:arm64", "xcode"], "home": "/Users/me", "probed": NOW, "seen": NOW, "up": true},
        "bazzite": {"tags": ["os:linux", "arch:x86_64", "docker"], "home": "/home/me", "probed": NOW,
                    "seen": NOW - seen, "up": bazzite_up, "idle": 97.0, "mem": 12.0, "disk": 200.0},
    });
    std::fs::write(st.join("hosts.json"), cache.to_string()).unwrap();
    c
}

thread_local!(static LOAD: std::cell::Cell<(u32, u32)> = const { std::cell::Cell::new((100, 100)) });

fn fake(host_a: u32, remote: u32) -> Fake {
    LOAD.with(|l| l.set((host_a, remote)));
    Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .idle(host_a)
        .reply(
            &format!("{SSH}'/opt/drover/bin/drover' 'profiles' 'sync' '--profile'"),
            "",
        )
}

fn two<'a>(f: &'a Fake, bazzite: &'a FakeShed) -> OverSsh<'a> {
    common::fake_shed::remote(bazzite, "bazzite", f64::from(LOAD.with(std::cell::Cell::get).1));
    OverSsh {
        f,
        hosts: vec![("bazzite", bazzite)],
    }
}

fn ev(c: &drover::Ctx, ts: u64, issue: u64, kind: &str, d: serde_json::Value) {
    append(&c.state, &Event::new(ts, "sendmeter", Some(issue), kind, d)).unwrap();
}

fn remote_spawn(c: &drover::Ctx, ts: u64) {
    let d = json!({"role": "impl", "agent": IMPL, "harness": "claude", "pane": IMPL, "workspace": "",
                   "worktree": WT, "branch": "issue-12", "host": "bazzite", "machine": "bazzite"});
    ev(c, ts, 12, "spawn", d);
}

fn placed(c: &drover::Ctx, r: &Fake, issue: u64, role: &str, force: Option<&str>) -> Result<String, String> {
    let cfg = Config::load(&c.config).unwrap();
    let events = read(&c.state).unwrap();
    let (host_a, bazzite) = (FakeShed::new(), FakeShed::new());
    common::framed(c, "bazzite", f64::from(LOAD.with(std::cell::Cell::get).1));
    host_a.lock().stats = common::fake_shed::load(f64::from(LOAD.with(std::cell::Cell::get).0));
    match place(
        c,
        &cfg,
        &host_a.on(&two(r, &bazzite)),
        &events,
        ("sendmeter", issue, role),
        (force, &|_| None),
    ) {
        Ok(p) => {
            let p = p.unwrap();
            p.refusal
                .map_or(Ok(p.name), |(code, why)| Err(format!("{code}: {why}")))
        }
        Err(e) => Err(format!("{e:#}")),
    }
}

fn busy_wt(f: Fake, status: &str, ahead: &str) -> Fake {
    f.reply(&format!("{SSH}'sh' '-c' 'test -e"), "")
        .reply(
            &format!("{SSH}'git' '--no-replace-objects' '-C' '{WT}' 'status'"),
            status,
        )
        .reply(
            &format!("{SSH}'git' '--no-replace-objects' '-C' '{WT}' 'rev-list'"),
            ahead,
        )
}

#[test]
fn a_busy_last_host_whose_worktree_holds_only_untracked_scratch_yields_to_a_free_host() {
    let c = setup("hosts-scratch-983", "", true, 0);
    remote_spawn(&c, NOW - 60);
    let scratch = busy_wt(fake(70, 0), "?? body.md\n?? notes.txt\n", "0\n");
    let bazzite = FakeShed::new();
    let ssh = two(&scratch, &bazzite);
    let on = drover::hosts::On::new(&ssh, Some("bazzite"));
    assert!(
        !drover::hosts::unsaved(&on, std::path::Path::new(WT)),
        "scratch never pins"
    );
    assert_eq!(placed(&c, &scratch, 12, "impl", None).as_deref(), Ok("host_a"));
    let tracked = busy_wt(fake(70, 0), " M src/lib.rs\n?? body.md\n", "0\n");
    let e = placed(&c, &tracked, 12, "impl", None).unwrap_err();
    assert!(
        e.starts_with("HOST_BUSY: bazzite") && e.ends_with("; stays on bazzite: its worktree there has unpushed work"),
        "{e}"
    );
}

fn load_wait(c: &drover::Ctx) {
    remote_spawn(c, NOW - 5 * 3600);
    ev(
        c,
        NOW - 3 * 3600,
        12,
        "verdict",
        json!({"verdict": "FAIL", "sha": "92aa67b", "form": true}),
    );
    for t in [NOW - 2 * 3600 - 60, NOW - 3600] {
        let why = "HOST_BUSY: bazzite: load/cpu 4.00 > 2.5; stays on bazzite: its worktree there has unpushed work";
        let d = json!({"step": "respawn", "cmd": "drover spawn sendmeter 12 impl", "result": format!("REFUSED {why}"), "code": "HOST_BUSY"});
        ev(c, t, 12, "driven", d);
    }
}

fn slo_pass(c: &drover::Ctx, r: &Fake) {
    let cfg = Config::load(&c.config).unwrap();
    let (host_a, bazzite) = (FakeShed::new(), FakeShed::new());
    host_a.lock().stats = common::fake_shed::load(f64::from(LOAD.with(std::cell::Cell::get).0));
    let ssh = two(r, &bazzite);
    let on = host_a.on(&ssh);
    look(c, &on);
    drover::slo::pass(c, &cfg, &on, &mut vec![], &["sendmeter"]).unwrap();
}

#[test]
fn a_fix_spawn_held_on_its_busy_pinned_host_past_the_stall_window_moves_with_its_wip_saved() {
    let c = setup("hosts-stall-move-1025", "", true, 0);
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    load_wait(&c);
    let busy = || busy_wt(fake(70, 0), "", "1\n");
    let e = placed(&c, &busy(), 12, "impl", None).unwrap_err();
    assert!(e.starts_with("HOST_BUSY: bazzite"), "pinned before the pass: {e}");
    slo_pass(&c, &busy());
    let moved = read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .rfind(|e| e.kind == "stall-move");
    let moved = moved.expect("a stall-move event");
    assert_eq!(
        (moved.issue, moved.str("from"), moved.str("by")),
        (Some(12), Some("bazzite"), Some("drover"))
    );
    assert!(moved.str("reason").unwrap().contains("HOST_BUSY"), "{moved:?}");
    let r = busy()
        .once("git -C /tmp/does-not-matter/sendmeter rev-parse --verify", 1, "")
        .reply("gh issue view 12", r#"{"title":"Fix the meter","body":"AC: it works"}"#)
        .reply(&format!("{SSH}'git'"), "")
        .reply("git ", "");
    let (sh, bazzite) = (FakeShed::attached(&c), FakeShed::new());
    let (code, out) = run(
        &c,
        &two(&r, &bazzite),
        &["spawn", "sendmeter", "12", "impl", "--supersede"],
    );
    let calls = r.calls.borrow().clone();
    assert_eq!(code, 0, "{out} {calls:?}");
    assert!(sh.has(IMPL), "{:?}", sh.methods());
    let push = calls
        .iter()
        .position(|l| l.starts_with(&format!("{SSH}'git' '--no-replace-objects' '-C' '{WT}' 'push'")));
    let add = calls
        .iter()
        .position(|l| l.starts_with("git -C") && l.contains(" worktree add "));
    assert!(
        push.is_some() && push < add,
        "wip saved before the new worktree: {calls:?}"
    );
    let e = read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .rfind(|e| e.kind == "spawn")
        .unwrap();
    assert_eq!(e.str("host"), Some("host_a"));
}

#[test]
fn a_load_wait_past_the_stall_window_with_no_free_host_is_a_stuck_card_never_the_busy_host() {
    let c = setup("hosts-stall-nofree", "", true, 0);
    load_wait(&c);
    let busy = || busy_wt(fake(0, 0), "", "1\n");
    slo_pass(&c, &busy());
    let e = placed(&c, &busy(), 12, "impl", None).unwrap_err();
    assert!(e.starts_with("HOST_BUSY: host_a"), "never back on the busy host: {e}");
    slo_pass(
        &drover::Ctx {
            now: NOW + 301,
            ..c.clone()
        },
        &busy(),
    );
    let ev = read(&c.state).unwrap();
    let stuck = drover::slo::open_stuck(&ev);
    let mine = stuck
        .get("sendmeter")
        .into_iter()
        .flatten()
        .find(|e| e.issue == Some(12));
    let mine = mine.unwrap_or_else(|| panic!("a stuck card for #12: {stuck:?}"));
    assert!(mine.str("reason").unwrap().contains("bazzite"), "{mine:?}");
}

#[test]
fn a_stall_move_from_the_only_host_still_places_there() {
    let cfg_text = format!(
        "{}\n[hosts.mini]\ntags = [\"dev\"]\n",
        CONFIG.replace(
            "integration = \"staging\"   # never main",
            "integration = \"staging\"\nneeds = [\"dev\"]",
        )
    );
    let c = ctx(&tmpdir("hosts-stall-move-only-2776"), &cfg_text);
    let st = c.state.parent().unwrap();
    std::fs::create_dir_all(st).unwrap();
    let cache = json!({
        "mini": {"tags": ["os:macos", "arch:arm64"], "home": "/Users/me", "probed": NOW, "seen": NOW, "up": true},
    });
    std::fs::write(st.join("hosts.json"), cache.to_string()).unwrap();
    ev(
        &c,
        NOW - 3 * 3600,
        12,
        "spawn",
        json!({"role": "impl", "agent": IMPL, "harness": "claude", "pane": IMPL, "workspace": "",
               "worktree": "/tmp/does-not-matter/wt", "branch": "issue-12", "host": "mini"}),
    );
    ev(
        &c,
        NOW - 3600,
        12,
        "stall-move",
        json!({"role": "impl", "step": "impl@0", "from": "mini", "reason": "#12 impl waited 2h+ on mini's load (HOST_BUSY)", "by": "drover"}),
    );
    let sh = FakeShed::attached(&c);
    let r = Fake::default().reply("which shed", "/opt/shed/bin/shed\n").idle(80);
    for args in [
        &["spawn", "sendmeter", "12", "impl", "--dry-run", "--json"][..],
        &["spawn", "sendmeter", "12", "impl", "--update", "--dry-run", "--json"][..],
    ] {
        let (code, out) = run(&c, &r, args);
        assert_eq!(code, 0, "{args:?}: {out}");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["host"], "mini", "{args:?}: {out}");
    }
    let cfg = Config::load(&c.config).unwrap();
    let events = read(&c.state).unwrap();
    sh.lock().stats = common::fake_shed::load(0.0);
    let busy = Fake::default().idle(0);
    let p = place(
        &c,
        &cfg,
        &sh.on(&busy),
        &events,
        ("sendmeter", 12, "impl"),
        (None, &|_| None),
    )
    .unwrap()
    .unwrap();
    assert_eq!(p.name, "mini");
    let (code, why) = p.refusal.expect("HOST_BUSY still applies on the only host");
    assert_eq!(code, "HOST_BUSY", "{why}");
    sh.lock().stats = common::fake_shed::load(80.0);
    let full = place(
        &c,
        &cfg,
        &sh.on(&r),
        &events,
        ("sendmeter", 12, "impl"),
        (None, &|h| Some(("HOST_FULL", format!("waiting for a slot on {h}")))),
    )
    .map(|p| p.map(|p| p.name))
    .unwrap_err();
    assert!(format!("{full:#}").contains("HOST_FULL"), "{full:#}");
}

#[test]
fn a_stall_move_avoids_a_host_only_when_another_enabled_fitting_host_exists() {
    let main = setup("hosts-stall-move-main-2776", "", true, 0);
    ev(
        &main,
        NOW - 3 * 3600,
        12,
        "spawn",
        json!({"role": "impl", "agent": IMPL, "harness": "claude", "pane": IMPL, "workspace": "",
               "worktree": "/tmp/does-not-matter/wt", "branch": "issue-12", "host": "host_a"}),
    );
    ev(
        &main,
        NOW - 3600,
        12,
        "stall-move",
        json!({"role": "impl", "step": "impl@0", "from": "host_a", "reason": "#12 impl waited 2h+ on host_a's load (HOST_BUSY)", "by": "drover"}),
    );
    assert_eq!(placed(&main, &fake(80, 80), 12, "impl", None).as_deref(), Ok("host_a"));

    let only_fit = setup("hosts-stall-move-only-fit-2776", "", true, 0);
    assert_eq!(
        run(
            &only_fit,
            &Fake::default(),
            &["queue", "sendmeter", "add", "12", "--needs", "docker"]
        )
        .0,
        0
    );
    remote_spawn(&only_fit, NOW - 3 * 3600);
    ev(
        &only_fit,
        NOW - 3600,
        12,
        "stall-move",
        json!({"role": "impl", "step": "impl@0", "from": "bazzite", "reason": "#12 impl waited 2h+ on bazzite's load (HOST_BUSY)", "by": "drover"}),
    );
    assert_eq!(
        placed(&only_fit, &fake(80, 80), 12, "impl", None).as_deref(),
        Ok("bazzite")
    );
    let busy = placed(&only_fit, &fake(80, 0), 12, "impl", None).unwrap_err();
    assert!(busy.starts_with("HOST_BUSY: bazzite"), "{busy}");

    let only_enabled = setup("hosts-stall-move-only-enabled-2776", "", true, 0);
    let text = std::fs::read_to_string(&only_enabled.config)
        .unwrap()
        .replace("tags = [\"fast\"]", "tags = [\"fast\"]\nenabled = false");
    std::fs::write(&only_enabled.config, text).unwrap();
    remote_spawn(&only_enabled, NOW - 3 * 3600);
    ev(
        &only_enabled,
        NOW - 3600,
        12,
        "stall-move",
        json!({"role": "impl", "step": "impl@0", "from": "bazzite", "reason": "#12 impl waited 2h+ on bazzite's load (HOST_BUSY)", "by": "drover"}),
    );
    assert_eq!(
        placed(&only_enabled, &fake(80, 80), 12, "impl", None).as_deref(),
        Ok("bazzite")
    );
}

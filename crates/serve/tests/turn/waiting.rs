use crate::common::*;
use drover::events::{append, fold, read, Event};
use serde_json::json;

const LANE: &str = "sendmeter-impl-12";
const DAY: u64 = 24 * 3600;

fn ev(c: &drover::Ctx, issue: u64, kind: &str, d: serde_json::Value) {
    append(&c.state, &Event::new(10, "sendmeter", Some(issue), kind, d)).unwrap();
}

fn at(c: &drover::Ctx, secs: u64) -> drover::Ctx {
    drover::Ctx {
        now: c.now + secs,
        ..c.clone()
    }
}

fn fake(extra: &[(&str, &str)]) -> Fake {
    let mut r = Fake::default()
        .reply("which shed", "/opt/shed/bin/shed\n")
        .reply("sysctl -n kern.memorystatus_vm_pressure_level", "1\n")
        .reply("sysctl -n vm.loadavg", "{ 1.50 1.20 1.00 }\n")
        .reply("sysctl -n hw.ncpu", "10\n")
        .reply("vm_stat", "Pages free: 1.\nSwapouts:                     100.\n")
        .reply("gh issue view 12", r#"{"title":"t","body":"b"}"#);
    for (prefix, out) in extra {
        r = r.reply(prefix, out);
    }
    r.reply("git -C", "")
}

fn lane(name: &str) -> (drover::Ctx, FakeShed) {
    lane_in(name, &|_| String::new())
}

fn lane_in(name: &str, extra: &dyn Fn(&std::path::Path) -> String) -> (drover::Ctx, FakeShed) {
    set_env("DROVER_LANE", "sendmeter:12:impl");
    let dir = tmpdir(name);
    let c = ctx(&dir, &format!("{CONFIG}{}", extra(&dir)));
    let sh = FakeShed::new();
    sh.attach(&c);
    let wt = c.worktrees.join("sendmeter/issue-12");
    std::fs::create_dir_all(&wt).unwrap();
    let d = json!({"role": "impl", "agent": LANE, "pane": LANE, "worktree": wt, "branch": "issue-12",
        "runtime": "shed"});
    ev(&c, 12, "spawn", d);
    sh.lane(LANE, "idle", &wt.to_string_lossy());
    (c, sh)
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    let all = read(&c.state).unwrap().to_vec();
    all.into_iter().filter(|e| e.kind == kind).collect()
}

fn state(c: &drover::Ctx) -> String {
    fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), 12)]
        .state
        .clone()
}

fn drive(c: &drover::Ctx, r: &Fake) -> String {
    let (code, out) = passes(c, r);
    assert_eq!(code, 0, "{out}");
    out
}

fn wait(c: &drover::Ctx, r: &Fake, on: &str) {
    let (code, out) = run(c, r, &["turn", "waiting", "--on", on, "--why", "its fix lands first"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("recorded sendmeter#12 turn-end: waiting"), "{out}");
}

fn told(sh: &FakeShed, on: &str) -> usize {
    let line = format!("continue: {on} cleared");
    sh.sent(LANE).iter().filter(|t| t.starts_with(&line)).count()
}

fn no_card(c: &drover::Ctx) {
    assert!(kinds(c, "needs-human").is_empty() && kinds(c, "ask").is_empty());
    assert_eq!(state(c), "impl");
}

#[test]
fn waiting_takes_the_three_target_kinds_and_refuses_any_other() {
    let (c, _sh) = lane("wait-verb");
    let r = fake(&[]);
    for on in [
        "#7",
        "berth#7",
        "jirathip-dev/berth#7",
        "release:jirathip-dev/gatekeeper@v0.9.1",
        "ci",
    ] {
        wait(&c, &r, on);
    }
    let ends = kinds(&c, "turn-end");
    let got: Vec<_> = ends
        .iter()
        .map(|e| (e.str("state").unwrap(), e.str("on").unwrap()))
        .collect();
    assert_eq!(got.len(), 5);
    assert!(got.iter().all(|(s, _)| *s == "waiting"));
    assert_eq!(got[3].1, "release:jirathip-dev/gatekeeper@v0.9.1");
    for bad in ["7", "release:gatekeeper", "release:a/b@", "the ci", "#x"] {
        let (code, out) = run(&c, &r, &["turn", "waiting", "--on", bad, "--why", "w"]);
        assert_eq!(code, 3, "{bad}: {out}");
        assert!(out.contains("REFUSED BAD_VALUE"), "{out}");
    }
    let (code, _) = run(&c, &r, &["turn", "waiting", "--why", "no target"]);
    assert_eq!(code, 2);
    assert_eq!(kinds(&c, "turn-end").len(), 5);
}

#[test]
fn a_waiting_lane_shows_its_target_raises_no_card_and_is_not_stalled() {
    let (c, sh) = lane("wait-quiet");
    let r = fake(&[]);
    wait(&c, &r, "#7");
    let (_, w) = run(&at(&c, 600), &r, &["waiting", "sendmeter"]);
    let line = "the lane waits on a target that clears by itself: released when it clears: #7";
    assert!(w.contains(line), "{w}");
    assert!(w.contains("(10m)"), "{w}");
    for t in [600, 3600, 4 * 3600] {
        drive(&at(&c, t), &r);
        let (code, out) = run(&at(&c, t), &r, &["check"]);
        assert_eq!(code, 0, "{out}");
    }
    no_card(&c);
    assert!(
        kinds(&c, "stall").is_empty() && kinds(&c, "respawn").is_empty(),
        "{:?} {:?}",
        kinds(&c, "stall"),
        kinds(&c, "respawn")
    );
    assert!(sh.sent(LANE).is_empty(), "{:?}", sh.methods());
}

#[test]
fn an_issue_merged_in_its_fleet_clears_the_wait_once() {
    let (c, sh) = lane("wait-merged");
    let r = fake(&[]);
    wait(&c, &r, "#7");
    drive(&c, &r);
    assert_eq!(told(&sh, "#7"), 0);
    ev(&c, 7, "merged", json!({"pr": 70}));
    let out = drive(&at(&c, 60), &r);
    assert!(out.contains("sendmeter #12 wait cleared: #7"), "{out}");
    assert_eq!(told(&sh, "#7"), 1, "{:?}", sh.methods());
    let cleared = kinds(&c, "wait-cleared");
    assert_eq!((cleared.len(), cleared[0].str("on")), (1, Some("#7")));
    drive(&at(&c, 600), &r);
    let (_, w) = run(&at(&c, 600), &r, &["waiting", "sendmeter"]);
    let line = "the lane ended its turn with no report";
    assert!(w.contains(line), "{w}");
    assert_eq!((told(&sh, "#7"), kinds(&c, "wait-cleared").len()), (1, 1));
    no_card(&c);
}

#[test]
fn an_issue_closed_on_github_clears_the_wait_with_one_read_a_pass() {
    let (c, sh) = lane("wait-closed");
    wait(&c, &fake(&[]), "jirathip-dev/berth#7");
    let open = fake(&[(
        "gh issue view 7 -R jirathip-dev/berth --json state",
        r#"{"state":"OPEN"}"#,
    )]);
    drive(&c, &open);
    assert_eq!(open.count("gh issue view 7 "), 1);
    assert_eq!(told(&sh, "jirathip-dev/berth#7"), 0);
    let closed = fake(&[(
        "gh issue view 7 -R jirathip-dev/berth --json state",
        r#"{"state":"CLOSED"}"#,
    )]);
    drive(&at(&c, 60), &closed);
    assert_eq!(told(&sh, "jirathip-dev/berth#7"), 1, "{:?}", sh.methods());
    assert_eq!(kinds(&c, "wait-cleared").len(), 1);
    no_card(&c);
}

const TAGS: &str = "git ls-remote --tags";

fn tags(names: &[&str]) -> String {
    let sha = "a".repeat(40);
    let refs = names
        .iter()
        .map(|n| format!("{sha}\trefs/tags/{n}\n{sha}\trefs/tags/{n}^{{}}\n"));
    refs.collect()
}

fn no_gh(r: &Fake) {
    assert!(!r.called("gh release"), "a tag read needs no gh");
}

#[test]
fn a_v_tag_with_no_release_object_clears_a_release_wait() {
    let (c, sh) = lane("wait-release-v");
    let on = "release:jirathip-dev/farrier@0.1.0";
    wait(&c, &fake(&[]), on);
    let early = tags(&["v0.0.9", "0.1.0-rc1", "v0.1.0-rc1", "10.1.0", "v10.1.0"]);
    let before = fake(&[(TAGS, &early)]);
    drive(&c, &before);
    assert!(before.called(TAGS), "{:?}", sh.methods());
    no_gh(&before);
    assert_eq!(told(&sh, on), 0);
    let shipped = fake(&[(TAGS, &tags(&["v0.0.9", "v0.1.0"]))]);
    let out = drive(&at(&c, 60), &shipped);
    no_gh(&shipped);
    assert!(out.contains(&format!("sendmeter #12 wait cleared: {on}")), "{out}");
    assert_eq!(told(&sh, on), 1, "{:?}", sh.methods());
    assert_eq!(kinds(&c, "wait-cleared")[0].str("on"), Some(on));
    assert!(kinds(&c, "wait-check-failed").is_empty());
    no_card(&c);
}

#[test]
fn a_release_wait_clears_on_the_tag_with_or_without_its_v() {
    let cases = [("v0.1.0", "0.1.0"), ("0.1.0", "0.1.0"), ("v0.9.1", "v0.9.1")];
    for (i, (version, tag)) in cases.into_iter().enumerate() {
        let (c, sh) = lane(&format!("wait-release-{i}"));
        let on = format!("release:jirathip-dev/gatekeeper@{version}");
        wait(&c, &fake(&[]), &on);
        let r = fake(&[(TAGS, &tags(&[tag]))]);
        drive(&c, &r);
        no_gh(&r);
        assert_eq!(told(&sh, &on), 1, "{on} on tag {tag}: {:?}", sh.methods());
        assert_eq!(kinds(&c, "wait-cleared").len(), 1);
    }
}

#[test]
fn a_missing_tag_does_not_clear_a_release_wait() {
    let (c, sh) = lane("wait-release-missing");
    let on = "release:jirathip-dev/farrier@0.1.1";
    wait(&c, &fake(&[]), on);
    let r = fake(&[(TAGS, &tags(&["v0.1.0", "0.1.1-rc1", "10.1.1"]))]);
    drive(&c, &r);
    drive(&at(&c, 600), &r);
    assert!(r.called(TAGS));
    assert_eq!(told(&sh, on), 0);
    assert!(kinds(&c, "wait-cleared").is_empty());
    assert!(kinds(&c, "wait-check-failed").is_empty());
    no_card(&c);
}

#[test]
fn a_failed_tag_lookup_is_logged_once_per_target() {
    let (c, sh) = lane("wait-release-failed");
    let on = "release:jirathip-dev/farrier@0.1.0";
    wait(&c, &fake(&[]), on);
    let down = fake(&[]).once_err(TAGS, 128, "fatal: unable to access");
    let out = drive(&c, &down);
    assert!(down.called(TAGS));
    assert!(out.contains(&format!("sendmeter #12 wait check failed: {on}")), "{out}");
    let again = fake(&[]).once_err(TAGS, 128, "fatal: unable to access");
    let out = drive(&at(&c, 60), &again);
    assert!(again.called(TAGS));
    assert!(!out.contains("wait check failed"), "{out}");
    let failed = kinds(&c, "wait-check-failed");
    assert_eq!(failed.len(), 1, "once per target");
    assert_eq!(failed[0].str("on"), Some(on));
    assert!(
        failed[0].str("error").unwrap().contains("unable to access"),
        "{failed:?}"
    );
    assert_eq!(told(&sh, on), 0);
    no_card(&c);
}

fn pr(status: &str) -> String {
    let check = json!({"__typename": "CheckRun", "name": "ci", "status": status});
    json!({"number": 100, "state": "OPEN", "baseRefName": "staging", "headRefOid": "a".repeat(40),
        "statusCheckRollup": [check], "body": "## For humans\n\nx"})
    .to_string()
}

#[test]
fn a_check_run_picked_up_by_a_runner_clears_a_ci_wait() {
    let (c, sh) = lane("wait-ci");
    let head = "a".repeat(40);
    let queued = fake(&[("gh pr view issue-12", &pr("QUEUED")), ("git rev-parse HEAD", &head)]);
    wait(&c, &queued, "ci");
    assert_eq!(kinds(&c, "turn-end")[0].str("head"), Some(head.as_str()));
    drive(&at(&c, 300), &queued);
    drive(&at(&c, 600), &queued);
    assert_eq!(told(&sh, "ci"), 0, "{:?}", sh.methods());
    no_card(&c);
    assert!(kinds(&c, "pushed").is_empty(), "no review while waiting");
    let running = fake(&[("gh pr view issue-12", &pr("IN_PROGRESS"))]);
    drive(&at(&c, 1200), &running);
    assert_eq!(told(&sh, "ci"), 1, "{:?}", sh.methods());
    assert_eq!(kinds(&c, "wait-cleared").len(), 1);
}

#[test]
fn a_wait_past_wait_max_hours_is_one_owner_card_naming_the_target() {
    let (c, sh) = lane("wait-max");
    let r = fake(&[]);
    wait(&c, &r, "#7");
    drive(&at(&c, DAY - 60), &r);
    no_card(&c);
    let out = drive(&at(&c, DAY + 1), &r);
    assert!(
        out.contains("needs-human: lane blocked: waiting on #7 past 24h"),
        "{out}"
    );
    drive(&at(&c, DAY + 3600), &r);
    let cards = kinds(&c, "needs-human");
    assert_eq!(cards.len(), 1, "once per wait");
    assert!(cards[0].str("reason").unwrap().contains("#7"));
    assert_eq!(sh.sent(LANE), Vec::<String>::new());
}

#[test]
fn a_hibernated_lanes_cleared_wait_lands_before_it_is_logged_then_the_stall_ladder_drives_it() {
    const STALL: u64 = 30 * 60;
    let (c, sh) = lane("wait-asleep");
    let wt = c.worktrees.join("sendmeter/issue-12");
    sh.lane(LANE, "hibernated", &wt.to_string_lossy());
    let r = fake(&[]);
    wait(&c, &r, "#7");
    ev(&c, 7, "merged", json!({"pr": 70}));
    sh.lock().stats = crate::common::fake_shed::load(5.0);
    drive(&at(&c, 60), &r);
    assert_eq!(
        told(&sh, "#7"),
        0,
        "held while the host has no room: {:?}",
        sh.methods()
    );
    assert!(kinds(&c, "wait-cleared").is_empty(), "logged only once it lands");
    sh.lock().stats = crate::common::fake_shed::load(80.0);
    sh.wait_ends(LANE, "timeout");
    drive(&at(&c, 120), &r);
    assert!(told(&sh, "#7") > 0, "{:?}", sh.methods());
    assert!(kinds(&c, "wait-cleared").is_empty(), "typed but never picked up");
    sh.lock().waits.remove(LANE);
    drive(&at(&c, 180), &r);
    assert_eq!(kinds(&c, "wait-cleared").len(), 1, "{:?}", sh.methods());
    let nudged = || {
        let row = |e: &Event| e.str("action") == Some("nudge") && e.str("outcome") == Some("done");
        let tried = kinds(&c, "row-tried").iter().filter(|e| row(e)).count();
        kinds(&c, "stall-nudged").len().max(tried)
    };
    drive(&at(&c, 180 + STALL - 300), &r);
    assert_eq!(nudged(), 0);
    let out = drive(&at(&c, 180 + STALL), &r);
    assert_eq!(nudged(), 1, "{out}");
    let (_, w) = run(&at(&c, 180 + STALL + 60), &r, &["waiting", "sendmeter"]);
    assert!(!w.contains("nothing drives this"), "{w}");
    let out = drive(&at(&c, 180 + 2 * STALL + 60), &r);
    let rs = kinds(&c, "respawn");
    assert_eq!(rs.len(), 1, "{out}");
    let why = rs[0].str("why").unwrap_or_default();
    assert!(
        ["stalled after its nudge", "the lane ended its turn with no report"].contains(&why),
        "{why}"
    );
    assert!(kinds(&c, "needs-human").is_empty());
}

const GATEKEEPER: &str = "release:jirathip-dev/gatekeeper@1.13.0";

fn gatekeeper_fleet(dir: &std::path::Path, mirror: &str) -> String {
    format!(
        "\n[fleet.gatekeeper]\nrepo = \"jirathip-dev/gatekeeper\"\nlocal = \"{}\"\nintegration = \"staging\"\n\
         tracker = \"local\"\nissue_start = 100\nforge = \"local\"\nforge_path = \"{}\"\nlocal_check = \"./check.sh\"\n{mirror}",
        dir.join("gatekeeper").display(),
        dir.join("forge/gatekeeper.git").display()
    )
}

const PUBLISHING: &str =
    "[[fleet.gatekeeper.mirror]]\nname = \"github\"\nurl = \"https://github.com/jirathip-dev/gatekeeper\"\npublish_releases = true\n";

fn release_dir(c: &drover::Ctx, tag: &str) -> std::path::PathBuf {
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let forge = cfg.fleet("gatekeeper").unwrap().forge_origin().unwrap();
    let d = std::path::Path::new(&forge)
        .parent()
        .unwrap()
        .join("releases/gatekeeper")
        .join(tag);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn assets(c: &drover::Ctx, tag: &str) {
    let d = release_dir(c, tag);
    std::fs::write(d.join("gatekeeper-aarch64-apple-darwin.tar.gz"), "bin").unwrap();
    std::fs::write(d.join("SHA256SUMS"), "00  gatekeeper-aarch64-apple-darwin.tar.gz\n").unwrap();
}

fn mirrored(c: &drover::Ctx, tag: &str) {
    let d = json!({"mirror": "github", "tag": tag, "assets": ["SHA256SUMS"]});
    append(&c.state, &Event::new(10, "gatekeeper", None, "release-mirrored", d)).unwrap();
}

#[test]
fn a_tag_whose_release_has_no_assets_does_not_clear_a_release_wait() {
    let (c, sh) = lane_in("wait-release-unpublished", &|d| gatekeeper_fleet(d, PUBLISHING));
    assets(&c, "v1.12.0");
    mirrored(&c, "v1.12.0");
    wait(&c, &fake(&[]), GATEKEEPER);
    let r = fake(&[(TAGS, &tags(&["v1.12.0", "v1.13.0"]))]);
    drive(&c, &r);
    release_dir(&c, "v1.13.0");
    drive(&at(&c, 600), &r);
    assert!(r.called(TAGS));
    assert_eq!(told(&sh, GATEKEEPER), 0, "a tag is not a release: {:?}", sh.methods());
    assert!(kinds(&c, "wait-cleared").is_empty());
    assert!(kinds(&c, "wait-check-failed").is_empty());
    no_card(&c);
}

#[test]
fn a_release_wait_clears_once_its_assets_are_published_on_the_mirror() {
    let (c, sh) = lane_in("wait-release-published", &|d| gatekeeper_fleet(d, PUBLISHING));
    wait(&c, &fake(&[]), GATEKEEPER);
    let r = fake(&[(TAGS, &tags(&["v1.13.0"]))]);
    assets(&c, "v1.13.0");
    drive(&c, &r);
    assert_eq!(
        told(&sh, GATEKEEPER),
        0,
        "built but not on the mirror's release page yet"
    );
    mirrored(&c, "v1.13.0");
    let out = drive(&at(&c, 60), &r);
    assert!(
        out.contains(&format!("sendmeter #12 wait cleared: {GATEKEEPER}")),
        "{out}"
    );
    assert_eq!(told(&sh, GATEKEEPER), 1, "{:?}", sh.methods());
    no_card(&c);
}

#[test]
fn a_local_release_with_no_mirror_publishing_clears_once_its_assets_are_built() {
    let (c, sh) = lane_in("wait-release-local", &|d| gatekeeper_fleet(d, ""));
    assets(&c, "v1.12.0");
    wait(&c, &fake(&[]), GATEKEEPER);
    let r = fake(&[(TAGS, &tags(&["v1.12.0", "v1.13.0"]))]);
    drive(&c, &r);
    assert_eq!(told(&sh, GATEKEEPER), 0);
    assets(&c, "v1.13.0");
    drive(&at(&c, 60), &r);
    assert_eq!(told(&sh, GATEKEEPER), 1, "{:?}", sh.methods());
}

#[test]
fn a_fleet_that_publishes_no_releases_clears_a_release_wait_on_the_tag() {
    let (c, sh) = lane_in("wait-release-unpublishing", &|d| gatekeeper_fleet(d, ""));
    wait(&c, &fake(&[]), GATEKEEPER);
    let r = fake(&[(TAGS, &tags(&["v1.13.0"]))]);
    drive(&c, &r);
    no_gh(&r);
    assert_eq!(told(&sh, GATEKEEPER), 1, "{:?}", sh.methods());
}

fn dead_waiting_lane(name: &str) -> (drover::Ctx, FakeShed, Fake) {
    let (c, sh) = lane(name);
    let r = fake(&[]);
    wait(&c, &r, "#7");
    drive(&c, &r);
    sh.remove(LANE);
    drive(&at(&c, 60), &r);
    (c, sh, r)
}

#[test]
fn a_dead_waiting_lane_is_respawned_once_its_target_clears() {
    let (c, sh, r) = dead_waiting_lane("wait-dead-cleared");
    assert!(kinds(&c, "wait-cleared").is_empty());
    let spawns = kinds(&c, "spawn").len();
    ev(&c, 7, "merged", json!({"pr": 70}));
    let out = drive(&at(&c, 120), &r);
    assert_eq!(kinds(&c, "spawn").len(), spawns + 1, "{out}");
    let cleared = kinds(&c, "wait-cleared");
    assert_eq!(cleared.len(), 1, "{out}\n{:?}", sh.methods());
    assert_eq!(cleared[0].str("on"), Some("#7"));
    let lane = cleared[0].str("agent").unwrap().to_string();
    assert!(
        sh.sent(&lane).iter().any(|t| t.contains("continue: #7 cleared")),
        "{:?}",
        sh.methods()
    );
    no_card(&c);
}

#[test]
fn a_dead_waiting_lane_is_held_while_its_target_has_not_cleared() {
    let (c, _sh, r) = dead_waiting_lane("wait-dead-held");
    let spawns = kinds(&c, "spawn").len();
    for t in [120, 3600, 4 * 3600] {
        drive(&at(&c, t), &r);
    }
    assert_eq!(kinds(&c, "spawn").len(), spawns);
    assert!(kinds(&c, "respawn").is_empty());
    assert!(kinds(&c, "wait-cleared").is_empty());
    no_card(&c);
}

use crate::common;
use common::*;
use drover::explore::fp::fingerprint;
use drover::explore::monkey::parse;
use drover::explore::run::{Replayed, RunResult, Target, Violation};
use drover::explore::store::{Filing, Store, TraceRecord};
use std::path::{Path, PathBuf};

const SWIFT: &str = "# Verify\n\n## Explore\n\n```toml\nkind = \"swift\"\ntest = \"TEST_RUNNER_EXPLORE_SEED=\\\"$EXPLORE_SEED\\\" xcodebuild test -destination \\\"id=$EXPLORE_DEVICE\\\"\"\n```\n";
const CRASH: &str = "Tests.swift:12: error: -[AppUITests testMonkey] : failed: caught error: \"monkey seed 5 step 1: the app crashed\"\n";
const AUDIT: &str = "monkey seed 1700000000 step 0: accessibility audit: Dynamic Type font sizes are unsupported on 'Send' at (16.0, 80.0, 64.0, 44.0); Contrast failed on 'Total' at (0.0, 0.0, 9.0, 9.0)\n";
const LIST: &str = r#"{"devices":{"com.apple.CoreSimulator.SimRuntime.iOS-27-2":[{"name":"iPhone 17","udid":"OTHER","isAvailable":true},{"name":"drover-explore","udid":"U1","isAvailable":true}]}}"#;

fn checkout(d: &Path) -> PathBuf {
    let repo = d.join("repo");
    std::fs::create_dir_all(repo.join(".drover")).unwrap();
    std::fs::write(repo.join(".drover/verify.md"), SWIFT).unwrap();
    repo.canonicalize().unwrap()
}

fn crash(seed: u64) -> Violation {
    Violation {
        property: "crash".into(),
        route: "/".into(),
        target: None,
        actions: vec![],
        seed,
        detail: format!("monkey seed {seed} step 1: the app crashed"),
    }
}

fn stored(c: &drover::Ctx, v: &Violation) -> TraceRecord {
    let rec = TraceRecord {
        fp: fingerprint(v),
        violation: v.clone(),
        first_run: 41,
        first_sha: "0123abc".into(),
        last_red: Some((41, "0123abc".into())),
        green_since: None,
        filing: Filing::Filed,
        reopened: false,
    };
    Store::of(c, "sendmeter").put(&rec, None).unwrap();
    rec
}

fn env_of<'a>(line: &'a str, k: &str) -> &'a str {
    line.split(' ').find_map(|w| w.strip_prefix(&format!("{k}="))).unwrap()
}

fn tests_run(f: &Fake) -> Vec<String> {
    f.calls
        .borrow()
        .iter()
        .filter(|l| l.starts_with("env -i") && l.contains("xcodebuild test"))
        .cloned()
        .collect()
}

#[test]
fn the_monkeys_failure_lines_read_as_violations_once_each() {
    let out = format!("{CRASH}Failing tests:\n{CRASH}{AUDIT}monkey seed 6 step 2: no settled UI within 10 s\nmonkey seed x step 1: no\nall good\n");
    let found = parse(&out);
    let send = Target {
        role: "element".into(),
        name: "Send".into(),
    };
    assert_eq!(
        found,
        [
            crash(5),
            Violation {
                property: "a11y-audit".into(),
                route: "/".into(),
                target: Some(send),
                actions: vec![],
                seed: 1_700_000_000,
                detail: AUDIT.trim_end().into(),
            },
            Violation {
                property: "hang".into(),
                route: "/".into(),
                target: None,
                actions: vec![],
                seed: 6,
                detail: "monkey seed 6 step 2: no settled UI within 10 s".into(),
            },
        ]
    );
    assert_eq!(
        fingerprint(&crash(5)),
        fingerprint(&crash(9)),
        "a crash from another seed is the same finding"
    );
    assert_eq!(
        parse("monkey seed 3 step 0: no hittable element to tap")[0].property,
        "monkey"
    );
    assert_eq!(parse("Test Suite 'All tests' passed\n"), Vec::<Violation>::new());
}

#[test]
fn a_swift_run_boots_the_explore_simulator_replays_by_seed_then_explores_with_a_new_one() {
    let d = tmpdir("explore-swift-run");
    let c = ctx_lite(&d, CONFIG);
    let repo = checkout(&d);
    let known = stored(&c, &crash(5));
    let out = d.join("out");
    let f = Fake::default()
        .reply("xcrun simctl list -j devices", LIST)
        .reply("xcrun simctl ", "")
        .once("env -i", 65, CRASH)
        .once("env -i", 65, &format!("{AUDIT}{CRASH}{AUDIT}"))
        .reply(&format!("git -C {} rev-parse HEAD", repo.display()), "feedc0de\n");
    let (o, at) = (out.display().to_string(), repo.display().to_string());
    let (code, said) = run(&c, &f, &["explore", "sendmeter", "run", "--out", &o, "--at", &at]);
    assert_eq!(code, 0, "{said}");
    assert!(
        said.contains("explored sendmeter at feedc0de for ")
            && said.ends_with("0 actions: 1 replayed (1 red), 2 found\n"),
        "{said}"
    );
    let res: RunResult = serde_json::from_str(&std::fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    assert_eq!(res.kind, "swift");
    assert_eq!(
        res.replayed,
        [Replayed {
            fp: known.fp.clone(),
            red: true
        }]
    );
    let props: Vec<&str> = res.found.iter().map(|v| v.property.as_str()).collect();
    assert_eq!(props, ["a11y-audit", "crash"]);
    for v in &res.found {
        let fp = fingerprint(v);
        let kept: Violation =
            serde_json::from_str(&std::fs::read_to_string(out.join(format!("traces/{fp}.json"))).unwrap()).unwrap();
        assert_eq!(&kept, v);
    }
    let sims: Vec<String> = f
        .calls
        .borrow()
        .iter()
        .filter(|l| l.starts_with("xcrun "))
        .cloned()
        .collect();
    assert_eq!(
        sims,
        [
            "xcrun simctl list -j devices",
            "xcrun simctl shutdown U1",
            "xcrun simctl erase U1",
            "xcrun simctl bootstatus U1 -b",
            "xcrun simctl shutdown U1",
        ]
    );
    let shutdown = f.calls.borrow().iter().rposition(|l| l == "xcrun simctl shutdown U1");
    assert!(
        shutdown < f.index("git -C"),
        "the simulator is down before the result is written"
    );
    let tests = tests_run(&f);
    assert_eq!(tests.len(), 2, "{tests:#?}");
    let (replay, explore) = (&tests[0], &tests[1]);
    assert_eq!(
        [env_of(replay, "EXPLORE_SEED"), env_of(replay, "EXPLORE_REPLAY")],
        ["5", known.fp.as_str()]
    );
    assert_eq!(
        [env_of(explore, "EXPLORE_SEED"), env_of(explore, "EXPLORE_REPLAY")],
        [c.now.to_string().as_str(), ""]
    );
    for t in &tests {
        assert_eq!(env_of(t, "EXPLORE_DEVICE"), "U1");
        assert_eq!(env_of(t, "EXPLORE_MINUTES"), "12");
        assert!(env_of(t, "EXPLORE_OUT").starts_with(&o), "{t}");
        assert!(
            !t.contains("FLEET_CONFIG") && !t.contains("DROVER_HOME") && !t.contains("FLEET_STATE"),
            "{t}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(out.join("explore/monkey.log")).unwrap(),
        format!("{AUDIT}{CRASH}{AUDIT}")
    );
    let events = drover::events::read(&c.state).unwrap();
    assert!(
        events.iter().all(|e| e.kind != "explore-tool-missing"),
        "a Swift run needs no web tool"
    );
}

#[test]
fn a_swift_replay_creates_the_simulator_once_and_a_test_that_names_no_failure_is_an_error() {
    let d = tmpdir("explore-swift-replay");
    let c = ctx_lite(&d, CONFIG);
    let at = checkout(&d).display().to_string();
    let rec = stored(&c, &crash(5));
    let fp8 = &rec.fp[..8];
    let fresh = || {
        Fake::default()
            .reply("xcrun simctl list -j devices", r#"{"devices":{}}"#)
            .reply("xcrun simctl create drover-explore ", "U2\n")
            .reply("xcrun simctl ", "")
    };
    let red = fresh().once("env -i", 65, CRASH);
    let (code, said) = run(&c, &red, &["explore", "sendmeter", "replay", fp8, "--at", &at]);
    assert_eq!(
        (code, said.as_str()),
        (1, format!("{} still red: crash at /\n", rec.fp).as_str())
    );
    assert!(red.called("xcrun simctl create drover-explore com.apple.CoreSimulator.SimDeviceType.iPhone-17"));
    assert!(!red.called("xcrun simctl erase"));
    assert_eq!(env_of(&tests_run(&red)[0], "EXPLORE_SEED"), "5");

    let green = fresh().once("env -i", 0, "Test Suite 'All tests' passed\n");
    let (code, said) = run(&c, &green, &["explore", "sendmeter", "replay", fp8, "--at", &at]);
    assert_eq!((code, said), (0, format!("{} green: crash at /\n", rec.fp)));

    let broken = fresh().once("env -i", 65, "error: no such scheme\n");
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let rc = drover::explore::recipe::parse(SWIFT).unwrap().unwrap();
    let e =
        drover::explore::run::replay(&c, &cfg, &broken, ("sendmeter", Path::new(&at)), (&rc, None), &rec).unwrap_err();
    assert_eq!(
        format!("{e:#}"),
        "the recipe's test exited 65 and the monkey named no failure: error: no such scheme"
    );
    assert_eq!(
        broken.calls.borrow().last().map(String::as_str),
        Some("xcrun simctl shutdown U2"),
        "a failed run still shuts the simulator down"
    );
}

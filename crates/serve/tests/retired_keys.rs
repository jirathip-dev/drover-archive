use crate::common;
use common::*;
use std::path::Path;

const FLEET: &str = "[fleet.drover]\nrepo = \"a/drover\"\nlocal = \"/tmp/drover\"\nintegration = \"staging\"\n\n";
const IMPL: &str = "[fleet.drover.role.impl]\nharness = \"claude\"\n";

fn fixtures() -> Vec<(String, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/upgrade");
    let mut all: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .map(|p| {
            (
                p.file_name().unwrap().to_string_lossy().into(),
                std::fs::read_to_string(&p).unwrap(),
            )
        })
        .collect();
    all.sort();
    all
}

#[test]
fn parity_r2_a_fleet_toml_from_before_each_renamed_key_change_loads() {
    let all = fixtures();
    assert!(all.len() >= 3, "{all:?}");
    for (name, text) in all {
        let c = ctx(&tmpdir("upgrade"), &text);
        let (code, out) = run(&c, &Fake::default(), &["doctor", "--config-only"]);
        assert_eq!(code, 0, "{name}: {out}");
        assert!(out.starts_with("✓ config — ") && !out.contains('✗'), "{name}: {out}");
    }
}

#[test]
fn a_retired_key_fails_to_load_naming_it() {
    let cases = [
        (
            format!("{IMPL}\n[accounts]\nmain = \"TOKEN_MAIN\"\n"),
            "accounts is retired (#1576",
        ),
        (
            format!("{IMPL}\n[telegram]\nchat = -100123\n"),
            "telegram is retired (#557",
        ),
        (
            format!("{IMPL}\n[conductor]\nallow = [\"design\"]\n"),
            "conductor is retired (#780",
        ),
        (
            format!("{IMPL}\n[chat]\nfallback = [\"codex\"]\n"),
            "chat.fallback is retired (#1576",
        ),
        (
            format!("{IMPL}accounts = [\"A\"]\n"),
            "fleet.drover.role.impl.accounts is retired (#1576",
        ),
        (
            format!("{IMPL}\n[runtime]\nkind = \"herdr\"\n"),
            "runtime \"herdr\" is retired",
        ),
        (
            format!("{IMPL}\n[runtime]\nkind = \"berth\"\n"),
            "runtime \"berth\" (terminal lanes) is retired",
        ),
        (
            format!("{IMPL}\n[[setup]]\nname = \"gh\"\ncmd = \"gh auth login\"\n"),
            "setup is retired (#2352: shed has no plain terminals; sign in with `shed account login",
        ),
        (
            format!("clone_node_modules = true\n{IMPL}"),
            "fleet.drover.clone_node_modules is retired (#3009: it is clone_build = [\"node_modules\"]",
        ),
    ];
    for (tail, want) in cases {
        let c = ctx(&tmpdir("retired"), &format!("{FLEET}{tail}"));
        let (code, out) = run(&c, &Fake::default(), &["doctor", "--config-only"]);
        assert_eq!(code, 1, "{want}: {out}");
        assert!(out.starts_with("✗ config — ") && out.contains(want), "{want}: {out}");
    }
}

#[test]
fn check_alerts_an_old_key_once_and_the_board_shows_it() {
    let c = ctx(
        &tmpdir("retired-check"),
        &format!("{FLEET}{IMPL}\n[limits]\nreview_rounds = 3\n"),
    );
    let r = Fake::default();
    let (code, out) = run(&c, &r, &["check"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("[limits] review_rounds is retired (#1809)"), "{out}");
    let log = drover::events::read(&c.state).unwrap();
    assert_eq!(log.iter().filter(|e| e.kind == "config-warning").count(), 1);
    let (_, out) = run(&c, &r, &["check"]);
    assert!(!out.contains("review_rounds"), "once per key: {out}");
    let (code, out) = run(&c, &r, &["board"]);
    assert_eq!(code, 0, "{out}");
    let first = out.lines().next().unwrap_or_default();
    assert_eq!(first, "! [limits] review_rounds is retired → drover doctor");
    assert!(first.chars().count() <= 60);
}

#[test]
fn a_remote_build_route_or_the_runners_group_fails_to_load_naming_the_retired_key() {
    let fleet = "[fleet.sendmeter]\n";
    for (text, key) in [
        (
            format!("{CONFIG}\n[fleet.sendmeter.remote.cargo]\ntag = \"linux\"\n"),
            "fleet.sendmeter.remote",
        ),
        (
            CONFIG.replace(fleet, &format!("{fleet}remote_deny = [\"x\"]\n")),
            "fleet.sendmeter.remote_deny",
        ),
        (
            format!("{CONFIG}\n[orchestrator]\nallow = [\"runners\"]\n"),
            "orchestrator.allow \"runners\"",
        ),
    ] {
        let c = ctx(&tmpdir("retired-remote"), &text);
        let (code, out) = run(&c, &Fake::default(), &["doctor", "--config-only"]);
        assert_eq!(code, 1, "{key}: {out}");
        assert!(
            out.starts_with("✗ config — ") && out.contains(&format!("{key} is retired (#2043: ")),
            "{out}"
        );
    }
}

#[test]
fn a_fleet_still_setting_flow_fails_to_load_naming_the_retired_key() {
    for v in ["on", "shadow", "legacy"] {
        let text = CONFIG.replace("[fleet.sendmeter]\n", &format!("[fleet.sendmeter]\nflow = \"{v}\"\n"));
        let c = ctx(&tmpdir("retired-flow"), &text);
        let (code, out) = run(&c, &Fake::default(), &["doctor", "--config-only"]);
        assert_eq!(code, 1, "{v}: {out}");
        assert!(
            out.starts_with("✗ config — ") && out.contains("fleet.sendmeter.flow is retired (#2710: "),
            "{out}"
        );
    }
}

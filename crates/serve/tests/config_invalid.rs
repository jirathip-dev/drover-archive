use crate::common;
use common::*;
use drover::events::read;
use drover_serve::Server;
use serde_json::{json, Value};

const HOST: &str = "127.0.0.1:7777";
const GOOD: &str =
    "[fleet.acme]\nrepo = \"acme/app\"\nlocal = \"/tmp/does-not-matter/app\"\nintegration = \"staging\"\n";
const WANT: &str = "config invalid: invalid value: integer `-1`, expected usize (fleet.toml:5)";

fn bad() -> String {
    format!("{GOOD}max_impl = -1\n")
}

fn health(s: &Server, now: u64) -> Value {
    serde_json::from_str(&api(s, HOST, "", now, "health")).unwrap()
}

fn alerts(c: &drover::Ctx, kind: &str) -> usize {
    read(&c.state).unwrap().iter().filter(|e| e.kind == kind).count()
}

#[test]
fn an_invalid_config_shows_a_banner_and_alerts_once_until_it_is_fixed() {
    let c = ctx(&tmpdir("config-invalid"), GOOD);
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(HOST.into()));
    assert_eq!(health(&s, c.now)["config"], "ok");
    assert!(api(&s, HOST, "", c.now, "queue").contains("acme/app"));

    std::fs::write(&c.config, bad()).unwrap();
    assert!(
        api(&s, HOST, "", c.now, "queue").contains("acme/app"),
        "the queue tab keeps its data"
    );
    let needs: Value = serde_json::from_str(&api(&s, HOST, "", c.now, "needs")).unwrap();
    assert_eq!(needs["config"], WANT, "banner: {needs}");
    let screen = |p: &str| {
        let r = String::from_utf8_lossy(&s.respond(&format!("GET {p} HTTP/1.1\r\nHost: {HOST}\r\n\r\n"), c.now))
            .into_owned();
        r[r.find("\r\n\r\n").unwrap() + 4..].to_string()
    };
    let cards: Value = serde_json::from_str(&screen("/screens/cards")).unwrap();
    let card = cards
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["id"] == "config-invalid")
        .cloned();
    assert_eq!(
        card.map(|k| k["blocks"][0]["markdown"].clone()),
        Some(json!(WANT)),
        "the page's banner card: {cards}"
    );
    let h = health(&s, c.now);
    assert_eq!(
        (h["ok"].as_bool(), h["config"].as_str()),
        (Some(false), Some("invalid")),
        "{h}"
    );
    assert_eq!(h["error"], WANT);

    for _ in 0..2 {
        let (code, out) = run(&c, &r, &["check"]);
        assert_ne!(code, 0, "{out}");
    }
    assert_eq!(alerts(&c, "config-invalid"), 1);
    let (code, out) = run(&c, &r, &["tick"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains(WANT), "{out}");
    assert_eq!(alerts(&c, "config-invalid"), 1, "the same error alerts once");

    std::fs::write(&c.config, GOOD).unwrap();
    let needs: Value = serde_json::from_str(&api(&s, HOST, "", c.now, "needs")).unwrap();
    assert!(needs["config"].is_null(), "{needs}");
    assert!(!screen("/screens/cards").contains("config-invalid"));
    let h = health(&s, c.now);
    assert_eq!(
        (h["ok"].as_bool(), h["config"].as_str()),
        (Some(true), Some("ok")),
        "{h}"
    );
    run(&c, &r, &["check"]);
    assert_eq!(alerts(&c, "config-ok"), 1);
}

#[test]
fn invalid_sensitive_paths_shows_in_banner() {
    let c = ctx(&tmpdir("config-invalid-sensitive"), GOOD);
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(HOST.into()));
    for bad_glob in ["", "/etc/passwd", "a/../b", r"a\b", "bad\x07path"] {
        let toml = format!(
            "{GOOD}sensitive_paths = [{}]\n",
            serde_json::to_string(bad_glob).unwrap()
        );
        std::fs::write(&c.config, toml).unwrap();
        let needs: Value = serde_json::from_str(&api(&s, HOST, "", c.now, "needs")).unwrap();
        let banner = needs["config"].as_str().unwrap_or_default();
        assert!(
            banner.contains("config invalid:") && banner.contains("repo-relative glob"),
            "{bad_glob:?}: {banner}"
        );
    }
}

#[test]
fn a_cargo_target_dir_in_a_fleets_env_or_shared_cache_does_not_load_and_names_the_key() {
    for k in ["env", "shared_cache"] {
        let cfg = format!("{GOOD}{k} = {{ CARGO_TARGET_DIR = \"/c/target\" }}\n");
        let c = ctx(&tmpdir(&format!("config-target-dir-{k}")), &cfg);
        let (code, out) = run(&c, &Fake::default(), &["config", "show"]);
        assert_ne!(code, 0, "{out}");
        let e = format!("{:#}", drover::config::Config::load(&c.config).unwrap_err());
        assert!(e.contains(&format!("fleet.acme.{k}.CARGO_TARGET_DIR")), "{e}");
        let ok = ctx(
            &tmpdir(&format!("config-other-{k}")),
            &format!("{GOOD}{k} = {{ FOO = \"1\" }}\n"),
        );
        assert_eq!(run(&ok, &Fake::default(), &["config", "show"]).0, 0);
    }
}

#[test]
fn invalid_mirror_watch_and_nightly_show_in_banner() {
    let c = ctx(&tmpdir("config-invalid-nightly"), GOOD);
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(HOST.into()));
    let cases = [
        (
            "[[fleet.acme.mirror]]\nname = \"gh\"\nurl = \"https://github.com/acme/app\"\nwatch = [\"bogus\"]\n",
            "unknown watch",
        ),
        ("nightly = \"runners:\"\n", "needs a runners tag"),
        ("nightly = \"mirror:missing\"\n", "unknown mirror"),
        (
            "nightly = \"mirror:plain\"\n[[fleet.acme.mirror]]\nname = \"plain\"\nurl = \"git@git.example.org:acme/app.git\"\n",
            "not on a supported CI host",
        ),
    ];
    for (extra, want) in cases {
        std::fs::write(&c.config, format!("{GOOD}{extra}")).unwrap();
        let needs: Value = serde_json::from_str(&api(&s, HOST, "", c.now, "needs")).unwrap();
        let banner = needs["config"].as_str().unwrap_or_default();
        assert!(
            banner.contains("config invalid:") && banner.contains(want),
            "{extra}: {banner}"
        );
    }
}

#[test]
fn invalid_release_target_and_publish_releases_show_in_banner() {
    let c = ctx(&tmpdir("config-invalid-release"), GOOD);
    let r = Fake::default();
    let s = Server::new(&c, &r, Some(HOST.into()));
    let local_base = format!(
        "{GOOD}forge = \"local\"\nforge_path = \"/tmp/acme.git\"\ntracker = \"local\"\n\
         issue_start = 100\nlocal_check = \"true\"\n"
    );
    let cases = [
        ("release = \"mirror:missing\"\n", "unknown mirror"),
        (
            "release = \"mirror:plain\"\n[[fleet.acme.mirror]]\nname = \"plain\"\nurl = \"git@git.example.org:acme/app.git\"\n",
            "not on a supported CI host",
        ),
        ("release_runner = \"  \"\n", "release_runner is empty"),
        (
            "[[fleet.acme.mirror]]\nname = \"gl\"\nurl = \"git@gitlab.com:group/app.git\"\npublish_releases = true\n",
            "publish_releases = true is supported on GitHub mirrors only",
        ),
        (
            "[[fleet.acme.mirror]]\nname = \"gh\"\nurl = \"https://github.com/acme/app\"\nrelease_workflow = \"\"\n",
            "release_workflow is empty",
        ),
    ];
    for (extra, want) in cases {
        std::fs::write(&c.config, format!("{local_base}{extra}")).unwrap();
        let needs: Value = serde_json::from_str(&api(&s, HOST, "", c.now, "needs")).unwrap();
        let banner = needs["config"].as_str().unwrap_or_default();
        assert!(
            banner.contains("config invalid:") && banner.contains(want),
            "{extra}: {banner}"
        );
    }
}

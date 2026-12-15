use crate::common;
use common::*;
use drover::explore::recipe::{check, parse, Live, Recipe};
use drover::explore::sandbox::Sandbox;
use drover::gate::Refusal;
use drover::runner::{Real, Runner};
use std::path::{Path, PathBuf};
use std::time::Duration;

const VERIFY: &str = r#"# Verify recipe

## Launch

```sh
cargo build
```

## Explore

The nightly explore job reads only this block.

```toml
kind = "web"
build = "cargo build -p drover --bin drover"
seed = "cp -R demo/. \"$EXPLORE_STATE\""
start = "drover serve --demo --port \"$EXPLORE_PORT\""
url = "/desk/"
skip = ["[data-sign-out]"]
```

## Doctor

```toml
kind = "swift"
test = "never read"
```
"#;

fn web(start: &str, url: &str) -> Recipe {
    Recipe::Web {
        build: None,
        seed: "true".into(),
        start: start.into(),
        url: url.into(),
        skip: vec![],
    }
}

fn code(e: &anyhow::Error) -> &'static str {
    e.downcast_ref::<Refusal>().map_or("none", |r| r.code)
}

#[test]
fn the_explore_block_is_read_and_nothing_around_it() {
    let r = parse(VERIFY).unwrap().unwrap();
    assert_eq!(
        r,
        Recipe::Web {
            build: Some("cargo build -p drover --bin drover".into()),
            seed: "cp -R demo/. \"$EXPLORE_STATE\"".into(),
            start: "drover serve --demo --port \"$EXPLORE_PORT\"".into(),
            url: "/desk/".into(),
            skip: vec!["[data-sign-out]".into()],
        }
    );
    assert_eq!(
        parse("# Verify\n\n## Launch\n\n```toml\nkind = \"web\"\n```\n").unwrap(),
        None
    );
    let swift = parse("## Explore\n\n```toml\nkind = \"swift\"\ntest = \"monkey\"\n```\n")
        .unwrap()
        .unwrap();
    assert_eq!(swift.kind(), "swift");
    let bare = parse("## Explore\n\nprose only\n\n## Doctor\n\n```toml\nkind = \"web\"\n```\n").unwrap_err();
    assert!(format!("{bare:#}").contains("no ```toml block"), "{bare:#}");
    let unknown = "## Explore\n\n```toml\nkind = \"web\"\nseed = \"true\"\nstart = \"x\"\nurl = \"/\"\nport = 1\n```\n";
    assert!(format!("{:#}", parse(unknown).unwrap_err()).contains("unknown field `port`"));
    let no_seed = "## Explore\n\n```toml\nkind = \"web\"\nstart = \"x\"\nurl = \"/\"\n```\n";
    assert!(format!("{:#}", parse(no_seed).unwrap_err()).contains("missing field `seed`"));
}

#[test]
fn a_recipe_that_could_reach_live_state_is_refused() {
    let live = Live {
        dirs: vec![PathBuf::from("/srv/drover/state"), PathBuf::from("/srv/drover/config")],
        ports: vec![7777, 7778],
    };
    let ok = web(
        "app --port \"$EXPLORE_PORT\" --data \"$EXPLORE_STATE\" --peer http://127.0.0.1:$EXPLORE_PORT/x",
        "/desk/",
    );
    check(&ok, &live).unwrap();
    check(&web("app --port 17777 --api http://localhost:9/", "/"), &live).unwrap();
    let bad = [
        (
            web("app --state /srv/drover/state/x", "/"),
            "names the live folder /srv/drover/state",
        ),
        (
            web("FLEET_CONFIG=/srv/drover/config/fleet.toml app", "/"),
            "names the live folder /srv/drover/config",
        ),
        (
            web("app --proxy 127.0.0.1:7777", "/"),
            "names port 7777, a live serve's",
        ),
        (
            web("app --api https://api.example.com/v1", "/"),
            "names the host api.example.com",
        ),
        (
            web("app --api http://user@10.0.0.2:80/", "/"),
            "names the host 10.0.0.2",
        ),
        (
            web("app", "http://127.0.0.1:9/"),
            "url `http://127.0.0.1:9/` is not a path",
        ),
        (
            Recipe::Swift {
                build: None,
                seed: Some("cp x /srv/drover/state/".into()),
                test: "monkey".into(),
            },
            "names the live folder /srv/drover/state",
        ),
    ];
    for (r, why) in bad {
        let e = check(&r, &live).unwrap_err();
        assert_eq!(code(&e), "EXPLORE_UNSAFE", "{e:#}");
        assert!(e.to_string().contains(why), "{why}: {e}");
    }
}

#[test]
fn an_unsafe_recipe_makes_no_sandbox() {
    let d = tmpdir("explore-unsafe");
    let live = Live {
        dirs: vec![d.join("live")],
        ports: vec![],
    };
    let start = format!("app --state {}", d.join("live").display());
    let e = Sandbox::new(&d.join("box"), &web(&start, "/"), &live).unwrap_err();
    assert_eq!(code(&e), "EXPLORE_UNSAFE", "{e:#}");
    assert!(!d.join("box").exists());
}

#[test]
fn a_recipe_command_sees_only_the_sandbox_environment() {
    let d = tmpdir("explore-env");
    let b = Sandbox::new(&d.join("box"), &web("app", "/"), &Live::default()).unwrap();
    let o = b
        .run(
            &Real,
            &d,
            "pwd > \"$EXPLORE_STATE/pwd\"; env > \"$EXPLORE_STATE/env\"",
            Duration::from_secs(20),
        )
        .unwrap();
    assert_eq!(o.code, 0, "{o:?}");
    let state = d.join("box/state");
    let pwd = std::fs::read_to_string(state.join("pwd")).unwrap();
    assert_eq!(Path::new(pwd.trim()).canonicalize().unwrap(), d.canonicalize().unwrap());
    let env = std::fs::read_to_string(state.join("env")).unwrap();
    let vars: Vec<(&str, &str)> = env.lines().filter_map(|l| l.split_once('=')).collect();
    let get = |k: &str| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| *v);
    let at = |p: &str| d.join("box").join(p).display().to_string();
    assert_eq!(get("HOME"), Some(at("home").as_str()));
    assert_eq!(get("TMPDIR"), Some(at("tmp").as_str()));
    assert_eq!(get("XDG_STATE_HOME"), Some(at("home/.local/state").as_str()));
    assert_eq!(get("EXPLORE_STATE"), Some(at("state").as_str()));
    assert_eq!(get("EXPLORE_PORT"), Some(b.port.to_string().as_str()));
    assert_eq!(get("DROVER_PORT"), get("EXPLORE_PORT"));
    assert!(
        drover::config::env("CARGO_MANIFEST_DIR").is_some(),
        "the test's own env has cargo's vars"
    );
    let allowed: Vec<&str> = b
        .env()
        .iter()
        .map(|(k, _)| k.as_str())
        .chain(["PWD", "SHLVL", "_", "OLDPWD"])
        .collect();
    let leaked: Vec<&str> = vars.iter().map(|(k, _)| *k).filter(|k| !allowed.contains(k)).collect();
    assert!(leaked.is_empty(), "{leaked:?}");
    assert!(get("CARGO_MANIFEST_DIR").is_none() && get("FLEET_CONFIG").is_none());
}

#[test]
fn dropping_the_started_app_kills_its_whole_group() {
    let d = tmpdir("explore-group");
    let b = Sandbox::new(&d.join("box"), &web("app", "/"), &Live::default()).unwrap();
    let fifo = d.join("box/state/held");
    assert_eq!(Real.run("mkfifo", &[fifo.display().to_string()]).unwrap().code, 0);
    let app = b
        .start(&d, "echo up; sleep 600 > \"$EXPLORE_STATE/held\" & wait")
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut f = std::fs::File::open(&fifo).unwrap();
        tx.send("open").unwrap();
        std::io::Read::read_to_end(&mut f, &mut vec![]).unwrap();
        tx.send("eof").unwrap();
    });
    let wait = Duration::from_secs(10);
    assert_eq!(rx.recv_timeout(wait), Ok("open"), "the app's child holds the fifo");
    drop(app);
    assert_eq!(rx.recv_timeout(wait), Ok("eof"), "the group's last writer is gone");
    let log = std::fs::read_to_string(d.join("box/start.log")).unwrap();
    assert_eq!(log, "up\n");
}

use crate::common;
use common::*;
use drover::config::Config;
use drover::devices::sha256;
use drover::events::{append, read, Event};
use drover::explore::bombadil::parse as parse_trace;
use drover::explore::fp::fingerprint;
use drover::explore::pins::{installed, Tools};
use drover::explore::recipe::{check, parse, Live, Recipe};
use drover::explore::run::{Action, Replayed, RunResult, Target, Violation};
use drover::explore::sandbox::Sandbox;
use drover::explore::store::{Filing, Store, TraceRecord};
use drover::gate::Refusal;
use drover::runner::{Out, Real, Runner};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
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
            &[],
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

const BLOCK: &str = "## Explore\n\n```toml\nkind = \"web\"\nseed = \"true\"\nstart = \"sleep 30\"\nurl = \"/desk/\"\nskip = [\"[data-sign-out]\"]\n```\n";

fn trace_golden() -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/explore/bombadil-0.8.1-trace.jsonl"),
    )
    .unwrap()
}

fn checkout(d: &Path, verify: &str) -> PathBuf {
    let repo = d.join("repo");
    std::fs::create_dir_all(repo.join(".drover")).unwrap();
    std::fs::write(repo.join(".drover/verify.md"), verify).unwrap();
    repo.canonicalize().unwrap()
}

fn tools() -> Fake {
    Fake::default().reply("curl ", "").reply("env -i", "")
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
    let bin = c.state.with_file_name("found.bin");
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::fs::write(&bin, "bombadil trace bytes").unwrap();
    Store::of(c, "sendmeter").put(&rec, Some(&bin)).unwrap();
    rec
}

fn tool_lines(f: &Fake) -> Vec<String> {
    f.calls
        .borrow()
        .iter()
        .filter(|l| l.starts_with("env -i") && l.contains("/bombadil "))
        .cloned()
        .collect()
}

fn env_of<'a>(line: &'a str, k: &str) -> &'a str {
    line.split(' ').find_map(|w| w.strip_prefix(&format!("{k}="))).unwrap()
}

#[test]
fn bombadil_0_8_1_trace_lines_read_as_violations_with_their_actions() {
    assert_eq!(
        drover::explore::bombadil::VERSION,
        "0.8.1",
        "a bump re-records the golden trace and flags"
    );
    let t = parse_trace(&trace_golden()).unwrap();
    assert_eq!(t.actions, 4);
    let names: Vec<&str> = t.found.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["sheetCloses", "server5xx"]);
    let button = Target {
        role: "button".into(),
        name: "Open lane 3190".into(),
    };
    let sheet = &t.found[0].1;
    assert_eq!(sheet.property, "sheet-closes");
    assert_eq!(sheet.route, "/desk/issue/3190?tab=2#ask-6698");
    assert_eq!(sheet.target, None);
    assert_eq!(
        sheet.actions,
        [
            Action::Tap { target: button.clone() },
            Action::Type {
                target: button,
                text: "hello".into()
            },
            Action::Key { key: "Escape".into() },
        ]
    );
    assert!(sheet.detail.starts_with("{\"Always\":"), "{}", sheet.detail);
    let five = &t.found[1].1;
    assert_eq!((five.property.as_str(), five.route.as_str()), ("server-5xx", "/desk/"));
    assert_eq!(five.actions.last(), Some(&Action::Back));
    let shown: Vec<String> = sheet.actions.iter().map(ToString::to_string).collect();
    assert_eq!(
        shown,
        [
            "tap button \"Open lane 3190\"",
            "type \"hello\" into button \"Open lane 3190\"",
            "press Escape"
        ]
    );
}

#[test]
fn routes_lose_their_ids_and_fingerprints_ignore_the_path_taken() {
    for (raw, want) in [
        ("/desk/issue/3190#ask-6698", "/desk/issue/:id#ask-:id"),
        ("/desk/issue/12#ask-7", "/desk/issue/:id#ask-:id"),
        ("/runs/1a2b3c4d5e?tab=2", "/runs/:id"),
        ("/u/123e4567-e89b-12d3-a456-426614174000/edit", "/u/:id/edit"),
        ("/added/cafe/lane-x", "/added/cafe/lane-x"),
        ("/", "/"),
    ] {
        assert_eq!(drover::explore::fp::route(raw), want, "{raw}");
    }
    let t = parse_trace(&trace_golden()).unwrap();
    let mut v = t.found[0].1.clone();
    let fp = fingerprint(&v);
    assert_eq!(fp.len(), 16);
    v.actions.clear();
    v.route = "/desk/issue/12?tab=1#ask-7".into();
    assert_eq!(fingerprint(&v), fp);
    v.property = "focus-kept".into();
    assert_ne!(fingerprint(&v), fp);
}

#[test]
fn explore_run_replays_the_store_explores_shrinks_and_writes_the_result() {
    let d = tmpdir("explore-run");
    let c = ctx_lite(&d, &pinned(CONFIG));
    let bin = install(&c).unwrap().bombadil.display().to_string();
    let repo = checkout(&d, &format!("# Verify\n\n{BLOCK}"));
    std::fs::write(repo.join(".drover/explore.ts"), "export {};\n").unwrap();
    let golden = parse_trace(&trace_golden()).unwrap();
    let known = stored(&c, &golden.found[0].1);
    let five = fingerprint(&golden.found[1].1);
    let out = d.join("out");
    std::fs::create_dir_all(out.join("traces")).unwrap();
    std::fs::write(out.join("explore.bin"), "explored").unwrap();
    std::fs::write(out.join(format!("traces/shrink-{five}.bin")), "shrunk").unwrap();
    let g = trace_golden();
    let lines: Vec<&str> = g.lines().collect();
    let shrunk = format!("{}\n{}\n", lines[0], lines[4].replace("\"index\":4", "\"index\":1"));
    let o = out.display();
    let f = tools()
        .reply(
            &format!("{bin} trace --json {o}/replay-{}.bin", known.fp),
            &trace_golden(),
        )
        .reply(&format!("{bin} trace --json {o}/explore.bin"), &trace_golden())
        .reply(&format!("{bin} trace --json {o}/traces/shrink-{five}.bin"), &shrunk)
        .reply(&format!("git -C {} rev-parse HEAD", repo.display()), "feedc0de\n");
    let at = repo.display().to_string();
    let (code, said) = run(
        &c,
        &f,
        &[
            "explore",
            "sendmeter",
            "run",
            "--out",
            &out.display().to_string(),
            "--at",
            &at,
        ],
    );
    assert_eq!(code, 0, "{said}");
    assert!(
        said.contains("explored sendmeter at feedc0de for ")
            && said.ends_with("4 actions: 1 replayed (1 red), 2 found\n"),
        "{said}"
    );
    let res: RunResult = serde_json::from_str(&std::fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    assert_eq!(
        (res.fleet.as_str(), res.sha.as_str(), res.kind.as_str()),
        ("sendmeter", "feedc0de", "web")
    );
    assert_eq!(
        res.replayed,
        [Replayed {
            fp: known.fp.clone(),
            red: true
        }]
    );
    assert_eq!(res.found[0], golden.found[0].1);
    assert_eq!(res.found[1].property, "server-5xx");
    assert_eq!(res.found[1].actions, [Action::Back], "the shrunk trace's actions");
    for (fp, bin) in [(&known.fp, "explored"), (&five, "shrunk")] {
        assert_eq!(
            std::fs::read_to_string(out.join(format!("traces/{fp}.bin"))).unwrap(),
            bin
        );
        let v: Violation =
            serde_json::from_str(&std::fs::read_to_string(out.join(format!("traces/{fp}.json"))).unwrap()).unwrap();
        assert_eq!(&fingerprint(&v), fp);
    }
    assert!(!out.join(format!("traces/shrink-{five}.bin")).exists());
    let calls = tool_lines(&f);
    assert_eq!(calls.len(), 3, "{calls:#?}");
    let home = PathBuf::from(env_of(&calls[0], "HOME"));
    let sandbox = home.parent().unwrap();
    let spec = sandbox.join("spec");
    let origin = format!("http://127.0.0.1:{}/desk/", env_of(&calls[0], "EXPLORE_PORT"));
    let tail = |l: &str| l[l.find("/bombadil ").unwrap() + 1..].to_string();
    let store = c.state.parent().unwrap().join("explore/sendmeter");
    let (s, e) = (spec.display(), format!("{origin} {}/entry.ts", spec.display()));
    let fp = &known.fp;
    assert_eq!(
        calls.iter().map(|l| tail(l)).collect::<Vec<_>>(),
        [
            format!("bombadil browser test --chrome-variant headless-shell --reproduce {}/{fp}.bin --output-path {o}/replay-{fp}.bin --output-path-overwrite {e}", store.display()),
            format!("bombadil browser test --chrome-variant headless-shell --time-limit=12m --output-path {o}/explore.bin --output-path-overwrite {e}"),
            format!("bombadil browser shrink --chrome-variant headless-shell --trace {o}/explore.bin --property server5xx --time-limit=12m --output-path {o}/traces/shrink-{five}.bin --output-path-overwrite {e}"),
        ]
    );
    for l in &calls {
        assert_eq!(env_of(l, "CHROME"), format!("{s}/chrome"));
        assert!(
            !l.contains("FLEET_CONFIG") && !l.contains("DROVER_HOME") && !l.contains("FLEET_STATE"),
            "{l}"
        );
    }
    assert!(f.called(&format!(
        "curl -sf -o /dev/null --retry-all-errors --retry 120 --retry-delay 1 --retry-max-time 120 {origin}"
    )));
    assert!(
        !sandbox.exists(),
        "the sandbox, pack and browser wrapper go with the run"
    );
}

#[test]
fn the_pack_entry_and_browser_wrapper_are_what_bombadil_gets() {
    let d = tmpdir("explore-spec");
    let repo = checkout(&d, BLOCK);
    std::fs::write(repo.join(".drover/explore.ts"), "export {};\n").unwrap();
    let rc = parse(BLOCK).unwrap().unwrap();
    let sb = Sandbox::new(&d.join("box"), &rc, &Live::default()).unwrap();
    let t = Tools {
        bombadil: PathBuf::from("/opt/explore/bombadil"),
        chrome: PathBuf::from("/opt/explore/chrome-headless-shell"),
    };
    drover::explore::bombadil::Bombadil::new((&tools(), &t), &sb, &repo, "/desk/", &["[data-sign-out]".into()])
        .unwrap();
    let spec = d.join("box/spec");
    let entry = std::fs::read_to_string(spec.join("entry.ts")).unwrap();
    assert_eq!(
        entry,
        format!(
            "export * from \"./pack.ts\";\nexport * from \"{}/.drover/explore.ts\";\n",
            repo.display()
        )
    );
    let pack = std::fs::read_to_string(spec.join("pack.ts")).unwrap();
    for p in ["consoleError", "server5xx", "deadControl", "focusKept", "sheetCloses"] {
        assert!(pack.contains(&format!("export const {p} = ")), "{p}");
        assert!([
            "console-error",
            "server-5xx",
            "dead-control",
            "focus-kept",
            "sheet-closes"
        ]
        .contains(&drover::explore::bombadil::kebab(p).as_str()));
    }
    assert_eq!(
        std::fs::read_to_string(spec.join("skip.json")).unwrap(),
        "[\"[data-sign-out]\"]"
    );
    let wrapper = std::fs::read_to_string(spec.join("chrome")).unwrap();
    assert_eq!(
        wrapper,
        "#!/bin/sh\nexec '/opt/explore/chrome-headless-shell' '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1' \"$@\"\n"
    );
    assert_eq!(
        std::fs::metadata(spec.join("chrome")).unwrap().permissions().mode() & 0o777,
        0o755
    );
}

#[test]
fn explore_replay_exits_1_while_red_and_0_once_green_and_show_prints_the_trace() {
    let d = tmpdir("explore-replay");
    let c = ctx_lite(&d, &pinned(CONFIG));
    let exe = install(&c).unwrap().bombadil.display().to_string();
    let repo = checkout(&d, BLOCK);
    let at = repo.display().to_string();
    let v = parse_trace(&trace_golden()).unwrap().found.remove(0).1;
    let rec = stored(&c, &v);
    let fp8 = &rec.fp[..8];
    let red = tools().reply(&format!("{exe} trace --json"), &trace_golden());
    let (code, said) = run(&c, &red, &["explore", "sendmeter", "replay", fp8, "--at", &at]);
    assert_eq!(
        (code, said.as_str()),
        (
            1,
            format!("{} still red: sheet-closes at /desk/issue/:id#ask-:id\n", rec.fp).as_str()
        )
    );
    let tail = tool_lines(&red).pop().unwrap();
    let bin = Store::of(&c, "sendmeter").trace(&rec.fp);
    assert!(
        tail.contains(&format!(
            "/bombadil browser test --chrome-variant headless-shell --reproduce {} --output-path ",
            bin.display()
        )),
        "{tail}"
    );
    let first = trace_golden().lines().next().unwrap().to_string();
    let green = tools().reply(&format!("{exe} trace --json"), &first);
    let (code, said) = run(&c, &green, &["explore", "sendmeter", "replay", fp8, "--at", &at]);
    assert_eq!(
        (code, said.as_str()),
        (
            0,
            format!("{} green: sheet-closes at /desk/issue/:id#ask-:id\n", rec.fp).as_str()
        )
    );
    let (code, said) = run(&c, &Fake::default(), &["explore", "sendmeter", "show", fp8]);
    assert_eq!(code, 0, "{said}");
    assert_eq!(
        said,
        format!(
            "{} sheet-closes at /desk/issue/:id#ask-:id\nfirst seen in run 41 at 0123abc\nlast red in run 41 at 0123abc\ndetail: {}\n  1. tap button \"Open lane 3190\"\n  2. type \"hello\" into button \"Open lane 3190\"\n  3. press Escape\nreplay: drover explore sendmeter replay {fp8}\n",
            rec.fp, v.detail
        )
    );
    let (code, _) = run(&c, &Fake::default(), &["explore", "sendmeter", "show", "ffffffff"]);
    assert_eq!(code, 1);
}

#[test]
fn an_unsafe_bad_or_missing_recipe_or_a_missing_or_mismatched_tool_explores_nothing() {
    let d = tmpdir("explore-refuse");
    let c = ctx_lite(&d, &pinned(CONFIG));
    let t = install(&c).unwrap();
    let out = d.join("out").display().to_string();
    let live = c.state.parent().unwrap().display().to_string();
    let unsafe_block = BLOCK.replace("sleep 30", &format!("app --state {live}"));
    for (verify, want_code, said) in [
        (unsafe_block.as_str(), 3, "REFUSED EXPLORE_UNSAFE"),
        (
            "## Explore\n\n```toml\nkind = \"web\"\nport = 1\n```\n",
            2,
            "## Explore's toml block",
        ),
        ("# Verify\n", 2, "no explore recipe in "),
    ] {
        let repo = checkout(&d, verify);
        let f = tools();
        let (code, o) = run(
            &c,
            &f,
            &[
                "explore",
                "sendmeter",
                "run",
                "--out",
                &out,
                "--at",
                &repo.display().to_string(),
            ],
        );
        assert_eq!(code, want_code, "{o}");
        assert!(o.contains(said), "{o}");
        assert!(f.calls.borrow().is_empty(), "{:?}", f.calls.borrow());
    }
    let repo = checkout(&d, BLOCK);
    let explore = |c: &drover::Ctx, f: &Fake| {
        let at = repo.display().to_string();
        run(c, f, &["explore", "sendmeter", "run", "--out", &out, "--at", &at])
    };
    let missing = |c: &drover::Ctx| {
        drover::events::read(&c.state)
            .unwrap()
            .iter()
            .filter(|e| e.kind == "explore-tool-missing")
            .cloned()
            .collect::<Vec<_>>()
    };
    std::fs::write(&t.bombadil, "a swapped bombadil").unwrap();
    for _ in 0..2 {
        let f = tools();
        let (code, o) = explore(&c, &f);
        assert_eq!(code, 2, "{o}");
        assert!(
            o.starts_with("explore tools missing: bombadil 0.8.1 is not the pinned sha256\n"),
            "{o}"
        );
        assert!(tool_lines(&f).is_empty() && !f.called("curl"), "{:?}", f.calls.borrow());
    }
    let logged = missing(&c);
    assert_eq!(logged.len(), 1, "once per pinned version");
    assert_eq!(logged[0].str("card"), Some("r2"));
    assert_eq!(
        logged[0].val("missing"),
        &json!(["bombadil 0.8.1 is not the pinned sha256"])
    );

    let d2 = tmpdir("explore-refuse-unpinned");
    let c2 = ctx_lite(&d2, CONFIG);
    let f = tools();
    let (code, o) = explore(&c2, &f);
    assert_eq!(code, 2, "{o}");
    assert_eq!(
        o,
        "explore tools missing: bombadil is not pinned in [explore]; chrome-headless-shell is not pinned in [explore]\n"
    );
    assert!(f.calls.borrow().is_empty(), "{:?}", f.calls.borrow());
    let logged = missing(&c2);
    assert_eq!(logged.len(), 1);
    assert_eq!(
        logged[0].val("card"),
        &serde_json::Value::Null,
        "nothing pinned, nothing to install"
    );
}

const BOMBADIL: &str = "pinned bombadil 0.8.1";
const CHROME: &str = "pinned chrome-headless-shell zip";
const BOMBADIL_URL: &str = "https://github.com/antithesishq/bombadil/releases/download/v0.8.1/bombadil-aarch64-darwin";
const CHROME_URL: &str =
    "https://storage.googleapis.com/chrome-for-testing-public/159.0.8154.107/mac-arm64/chrome-headless-shell-mac-arm64.zip";

pub(crate) fn pinned(config: &str) -> String {
    format!(
        "{config}\n[explore.bombadil]\nversion = \"0.8.1\"\nurl = \"{BOMBADIL_URL}\"\nsha256 = \"{}\"\n\n[explore.chrome]\nversion = \"159.0.8154.107\"\nurl = \"{CHROME_URL}\"\nsha256 = \"{}\"\n",
        sha256(BOMBADIL.as_bytes()),
        sha256(CHROME.as_bytes())
    )
}

struct Net {
    fake: Fake,
    chrome: &'static str,
}

impl Net {
    fn new() -> Net {
        Net {
            fake: Fake::default()
                .reply("sh -c", "4242\n")
                .reply("curl ", "")
                .reply("unzip ", ""),
            chrome: CHROME,
        }
    }
}

impl Runner for Net {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        let at = |flag: &str| args.iter().skip_while(|a| *a != flag).nth(1).map(PathBuf::from);
        if let ("curl", Some(o)) = (prog, at("-o")) {
            let url = args.last().map(String::as_str).unwrap_or_default();
            std::fs::write(o, if url == BOMBADIL_URL { BOMBADIL } else { self.chrome })?;
        }
        if let ("unzip", Some(d)) = (prog, at("-d")) {
            let into = d.join("chrome-headless-shell-host");
            std::fs::create_dir_all(&into)?;
            std::fs::write(into.join("chrome-headless-shell"), "browser")?;
        }
        self.fake.run(prog, args)
    }
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .map(|l| l.iter().filter(|e| e.kind == kind).cloned().collect())
        .unwrap_or_default()
}

fn as_card(c: &drover::Ctx, id: &str, net: &Net) -> (i32, String) {
    drover::sim::env(vec![("DROVER_CARD".into(), id.into())]);
    let said = run(c, net, &["explore", "sendmeter", "install"]);
    drover::sim::env(vec![]);
    said
}

fn approve_and_start(c: &drover::Ctx, id: &str) -> anyhow::Result<()> {
    let (code, said) = run(c, &Net::new(), &["card", "approve", id]);
    anyhow::ensure!(code == 0, "card approve {id}: {said}");
    let started = Event::new(c.now, "sendmeter", None, "run-started", json!({"id": id, "pid": 4242}));
    append(&c.state, &started)
}

pub(crate) fn install(c: &drover::Ctx) -> anyhow::Result<Tools> {
    let (code, said) = run(c, &Net::new(), &["explore", "sendmeter", "install"]);
    anyhow::ensure!(code == 0, "explore install: {said}");
    let card = kinds(c, "run-card").pop();
    let id = card.as_ref().and_then(|e| e.str("id")).unwrap_or_default().to_string();
    approve_and_start(c, &id)?;
    let (code, said) = as_card(c, &id, &Net::new());
    anyhow::ensure!(code == 0, "explore install as card {id}: {said}");
    installed(c, &Config::load(&c.config)?).map_err(|m| anyhow::anyhow!(m.join("; ")))
}

#[test]
fn explore_install_posts_one_owner_card_and_installs_only_as_that_card_approved() {
    let d = tmpdir("explore-install");
    let c = ctx_lite(&d, &pinned(CONFIG));
    let net = Net::new();
    let (code, said) = run(&c, &net, &["explore", "sendmeter", "install"]);
    assert_eq!(code, 0, "{said}");
    assert!(
        said.contains("bombadil 0.8.1 is not installed; chrome-headless-shell 159.0.8154.107 is not installed"),
        "{said}"
    );
    assert!(
        said.contains("posted run card r1: `drover explore sendmeter install` installs them once the owner approves"),
        "{said}"
    );
    let card = kinds(&c, "run-card").pop().unwrap();
    assert_eq!(card.str("cmd"), Some("drover explore sendmeter install"));
    let blast = card.str("blast").unwrap();
    assert!(blast.contains(BOMBADIL_URL) && blast.contains(CHROME_URL), "{blast}");
    assert!(blast.contains("explore-tools"), "{blast}");
    let (code, said) = run(&c, &net, &["explore", "sendmeter", "install"]);
    assert_eq!(
        (code, said.as_str()),
        (
            0,
            "run card r1 already asks the owner to run `drover explore sendmeter install`\n"
        )
    );
    let (code, said) = as_card(&c, "r1", &net);
    assert_eq!(code, 0, "{said}");
    assert_eq!(kinds(&c, "run-card").len(), 1);
    assert!(
        !net.fake.called("curl"),
        "an unapproved card installs nothing: {:?}",
        net.fake.calls.borrow()
    );

    approve_and_start(&c, "r1").unwrap();
    let (code, said) = as_card(&c, "r1", &net);
    assert_eq!(code, 0, "{said}");
    assert_eq!(
        said,
        "installed bombadil 0.8.1\ninstalled chrome-headless-shell 159.0.8154.107\n"
    );
    let curls: Vec<String> = net
        .fake
        .calls
        .borrow()
        .iter()
        .filter(|l| l.starts_with("curl "))
        .cloned()
        .collect();
    let root = d.join("state/explore-tools");
    assert_eq!(
        curls,
        [
            format!("curl -fsSL --proto =https -o {}/bombadil-0.8.1.part/bombadil {BOMBADIL_URL}", root.display()),
            format!(
                "curl -fsSL --proto =https -o {}/chrome-headless-shell-159.0.8154.107.part/chrome-headless-shell.zip {CHROME_URL}",
                root.display()
            ),
        ]
    );
    let t = installed(&c, &Config::load(&c.config).unwrap()).unwrap();
    assert_eq!(t.bombadil, root.join("bombadil-0.8.1/bombadil"));
    assert_eq!(
        t.chrome,
        root.join("chrome-headless-shell-159.0.8154.107/chrome-headless-shell-host/chrome-headless-shell")
    );
    assert!(!root.join("chrome-headless-shell-159.0.8154.107.part").exists());

    let (code, said) = as_card(&c, "r1", &net);
    assert_eq!(code, 0, "{said}");
    assert!(said.starts_with("explore tools ready: "), "{said}");
    assert_eq!(net.fake.count("curl "), 2, "a second run downloads nothing");
}

#[test]
fn a_download_off_its_pinned_sha256_installs_nothing() {
    let d = tmpdir("explore-install-sha");
    let c = ctx_lite(&d, &pinned(CONFIG));
    let (code, said) = run(&c, &Net::new(), &["explore", "sendmeter", "install"]);
    assert_eq!(code, 0, "{said}");
    approve_and_start(&c, "r1").unwrap();
    let net = Net {
        chrome: "a swapped zip",
        ..Net::new()
    };
    let (code, said) = as_card(&c, "r1", &net);
    assert_ne!(code, 0, "{said}");
    assert!(
        said.contains(&format!("has sha256 {}, not the pinned", sha256(b"a swapped zip"))),
        "{said}"
    );
    assert!(!net.fake.called("unzip"), "a bad download is never unpacked");
    let missing = installed(&c, &Config::load(&c.config).unwrap()).unwrap_err();
    assert_eq!(missing, ["chrome-headless-shell 159.0.8154.107 is not installed"]);
    let root = d.join("state/explore-tools");
    assert!(
        !root.join("chrome-headless-shell-159.0.8154.107").exists()
            && !root.join("chrome-headless-shell-159.0.8154.107.part").exists()
    );
}

#[test]
fn explore_pins_are_checked_where_fleet_toml_is_read() {
    let bad = format!("{CONFIG}\n[explore.bombadil]\nversion = \"0.8.1\"\nsha256 = \"ABC\"\n");
    assert!(format!("{:#}", Config::parse(&bad).unwrap_err()).contains("a sha256 is 64 lowercase hex digits"));
    let url = format!(
        "{CONFIG}\n[explore.chrome]\nversion = \"1/../x\"\nsha256 = \"{}\"\n",
        sha256(b"")
    );
    assert!(format!("{:#}", Config::parse(&url).unwrap_err()).contains("a version is letters, digits"));
    let http = pinned(CONFIG).replace("url = \"https://github", "url = \"http://github");
    assert!(format!("{:#}", Config::parse(&http).unwrap_err()).contains("a url is https://"));
    let other = pinned(CONFIG).replace("version = \"0.8.1\"", "version = \"0.9.0\"");
    let d = tmpdir("explore-pin-version");
    let c = ctx_lite(&d, &other);
    let missing = installed(&c, &Config::load(&c.config).unwrap()).unwrap_err();
    assert_eq!(missing[0], "[explore] pins bombadil 0.9.0 but the adapter speaks 0.8.1");
    assert_eq!(Config::parse(CONFIG).unwrap().explore, drover::explore::Pins::default());
}

#[test]
fn drovers_own_recipe_serves_the_demo_on_scratch_state() {
    let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.drover/verify.md")).unwrap();
    let rc = parse(&text).unwrap().unwrap();
    let Recipe::Web { seed, start, url, .. } = &rc else {
        panic!("{rc:?}")
    };
    assert_eq!(url, "/desk");
    assert!(seed.contains("\"$EXPLORE_STATE\""), "{seed}");
    for want in [
        "serve --demo",
        "127.0.0.1:$EXPLORE_PORT",
        "FLEET_STATE=\"$EXPLORE_STATE/",
    ] {
        assert!(start.contains(want), "{start}");
    }
    let live = Live {
        dirs: vec![
            drover::config::home().join(".local/share/drover"),
            drover::config::home().join(".config/drover"),
        ],
        ports: vec![7777, 7778],
    };
    check(&rc, &live).unwrap();
}

struct Short(PathBuf);

impl Drop for Short {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

struct KillOnDrop(std::process::Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

#[test]
fn a_demo_serve_runs_no_command_and_opens_no_shed_socket() {
    use std::io::{BufRead, BufReader};
    let d = tmpdir("explore-demo");
    let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo");
    let before = std::fs::read(demo.join("events.jsonl")).unwrap();
    let state = d.join("state");
    let cp = std::process::Command::new("cp")
        .arg("-R")
        .arg(demo.join("."))
        .arg(&state)
        .status()
        .unwrap();
    assert!(cp.success());
    let short = Short(PathBuf::from(format!("/tmp/fleet-test-dh-{}", std::process::id())));
    let (home, run_dir, ran) = (short.0.join("h"), short.0.join("r"), d.join("ran.log"));
    let sock = if cfg!(target_os = "macos") {
        home.join("Library/Caches/shed/shed.sock")
    } else {
        run_dir.join("shed.sock")
    };
    std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&run_dir).unwrap();
    let shed = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    shed.set_nonblocking(true).unwrap();
    let bin = d.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for p in [
        "sh",
        "git",
        "gh",
        "shed",
        "hostname",
        "ps",
        "curl",
        "tmux",
        "kill",
        "lsof",
        "launchctl",
        "sysctl",
        "vm_stat",
        "df",
        "du",
        "pgrep",
        "uptime",
        "top",
        "security",
        "open",
        "osascript",
        "nohup",
        "claude",
        "drover",
    ] {
        let f = bin.join(p);
        std::fs::write(&f, format!("#!/bin/sh\necho \"$0 $*\" >> '{}'\n", ran.display())).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let c = drover::Ctx {
        config: state.join("fleet.toml"),
        state: state.join("events.jsonl"),
        worktrees: d.join("worktrees"),
        exe: "/opt/drover/bin/drover".into(),
        now: 1_793_500_000,
        home: state.clone(),
    };
    let cookie = pair(
        &drover_serve::Server::new(&c, &Fake::default(), Some("127.0.0.1:7777".into())),
        &c,
        "Mozilla/5.0 (iPhone)",
        c.now,
    );
    let mut child = std::process::Command::new(serve_bin())
        .args(["--demo", "--addr", "127.0.0.1:0"])
        .env_clear()
        .env("FLEET_CONFIG", &c.config)
        .env("FLEET_STATE", &c.state)
        .env("FLEET_WORKTREES", &c.worktrees)
        .env("DROVER_HOME", &c.home)
        .env("HOME", &home)
        .env("XDG_RUNTIME_DIR", &run_dir)
        .env("TMPDIR", &d)
        .env("PATH", &bin)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut err = BufReader::new(child.stderr.take().unwrap());
    let child = KillOnDrop(child);
    let mut first = String::new();
    err.read_line(&mut first).unwrap();
    let addr = first
        .trim()
        .strip_prefix("drover serve: demo on http://")
        .unwrap_or_else(|| panic!("{first}"))
        .trim_end_matches('/')
        .to_string();
    std::thread::spawn(move || for _ in err.lines() {});
    let get = |path: &str| {
        http(
            &addr,
            &format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\n{cookie}Connection: close\r\n\r\n"),
        )
    };
    let desk = get("/desk");
    assert!(desk.starts_with("HTTP/1.1 200"), "{desk}");
    let lanes = get("/api/v1/state");
    assert!(
        lanes.starts_with("HTTP/1.1 200") && lanes.contains("acme-web"),
        "{lanes}"
    );
    let needs = get("/api/v1/needs");
    let needs: serde_json::Value = serde_json::from_str(needs.split_once("\r\n\r\n").unwrap().1).unwrap();
    let body = format!("fleet=acme-web&mtime={}", needs["mtime"].as_str().unwrap());
    let res = http(
        &addr,
        &format!(
            "POST /api/v1/pause HTTP/1.1\r\nHost: {addr}\r\n{cookie}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    assert!(res.starts_with("HTTP/1.1 200"), "{res}");
    drop(child);
    let paused = drover::events::read(&c.state)
        .unwrap()
        .iter()
        .any(|e| e.kind == "pause" && e.fleet == "acme-web");
    assert!(paused, "the tap reached the scratch copy's log");
    assert_eq!(
        std::fs::read(demo.join("events.jsonl")).unwrap(),
        before,
        "demo/ is never written"
    );
    let ran = std::fs::read_to_string(&ran).unwrap_or_default();
    assert!(ran.is_empty(), "the demo serve ran a real command:\n{ran}");
    let opened = shed.accept().map(|_| ()).map_err(|e| e.kind());
    assert_eq!(
        opened,
        Err(std::io::ErrorKind::WouldBlock),
        "the demo serve opened the shed socket"
    );
}

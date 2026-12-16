use crate::common;
use common::*;
use drover::explore::bombadil::parse as parse_trace;
use drover::explore::fp::fingerprint;
use drover::explore::recipe::{check, parse, Live, Recipe};
use drover::explore::run::{Action, Replayed, RunResult, Target, Violation};
use drover::explore::sandbox::Sandbox;
use drover::explore::store::{Filing, Store, TraceRecord};
use drover::gate::Refusal;
use drover::runner::{Real, Runner};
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
    Fake::default()
        .reply("bombadil --version", "bombadil 0.8.1\n")
        .reply("curl ", "")
        .reply("env -i", "")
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
        .filter(|l| l.starts_with("env -i") && l.contains(" bombadil "))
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
    let c = ctx_lite(&d, CONFIG);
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
            &format!("bombadil trace --json {o}/replay-{}.bin", known.fp),
            &trace_golden(),
        )
        .reply(&format!("bombadil trace --json {o}/explore.bin"), &trace_golden())
        .reply(&format!("bombadil trace --json {o}/traces/shrink-{five}.bin"), &shrunk)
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
    let tail = |l: &str| l[l.find(" bombadil ").unwrap() + 1..].to_string();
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
    drover::explore::bombadil::Bombadil::new(&tools(), &sb, &repo, "/desk/", &["[data-sign-out]".into()]).unwrap();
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
        "#!/bin/sh\nexec chrome-headless-shell '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1' \"$@\"\n"
    );
    assert_eq!(
        std::fs::metadata(spec.join("chrome")).unwrap().permissions().mode() & 0o777,
        0o755
    );
}

#[test]
fn explore_replay_exits_1_while_red_and_0_once_green_and_show_prints_the_trace() {
    let d = tmpdir("explore-replay");
    let c = ctx_lite(&d, CONFIG);
    let repo = checkout(&d, BLOCK);
    let at = repo.display().to_string();
    let v = parse_trace(&trace_golden()).unwrap().found.remove(0).1;
    let rec = stored(&c, &v);
    let fp8 = &rec.fp[..8];
    let red = tools().reply("bombadil trace --json", &trace_golden());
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
            " bombadil browser test --chrome-variant headless-shell --reproduce {} --output-path ",
            bin.display()
        )),
        "{tail}"
    );
    let first = trace_golden().lines().next().unwrap().to_string();
    let green = tools().reply("bombadil trace --json", &first);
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
fn an_unsafe_bad_or_missing_recipe_or_an_unpinned_bombadil_explores_nothing() {
    let d = tmpdir("explore-refuse");
    let c = ctx_lite(&d, CONFIG);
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
    let f = Fake::default()
        .reply("bombadil --version", "bombadil 0.7.10\n")
        .reply("curl ", "")
        .reply("env -i", "");
    let (code, _) = run(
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
    assert_eq!(code, 1);
    assert!(tool_lines(&f).is_empty(), "{:?}", f.calls.borrow());
}

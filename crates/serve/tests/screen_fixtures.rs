use crate::common;
use common::*;
use drover::Ctx;
use drover_serve::Server;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const SEED: &str = "demo";
const SHEETS: [&str; 8] = [
    "/screens/workflow",
    "/screens/issue?repo=acme-api&issue=21",
    "/screens/hot?repo=acme-api&issue=21",
    "/screens/verdict?repo=acme-web&issue=36&seq=4",
    "/screens/ask?seq=33",
    "/screens/backlog?repo=acme-web",
    "/screens/queue/done?repo=acme-web",
    "/screens/drive-health",
];

const DESK: &str = "desk";

fn desk_views() -> Vec<String> {
    let layout: Value = serde_json::from_str(include_str!("../../../assets/desk/layout.json")).unwrap();
    let mut out = vec![];
    let mut todo = vec![&layout];
    while let Some(v) = todo.pop() {
        match v {
            Value::Object(m) => {
                if m.get("type").and_then(Value::as_str) == Some("screen") {
                    out.push(m["path"].as_str().unwrap().to_string());
                }
                todo.extend(m.values());
            }
            Value::Array(a) => todo.extend(a),
            _ => {}
        }
    }
    out.extend([
        "/screens/desk/backlog/board".into(),
        "/screens/desk/backlog/graph".into(),
        "/screens/desk/issues?view=queued".into(),
        "/screens/desk/issues?view=done".into(),
        "/screens/desk/commands?q=41".into(),
    ]);
    out.sort();
    out.dedup();
    out
}

fn demo_ctx(d: &Path) -> Ctx {
    let demo = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../demo"));
    let mut dirs = vec![demo.clone()];
    while let Some(dir) = dirs.pop() {
        std::fs::create_dir_all(d.join(dir.strip_prefix(&demo).unwrap())).unwrap();
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                dirs.push(p);
            } else {
                std::fs::copy(&p, d.join(p.strip_prefix(&demo).unwrap())).unwrap();
            }
        }
    }
    Ctx {
        config: d.join("fleet.toml"),
        state: d.join("events.jsonl"),
        worktrees: d.join("wt"),
        exe: "drover".into(),
        now: 1,
        home: d.join("home"),
    }
}

fn name(path: &str) -> String {
    let p = path.trim_start_matches("/screens/").replace(['/', '?', '&', '='], "-");
    format!("{p}.{SEED}.json")
}

fn built() -> BTreeMap<String, String> {
    let d = tmpdir("screen-fixtures");
    let c = demo_ctx(&d);
    let r = Fake::default();
    drover_serve::export(&c, &r, &d.join("site"), true).unwrap();
    let mut out = BTreeMap::new();
    let mut dirs = vec![d.join("site/screens")];
    while let Some(dir) = dirs.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                dirs.push(p);
            } else if p.file_name().is_some_and(|f| f == "index.html") {
                let rel = p.parent().unwrap().strip_prefix(d.join("site")).unwrap();
                if ["screens/desk", "screens/gates"].iter().any(|v| rel.starts_with(v)) {
                    continue;
                }
                let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
                out.insert(format!("/{}", rel.to_string_lossy()), v);
            }
        }
    }
    let now = std::fs::read_to_string(&c.state)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["ts"].as_u64().unwrap())
        .max()
        .unwrap()
        + 60;
    let c = Ctx { now, ..c };
    let issue = r#"{"number": 51, "title": "Dark mode for the settings page", "state": "OPEN", "created": "2026-10-01T00:00:00Z", "updated": "2026-10-02T00:00:00Z", "labels": ["ui"], "ac": true, "pr": false}"#;
    let gh = Fake::default().once("gh api graphql", 0, &format!("{issue}\n"));
    let cfg = drover::config::Config::load(&c.config).unwrap();
    drover::gh::backlog(&c, &gh, cfg.fleet("acme-web").unwrap(), "acme-web").unwrap();
    let s = Server::new(&c, &r, Some("demo".into()));
    for path in SHEETS {
        let res = String::from_utf8_lossy(&s.respond(&format!("GET {path} HTTP/1.1\r\nHost: demo\r\n\r\n"), now))
            .into_owned();
        let (head, body) = res.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200"), "{path}: {res}");
        out.insert(path.to_string(), serde_json::from_str(body).unwrap());
    }
    let mut files: BTreeMap<String, String> = out
        .into_iter()
        .filter(|(_, v)| matches!(v["type"].as_str(), Some("screen" | "sheet")))
        .map(|(p, v)| (name(&p), serde_json::to_string_pretty(&v).unwrap() + "\n"))
        .collect();
    for path in desk_views() {
        let res = String::from_utf8_lossy(&s.respond(&format!("GET {path} HTTP/1.1\r\nHost: demo\r\n\r\n"), now))
            .into_owned();
        let (head, body) = res.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200"), "/desk view {path}: {res}");
        let v = match serde_json::from_str(body).unwrap() {
            Value::Array(blocks) => {
                serde_json::json!({ "type": "screen", "id": path.trim_start_matches("/screens/").replace('/', "-"), "title": path, "blocks": blocks })
            }
            v => v,
        };
        assert!(
            matches!(v["type"].as_str(), Some("screen" | "sheet")),
            "/desk view {path} is no screen: {body}"
        );
        files.insert(
            format!("{DESK}/{DESK}-{}", name(&path)),
            serde_json::to_string_pretty(&v).unwrap() + "\n",
        );
    }
    files
}

fn fixtures(dir: &Path) -> BTreeMap<String, String> {
    let mut have = BTreeMap::new();
    for sub in ["", DESK] {
        for e in std::fs::read_dir(dir.join(sub)).unwrap() {
            let p = e.unwrap().path();
            if p.is_file() {
                let f = p.strip_prefix(dir).unwrap().to_string_lossy().into_owned();
                have.insert(f, std::fs::read_to_string(&p).unwrap());
            }
        }
    }
    have
}

#[test]
fn every_served_screen_has_a_fixture_its_builder_writes_today() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/screens");
    let want = built();
    if std::env::var_os("BLESS").is_some() {
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join(DESK)).unwrap();
        for (f, body) in &want {
            std::fs::write(dir.join(f), body).unwrap();
        }
    }
    let have = fixtures(&dir);
    let names = |m: &BTreeMap<String, String>| m.keys().cloned().collect::<Vec<_>>();
    assert_eq!(names(&have), names(&want), "fixtures/screens: rerun with BLESS=1");
    for (f, body) in &want {
        assert_eq!(&have[f], body, "fixtures/screens/{f} is stale: rerun with BLESS=1");
    }
    let served = [
        "queue",
        "lanes",
        "lanes-",
        "events",
        "fleets",
        "notify",
        "workflow",
        "drive-health",
        "scene",
        "hot-",
        "issue-",
        "verdict-",
        "backlog-",
        "queue-done-",
        "ask-",
        "hosts",
        "threads",
    ];
    for s in served {
        assert!(
            want.keys().any(|f| f.starts_with(s)),
            "no fixture for /screens/{s}: {:?}",
            names(&want)
        );
    }
}

#[test]
fn every_desk_view_has_a_fixture_on_core_kinds_only() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let guard: Value = serde_json::from_str(&std::fs::read_to_string(dir.join(".blocks/guard.json")).unwrap()).unwrap();
    assert!(
        guard["screens"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s == "fixtures/screens/desk"),
        ".blocks/guard.json checks no /desk fixture: {guard}"
    );
    let kinds: Vec<&str> = guard["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k.as_str().unwrap())
        .collect();
    assert!(
        kinds.is_empty(),
        "/desk draws core kinds only, the guard allows {kinds:?}"
    );
    let have = fixtures(&dir.join("fixtures/screens"));
    let errors = |v: &Value| {
        blocks::guard::lint(&blocks::Built::new(v.clone()), &kinds)
            .into_iter()
            .filter(|s| blocks::guard::rule(&s.rule).is_some_and(|r| r.severity == blocks::guard::Severity::Error))
            .map(|s| s.rule)
            .collect::<Vec<_>>()
    };
    let hatches = |v: &Value| blocks::guard::hatches(&blocks::Built::new(v.clone()), &kinds);
    let foreign = |v: &Value| {
        blocks::Built::new(v.clone())
            .check(&kinds)
            .into_iter()
            .filter(|f| matches!(f, blocks::Fault::Unknown { .. }))
            .count()
    };
    for view in desk_views() {
        let f = format!("{DESK}/{DESK}-{}", name(&view));
        let body = have
            .get(&f)
            .unwrap_or_else(|| panic!("/desk view {view} has no fixture {f}: rerun with BLESS=1"));
        let v: Value = serde_json::from_str(body).unwrap();
        assert_eq!(foreign(&v), 0, "{f}: /desk draws core kinds only");
        assert_eq!(hatches(&v), vec![], "{f}: /desk draws no island, web view or app kind");
        let with = |block: Value| {
            let mut v = v.clone();
            v["blocks"].as_array_mut().unwrap().push(block);
            v
        };
        let custom = with(serde_json::json!({ "type": "desk-own", "id": "own" }));
        assert_eq!(foreign(&custom), 1, "{f}: a custom kind passed as core");
        assert!(
            errors(&custom).len() > errors(&v).len(),
            "{f}: a custom kind passed the guard"
        );
        let island = with(serde_json::json!({
            "type": "island", "id": "own", "name": "own", "src": "own.js", "size": { "h": 100 }
        }));
        assert!(!hatches(&island).is_empty(), "{f}: an island passed the guard");
    }
}

use crate::common;
use common::g as git;
use common::*;
use drover::code::{cached, Size};
use drover::runner::{Out, Real, Runner};
use drover_serve::Server;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const ADDR: &str = "127.0.0.1:7777";

struct RealGit(Fake);
impl Runner for RealGit {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        if prog == "git" {
            return Real.run(prog, args);
        }
        self.0.run(prog, args)
    }
    fn sleep(&self, _: u64) {}
}

const BASE: [(&str, &str); 5] = [
    ("src/main.rs", "fn main() {\n    run();\n}\n"),
    ("web/app.ts", "export const a = 1;\nexport const b = 2;\n"),
    ("README.md", "# x\n"),
    ("Makefile", "all:\n\ttrue\n"),
    (".drover/arch.toml", "generated = [\"gen/*.ts\"]\ngenerate = \"true\"\n"),
];

fn commit(origin: &Path, files: &[(&str, &[u8])]) -> String {
    for (p, body) in files {
        std::fs::create_dir_all(origin.join(p).parent().unwrap()).unwrap();
        std::fs::write(origin.join(p), body).unwrap();
    }
    git(origin, &["add", "-A"]);
    git(origin, &["commit", "-qm", "c"]);
    git(origin, &["rev-parse", "HEAD"])
}

fn fixture(name: &str, extra: &[(&str, &[u8])]) -> (drover::Ctx, PathBuf) {
    let d = tmpdir(name);
    let origin = d.join("origin");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "-q", "-b", "staging"]);
    let base: Vec<(&str, &[u8])> = BASE.iter().map(|(p, b)| (*p, b.as_bytes())).collect();
    commit(&origin, &[&base[..], extra].concat());
    git(&d, &["clone", "-q", origin.to_str().unwrap(), "local"]);
    let cfg = CONFIG.replace("/tmp/does-not-matter/sendmeter", d.join("local").to_str().unwrap());
    (ctx(&d, &cfg), origin)
}

fn count(c: &drover::Ctx) -> Size {
    let (code, out) = run(c, &RealGit(Fake::default()), &["code-count", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    cached(c, "sendmeter").unwrap()
}

fn base_size(sha: &str) -> Size {
    Size {
        sha: sha.into(),
        total_lines: 10,
        by_language: [
            ("rust", 3),
            ("typescript", 2),
            ("markdown", 1),
            ("other", 2),
            ("toml", 2),
        ]
        .into_iter()
        .map(|(l, n)| (l.to_string(), n))
        .collect(),
    }
}

#[test]
fn a_count_matches_the_fixtures_known_line_totals_by_language() {
    let (c, origin) = fixture("code-base", &[]);
    let head = git(&origin, &["rev-parse", "HEAD"]);
    assert_eq!(count(&c), base_size(&head));
}

#[test]
fn a_new_integration_head_is_counted_at_its_sha() {
    let (c, origin) = fixture("code-moved", &[]);
    count(&c);
    let head = commit(&origin, &[("src/lib.rs", b"pub fn x() {}\n")]);
    let mut want = base_size(&head);
    want.total_lines += 1;
    *want.by_language.get_mut("rust").unwrap() += 1;
    assert_eq!(count(&c), want);
}

fn left_out(name: &str, path: &str, body: &[u8]) {
    let (c, origin) = fixture(name, &[(path, body)]);
    let head = git(&origin, &["rev-parse", "HEAD"]);
    assert_eq!(count(&c), base_size(&head), "{path} is not counted");
}

#[test]
fn a_generated_file_is_not_counted() {
    left_out(
        "code-generated",
        "gen/api.ts",
        b"export type A = 1;\nexport type B = 2;\n",
    );
}

#[test]
fn a_lock_file_is_not_counted() {
    left_out(
        "code-lock",
        "Cargo.lock",
        b"[[package]]\nname = \"x\"\nversion = \"1.0.0\"\n",
    );
}

#[test]
fn a_vendored_file_is_not_counted() {
    left_out("code-vendored", "vendor/dep/lib.rs", b"pub fn dep() {}\n\n");
}

#[test]
fn build_output_is_not_counted() {
    left_out("code-build", "web/dist/app.js", b"var a = 1;\nvar b = 2;\n");
}

#[test]
fn a_binary_file_is_not_counted() {
    left_out("code-binary", "logo.png", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\n\n");
}

fn state(c: &drover::Ctx) -> Value {
    let fake = Fake::default();
    let s = Server::new(c, &fake, Some(ADDR.into()));
    let r = format!("GET /api/v1/state HTTP/1.1\r\nHost: {ADDR}\r\nContent-Length: 0\r\n\r\n");
    let res = String::from_utf8_lossy(&s.respond(&r, c.now)).into_owned();
    serde_json::from_str(res.split_once("\r\n\r\n").unwrap().1).unwrap()
}

#[test]
fn api_state_lists_each_fleets_code_null_before_its_first_count() {
    let (c, origin) = fixture("code-api", &[]);
    assert_eq!(state(&c)["fleets"][0]["code"], Value::Null);
    count(&c);
    let head = git(&origin, &["rev-parse", "HEAD"]);
    assert_eq!(
        state(&c)["fleets"][0]["code"],
        json!({"sha": head, "total_lines": 10, "by_language": {"markdown": 1, "other": 2, "rust": 3, "toml": 2, "typescript": 2}})
    );
}

fn tick_starts(c: &drover::Ctx) -> bool {
    let r = RealGit(Fake::default().reply("sh -c nohup", "4242\n"));
    let cfg = drover::config::Config::load(&c.config).unwrap();
    drover::code::tick(c, &cfg, &r, &mut Vec::new());
    r.0.called("sh -c nohup '/opt/drover/bin/drover' code-count sendmeter ")
}

#[test]
fn tick_starts_a_count_on_first_sight_and_after_a_merge_moves_the_head_only() {
    let (c, origin) = fixture("code-tick", &[]);
    assert!(tick_starts(&c), "first sight");
    count(&c);
    assert!(!tick_starts(&c), "head unchanged");
    let merged = commit(&origin, &[("src/lib.rs", b"pub fn x() {}\n")]);
    git(&origin.with_file_name("local"), &["fetch", "-q"]);
    assert!(tick_starts(&c), "head moved");
    assert_eq!(count(&c).sha, merged);
    assert!(!tick_starts(&c), "counted at the new head");
}

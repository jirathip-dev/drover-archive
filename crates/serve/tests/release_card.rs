use crate::common::*;
use crate::promote::{clear_lane, env_lock, events_of, local_config};
use crate::release::{
    install_pre_receive_recorder, pass_ci_and_verdict, record_fail, setup_repo, solo_repo, start_patch,
};
use drover::config::Config;
use drover::events::{append, fold, read, Event};
use drover::runner::{Out, Real, Runner};
use drover::shed::Shed;
use drover_serve::Server;
use serde_json::{json, Value};

pub(crate) const ADDR: &str = "127.0.0.1:7777";

pub(crate) struct GitReal(pub(crate) OnShed);

impl Runner for GitReal {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        if prog == "git" {
            return Real.run(prog, args);
        }
        self.0.run(prog, args)
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        if prog == "git" {
            return Real.run_in(prog, args, input);
        }
        self.0.run_in(prog, args, input)
    }
    fn shed(&self) -> Option<Shed> {
        self.0.shed()
    }
}

fn card(s: &Server, c: &drover::Ctx, cookie: &str, n: u64) -> Value {
    by_id(s, c, cookie, &format!("nhc-sendmeter-{n}"))
}

pub(crate) fn by_id(s: &Server, c: &drover::Ctx, cookie: &str, id: &str) -> Value {
    let res = String::from_utf8_lossy(&s.respond(
        &format!("GET /screens/cards HTTP/1.1\r\nHost: {ADDR}\r\n{cookie}\r\n"),
        c.now,
    ))
    .into_owned();
    let all: Value = serde_json::from_str(res.split_once("\r\n\r\n").unwrap().1).unwrap();
    all.as_array()
        .unwrap()
        .iter()
        .find(|k| k["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("no card {id}: {all}"))
}

fn choice(k: &Value) -> &Value {
    k["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["type"] == "choice")
        .unwrap()
}

pub(crate) fn options(k: &Value) -> Vec<&str> {
    let opts = choice(k)["options"].as_array().unwrap();
    opts.iter().map(|o| o["value"].as_str().unwrap()).collect()
}

fn tap(s: &Server, c: &drover::Ctx, cookie: &str, (n, pick, other): (u64, &str, &str)) -> String {
    let body = json!({"screen": "cards", "block": format!("nh-sendmeter-{n}"), "action": "needs-human",
        "values": {"fleet": "sendmeter", "issue": n, "choice": pick, "other": other}})
    .to_string();
    let req = format!(
        "POST /action HTTP/1.1\r\nHost: {ADDR}\r\n{cookie}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    String::from_utf8_lossy(&s.respond(&req, c.now)).into_owned()
}

#[test]
fn a_halted_bump_card_names_the_halt_and_its_resume_runs_the_release_resume() {
    let _g = env_lock();
    clear_lane();
    let repo = solo_repo("rel-card-resume");
    let c = ctx(&repo.dir, &local_config(&repo.forge, &repo.work, "", ""));
    let (issue, head) = start_patch(&c, &repo.forge);
    record_fail(&c, &repo.dir, issue, &head, "FAIL\n\nNeeds fix.\n");
    let st = &fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), issue)];
    assert_eq!(st.state, "needs-human");

    let r = GitReal(OnShed::new(Fake::default()));
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "", c.now);
    let k = card(&s, &c, &cookie, issue);
    assert_eq!(options(&k), ["resume", "abort"], "{k}");
    assert!(
        choice(&k)["other"].is_null(),
        "no force resume off a guarded promote: {k}"
    );
    let text = k["blocks"][0]["markdown"].as_str().unwrap();
    assert!(text.starts_with("**REV_FAIL: "), "{k}");
    assert!(text.contains("drover release sendmeter resume"), "{k}");
    assert_eq!(k["fold"]["main"]["value"], "resume", "{k}");
    let all = k.to_string();
    assert!(
        !all.contains("start lane") && !all.contains("one more round") && !all.contains("\"extend\""),
        "{k}"
    );

    let res = tap(&s, &c, &cookie, (issue, "force resume", "why"));
    assert!(res.contains("REFUSED BAD_VALUE"), "{res}");
    assert!(events_of(&c, "cut-resumed").is_empty());

    let res = tap(&s, &c, &cookie, (issue, "resume", ""));
    assert!(res.starts_with("HTTP/1.1 200"), "{res}");
    let resumed = events_of(&c, "cut-resumed");
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].str("step"), Some("bump-pr"));
}

#[test]
fn a_guarded_promote_halt_offers_force_resume_only_with_a_reason() {
    let mut c = ctx(&tmpdir("rel-card-force"), CONFIG);
    c.now = 1_000_000;
    let ev = |kind: &str, d: Value| append(&c.state, &Event::new(10, "sendmeter", Some(12), kind, d)).unwrap();
    ev(
        "cut-started",
        json!({"channel": "stable", "bump": "patch", "prev": "0.2.4", "next": "0.2.5", "tag": "v0.2.5",
            "branch": "release/v0.2.5", "pr": 34, "sha": "1".repeat(40)}),
    );
    ev(
        "cut-resumed",
        json!({"step": "promote", "sha": "2".repeat(40), "by": "owner"}),
    );
    let why = "no green promotion run at 2222222; rerun `drover release sendmeter resume` once green";
    ev(
        "cut-failed",
        json!({"tag": "v0.2.5", "step": "promote", "code": "PROMOTE_BLOCKED", "reason": why}),
    );
    ev(
        "needs-human",
        json!({"code": "ROW_ESCALATED", "reason": "issue/bump/no-pr: "}),
    );

    let r = OnShed::new(Fake::default());
    let s = Server::new(&c, &r, Some(ADDR.into()));
    let cookie = pair(&s, &c, "", c.now);
    let k = card(&s, &c, &cookie, 12);
    assert_eq!(options(&k), ["resume"], "{k}");
    assert_eq!(choice(&k)["other"]["for"], "force resume", "{k}");
    let text = k["blocks"][0]["markdown"].as_str().unwrap();
    assert_eq!(text, format!("**PROMOTE_BLOCKED: {why}**"), "{k}");

    let res = tap(&s, &c, &cookie, (12, "force resume", "  "));
    assert!(
        res.contains("REFUSED BAD_VALUE") && res.contains("needs a reason"),
        "{res}"
    );
    let res = tap(&s, &c, &cookie, (12, "abort", ""));
    assert!(res.contains("REFUSED BAD_VALUE"), "merged: no abort: {res}");
    assert!(events_of(&c, "cut-resumed").len() == 1 && events_of(&c, "cut-aborted").is_empty());
}

#[test]
fn the_cards_force_resume_with_a_reason_promotes_past_the_guard_and_logs_the_override() {
    let _g = env_lock();
    clear_lane();
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"solo\"\nversion = \"0.2.4\"\nedition = \"2021\"\n",
        ),
        (".drover/pipelines/promotion.toml", "on = \"manual\"\n"),
    ];
    let repo = setup_repo("rel-card-force-run", &files, Some("v0.2.4"));
    install_pre_receive_recorder(&repo.forge, &repo.dir.join("guard.log"), true);
    let c = ctx(&repo.dir, &local_config(&repo.forge, &repo.work, "", ""));
    let (issue, head) = start_patch(&c, &repo.forge);
    pass_ci_and_verdict(&c, issue, &head);
    assert_eq!(run(&c, &Real, &["merge", "sendmeter", &issue.to_string()]).0, 0);

    let cfg = Config::load(&c.config).unwrap();
    let mut out = Vec::new();
    let answer =
        |pick, why, out: &mut Vec<u8>| drover::cut::answer(&c, &cfg, &Real, out, ("sendmeter", issue), (pick, why));
    let err = answer("force resume", "", &mut out).unwrap_err();
    assert!(format!("{err:#}").contains("needs a reason"), "{err:#}");
    assert_eq!(answer("force resume", "emergency patch", &mut out).unwrap(), 0);
    let promoted = events_of(&c, "promoted");
    assert_eq!(promoted.len(), 1);
    assert_eq!(promoted[0].val("forced"), true);
    assert_eq!(events_of(&c, "override").len(), 1);
    assert_eq!(events_of(&c, "cut-done").len(), 1);
}

use crate::common::*;
use drover::events::{append, read, Event};
use serde_json::{json, Value};

const AZ: &str = "az rest --resource 499b84ac-1321-427f-aa17-267ca6975798 --url https://dev.azure.com/org/proj/_apis";
const SCHEDULED: &str = "az rest --resource 499b84ac-1321-427f-aa17-267ca6975798 --url https://dev.azure.com/org/proj/_apis/build/builds?reasonFilter=schedule&";
const ISSUE: u64 = 2861;
const CREATED: &str = "https://github.com/jirathip-dev/sendmeter/issues/2861\n";

#[derive(Clone, Copy, PartialEq)]
enum St {
    Green,
    Red,
    Infra,
    Running,
}

#[derive(Clone, Copy)]
enum Host {
    Gitlab,
    Github,
    Azure,
}

fn fixture(path: &str) -> Value {
    let p = format!("{}/../../fixtures/ci/{path}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn log_text() -> String {
    std::fs::read_to_string(format!("{}/../../fixtures/ci/log.txt", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn gl(st: St) -> &'static str {
    match st {
        St::Green => "success",
        St::Red | St::Infra => "failed",
        St::Running => "running",
    }
}

fn sha(run: u64) -> String {
    format!("4f1c2a{run:034}")
}

fn set(v: &mut Value, k: &str, x: Value) {
    v.as_object_mut().unwrap().insert(k.into(), x);
}

impl Host {
    fn url(self) -> &'static str {
        match self {
            Host::Gitlab => "git@gitlab.com:group/app.git",
            Host::Github => "https://github.com/owner/app",
            Host::Azure => "git@ssh.dev.azure.com:v3/org/proj/app",
        }
    }

    fn job(self) -> &'static str {
        match self {
            Host::Gitlab => "build-image",
            Host::Github | Host::Azure => "release / build-image",
        }
    }

    fn runs_line(self, branch: &str) -> String {
        match self {
            Host::Gitlab => format!("glab api projects/group%2Fapp/pipelines?ref={branch}&"),
            Host::Github => format!("gh api repos/owner/app/actions/runs?branch={branch}&"),
            Host::Azure => format!("{AZ}/build/builds?branchName=refs/heads/{branch}&"),
        }
    }

    fn jobs_line(self, run: u64) -> String {
        match self {
            Host::Gitlab => format!("glab api projects/group%2Fapp/pipelines/{run}/jobs"),
            Host::Github => format!("gh api repos/owner/app/actions/runs/{run}/jobs"),
            Host::Azure => format!("{AZ}/build/builds/{run}/timeline"),
        }
    }

    fn log_line(self) -> &'static str {
        match self {
            Host::Gitlab => "glab api projects/group%2Fapp/jobs/",
            Host::Github => "gh api repos/owner/app/actions/jobs/",
            Host::Azure => "az rest --resource 499b84ac-1321-427f-aa17-267ca6975798 --url https://dev.azure.com/org/proj/_apis/build/builds/0/logs/7",
        }
    }

    fn rerun_line(self) -> &'static str {
        match self {
            Host::Gitlab => "glab api --method POST projects/group%2Fapp/jobs/",
            Host::Github => "gh api --method POST repos/owner/app/actions/runs/",
            Host::Azure => "az rest --method PATCH --resource 499b84ac-1321-427f-aa17-267ca6975798 --url https://dev.azure.com/org/proj/_apis/build/builds/",
        }
    }

    fn empty(self) -> &'static str {
        match self {
            Host::Gitlab => "[]",
            Host::Github => r#"{"total_count":0,"workflow_runs":[]}"#,
            Host::Azure => r#"{"count":0,"value":[]}"#,
        }
    }

    fn runs(self, list: &[(u64, St)]) -> String {
        let one = |&(id, st): &(u64, St)| match self {
            Host::Gitlab => {
                let mut p = fixture("gitlab/pipeline.json");
                let status = gl(st);
                set(&mut p, "id", json!(id));
                set(&mut p, "sha", json!(sha(id)));
                set(&mut p, "status", json!(status));
                set(
                    &mut p,
                    "web_url",
                    json!(format!("https://gitlab.com/group/app/-/pipelines/{id}")),
                );
                p
            }
            Host::Github => {
                let mut p = fixture("github/run.json");
                let (status, concl) = match st {
                    St::Green => ("completed", json!("success")),
                    St::Red | St::Infra => ("completed", json!("failure")),
                    St::Running => ("in_progress", Value::Null),
                };
                set(&mut p, "id", json!(id));
                set(&mut p, "head_sha", json!(sha(id)));
                set(&mut p, "status", json!(status));
                set(&mut p, "conclusion", concl);
                set(
                    &mut p,
                    "html_url",
                    json!(format!("https://github.com/owner/app/actions/runs/{id}")),
                );
                p
            }
            Host::Azure => {
                let mut p = fixture("azure/build.json");
                let (status, result) = match st {
                    St::Green => ("completed", json!("succeeded")),
                    St::Red | St::Infra => ("completed", json!("failed")),
                    St::Running => ("inProgress", Value::Null),
                };
                set(&mut p, "id", json!(id));
                set(&mut p, "sourceVersion", json!(sha(id)));
                set(&mut p, "status", json!(status));
                set(&mut p, "result", result);
                p
            }
        };
        let all: Vec<Value> = list.iter().map(one).collect();
        match self {
            Host::Gitlab => json!(all),
            Host::Github => json!({"total_count": all.len(), "workflow_runs": all}),
            Host::Azure => json!({"count": all.len(), "value": all}),
        }
        .to_string()
    }

    fn jobs(self, run: u64, attempt: u64, st: St) -> String {
        match self {
            Host::Gitlab => gitlab_jobs(run, attempt, st),
            Host::Github => github_jobs(run, attempt, st),
            Host::Azure => azure_jobs(attempt, st),
        }
    }

    fn step(self) -> &'static str {
        match self {
            Host::Gitlab => "stage build",
            Host::Github | Host::Azure => "docker build",
        }
    }
}

fn gitlab_jobs(run: u64, attempt: u64, st: St) -> String {
    let mut all = vec![];
    for k in 1..=attempt {
        let mut j = fixture("gitlab/job.json");
        let now = k == attempt;
        let status = if now { gl(st) } else { "failed" };
        let reason = match st {
            St::Infra => json!("runner_system_failure"),
            _ if status == "failed" => json!("script_failure"),
            _ => Value::Null,
        };
        set(&mut j, "id", json!(run * 10 + k));
        set(&mut j, "status", json!(status));
        set(&mut j, "failure_reason", reason);
        all.push(j);
    }
    let mut t = fixture("gitlab/job.json");
    set(&mut t, "id", json!(run * 10 + 9));
    set(&mut t, "name", json!("test"));
    all.push(t);
    json!(all).to_string()
}

fn github_jobs(run: u64, attempt: u64, st: St) -> String {
    let mut j = fixture("github/job.json");
    set(&mut j, "id", json!(run * 10 + attempt));
    set(&mut j, "run_attempt", json!(attempt));
    match st {
        St::Green => {}
        St::Red => {
            set(&mut j, "conclusion", json!("failure"));
            j["steps"][1]["conclusion"] = json!("failure");
        }
        St::Infra => {
            set(&mut j, "conclusion", json!("timed_out"));
            for s in j["steps"].as_array_mut().unwrap() {
                s["status"] = json!("queued");
                s["conclusion"] = Value::Null;
            }
        }
        St::Running => {
            set(&mut j, "status", json!("in_progress"));
            set(&mut j, "conclusion", Value::Null);
        }
    }
    json!({"total_count": 1, "jobs": [j]}).to_string()
}

fn azure_jobs(attempt: u64, st: St) -> String {
    let mut t = fixture("azure/timeline.json");
    let recs = t["records"].as_array_mut().unwrap();
    recs[2]["attempt"] = json!(attempt);
    match st {
        St::Green => {}
        St::Red => {
            recs[2]["result"] = json!("failed");
            recs[3]["result"] = json!("failed");
        }
        St::Infra => {
            recs[2]["result"] = json!("failed");
            recs[2]["issues"] = json!([{"type": "error", "message": "The agent lost communication with the server."}]);
        }
        St::Running => recs[2]["state"] = json!("inProgress"),
    }
    t.to_string()
}

struct Poll {
    runs: Vec<(u64, St)>,
    jobs: Vec<(u64, u64, St)>,
}

fn poll(runs: &[(u64, St)], jobs: &[(u64, u64, St)]) -> Poll {
    Poll {
        runs: runs.to_vec(),
        jobs: jobs.to_vec(),
    }
}

fn config(h: Host) -> String {
    CONFIG.replacen("[fleet.sendmeter]\n", "[fleet.sendmeter]\npaused = true\npublic = false\n", 1)
        + &format!(
            "\n[[fleet.sendmeter.mirror]]\nname = \"ci\"\nurl = \"{}\"\npublic = false\n\n[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\n",
            h.url()
        )
}

fn fake(h: Host, p: &Poll) -> Fake {
    fake_of(h, p, &h.runs(&p.runs))
}

fn fake_of(h: Host, p: &Poll, runs: &str) -> Fake {
    let mut f = Fake::default()
        .reply(&h.runs_line("staging"), runs)
        .reply(&h.runs_line("main"), h.empty())
        .reply(SCHEDULED, runs);
    for &(run, attempt, st) in &p.jobs {
        f = f.reply(&h.jobs_line(run), &h.jobs(run, attempt, st));
    }
    f.reply(h.log_line(), &log_text())
        .reply(h.rerun_line(), "{}")
        .reply("gh issue create", CREATED)
        .reply("gh issue view", r#"{"body":"intro\n\n## Later failures\n"}"#)
        .reply("gh issue edit", "")
        .reply("gh issue close", "")
}

fn watch(c: &drover::Ctx, h: Host, p: &Poll) -> Fake {
    let f = fake(h, p);
    let (code, out) = run(c, &f, &["mirror", "watch", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("not read"), "{out}");
    f
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == kind)
        .cloned()
        .collect()
}

fn filed(f: &Fake) -> Vec<String> {
    f.calls
        .borrow()
        .iter()
        .filter(|l| l.starts_with("gh issue create"))
        .cloned()
        .collect()
}

const HOSTS: [Host; 3] = [Host::Gitlab, Host::Github, Host::Azure];

fn world(name: &str, h: Host) -> drover::Ctx {
    let host = match h {
        Host::Gitlab => "gitlab",
        Host::Github => "github",
        Host::Azure => "azure",
    };
    ctx(&tmpdir(&format!("mirror-ci-{name}-{host}")), &config(h))
}

fn file_one(c: &drover::Ctx, h: Host) -> Fake {
    watch(c, h, &poll(&[(100, St::Green)], &[(100, 1, St::Green)]));
    let f = watch(c, h, &poll(&[(101, St::Red)], &[(101, 1, St::Red)]));
    assert_eq!(
        f.count(h.rerun_line()),
        1,
        "a first red reruns once: {:?}",
        f.calls.borrow()
    );
    assert!(filed(&f).is_empty(), "a first red files nothing");
    watch(c, h, &poll(&[(101, St::Red)], &[(101, 2, St::Red)]))
}

#[test]
fn a_green_run_reruns_nothing_and_files_nothing() {
    for h in HOSTS {
        let c = world("green", h);
        let f = watch(&c, h, &poll(&[(100, St::Green)], &[(100, 1, St::Green)]));
        assert!(
            !f.called(h.rerun_line()) && filed(&f).is_empty(),
            "{:?}",
            f.calls.borrow()
        );
        let seen = kinds(&c, "watch-run");
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].val("jobs")[h.job()], json!("green"));
        watch(&c, h, &poll(&[(100, St::Green)], &[(100, 1, St::Green)]));
        assert_eq!(kinds(&c, "watch-run").len(), 1, "a run seen again is not logged again");
    }
}

#[test]
fn a_red_job_reruns_once_then_files_its_fix_on_top_with_the_failure() {
    for h in HOSTS {
        let c = world("red", h);
        let f = file_one(&c, h);
        let made = filed(&f);
        assert_eq!(made.len(), 1, "{:?}", f.calls.borrow());
        let title = format!("--title release: sendmeter {} red at 4f1c2a0 --body ", h.job());
        assert!(made[0].contains(&title), "{}", made[0]);
        for part in [
            format!("- Step: `{}`", h.step()),
            "- First error: `error: package 'newcrate' is not a member of the workspace`".into(),
            "Step 7/12 : RUN cargo build --release --locked".into(),
            "(attempt 2)".into(),
            format!("- PRs since the last green run ({}):", &sha(100)[..7]),
            "A cheap PR-time check that would have caught this failure is added".into(),
            "## Prevention".into(),
        ] {
            assert!(made[0].contains(&part), "{part} in {}", made[0]);
        }
        let events = read(&c.state).unwrap();
        assert_eq!(
            drover::queue::replay(&events, "sendmeter").first().map(|i| i.issue),
            Some(ISSUE)
        );
        let red = kinds(&c, "watch-red");
        assert_eq!(
            (red.len(), red[0].issue, red[0].val("first")),
            (1, Some(ISSUE), &json!(true))
        );
        let desk: Vec<String> = kinds(&c, "thread-msg")
            .iter()
            .filter_map(|e| e.str("text").map(String::from))
            .filter(|t| t.contains(&format!("filed #{ISSUE} on top of the queue")))
            .collect();
        assert_eq!(desk.len(), 1, "one desk line: {:?}", kinds(&c, "thread-msg"));
        assert!(
            kinds(&c, "watch-red-long").is_empty() && kinds(&c, "needs-human").is_empty(),
            "no owner card"
        );
    }
}

#[test]
fn a_red_that_passes_on_its_rerun_files_nothing() {
    for h in HOSTS {
        let c = world("flake", h);
        watch(&c, h, &poll(&[(101, St::Red)], &[(101, 1, St::Red)]));
        let f = watch(
            &c,
            h,
            &poll(&[(101, St::Running), (100, St::Green)], &[(100, 1, St::Green)]),
        );
        assert!(
            kinds(&c, "watch-flake").is_empty(),
            "an older green while the rerun runs is no flake"
        );
        assert!(!f.called(h.rerun_line()));
        let f = watch(&c, h, &poll(&[(101, St::Green)], &[(101, 2, St::Green)]));
        assert_eq!(filed(&f), Vec::<String>::new());
        assert_eq!(kinds(&c, "watch-flake").len(), 1);
        let f = watch(&c, h, &poll(&[(102, St::Red)], &[(102, 1, St::Red)]));
        assert_eq!(
            f.count(h.rerun_line()),
            1,
            "the next red reruns again, never files at once"
        );
        assert_eq!(filed(&f), Vec::<String>::new());
    }
}

#[test]
fn an_infra_red_is_rerun_until_its_tries_are_used_and_never_filed() {
    for h in HOSTS {
        let c = world("infra", h);
        for attempt in 1..=4 {
            let f = watch(&c, h, &poll(&[(101, St::Infra)], &[(101, attempt, St::Infra)]));
            assert!(filed(&f).is_empty(), "an infra red is never filed");
            assert!(!f.called(h.log_line()), "the host's own infra word needs no log read");
        }
        let reruns = kinds(&c, "watch-rerun");
        assert_eq!(reruns.len(), 3, "check_infra_tries reruns");
        assert!(reruns.iter().all(|e| e.str("cause") == Some("infra")));
        let down = kinds(&c, "watch-down");
        assert_eq!(down.len(), 1);
        assert!(down[0].is_push());
        let f = watch(&c, h, &poll(&[(101, St::Infra)], &[(101, 4, St::Infra)]));
        assert!(
            !f.called(h.rerun_line()) && kinds(&c, "watch-down").len() == 1,
            "down once"
        );
    }
}

#[test]
fn a_further_red_of_the_same_job_adds_to_its_open_issue() {
    for h in HOSTS {
        let c = world("dedupe", h);
        file_one(&c, h);
        let f = watch(&c, h, &poll(&[(102, St::Red)], &[(102, 1, St::Red)]));
        assert!(
            filed(&f).is_empty() && !f.called(h.rerun_line()),
            "{:?}",
            f.calls.borrow()
        );
        let edit = f
            .calls
            .borrow()
            .iter()
            .find(|l| l.starts_with("gh issue edit 2861"))
            .cloned();
        let edit = edit.expect("the later failure is added to the body");
        assert!(
            edit.contains(&format!("## Later failures\n- 1970-01-12 staging {}", &sha(102)[..7])),
            "{edit}"
        );
        let red = kinds(&c, "watch-red");
        assert_eq!(red.len(), 2);
        assert_eq!((red[1].issue, red[1].val("first")), (Some(ISSUE), &json!(false)));
        let f = watch(&c, h, &poll(&[(102, St::Red)], &[(102, 1, St::Red)]));
        assert!(
            filed(&f).is_empty() && !f.called("gh issue edit"),
            "the same red seen again adds nothing"
        );
    }
}

#[test]
fn the_issue_closes_on_the_next_green_run_not_on_its_fix_merging() {
    for h in HOSTS {
        let c = world("green-close", h);
        file_one(&c, h);
        let merged = json!({"pr": "77", "merge_sha": sha(150), "into": "staging"});
        append(&c.state, &Event::new(c.now, "sendmeter", Some(ISSUE), "merged", merged)).unwrap();
        let f = watch(
            &c,
            h,
            &poll(&[(103, St::Running), (101, St::Red)], &[(101, 2, St::Red)]),
        );
        assert!(
            !f.called("gh issue close"),
            "a merged fix with no green run leaves it open"
        );
        let f = watch(&c, h, &poll(&[(103, St::Green)], &[(103, 1, St::Green)]));
        assert_eq!(f.count("gh issue close 2861"), 1, "{:?}", f.calls.borrow());
        assert_eq!(kinds(&c, "watch-green").len(), 1);
        let f = watch(&c, h, &poll(&[(104, St::Red)], &[(104, 1, St::Red)]));
        assert_eq!(f.count(h.rerun_line()), 1, "after green a new red starts over");
    }
}

#[test]
fn a_release_red_past_base_red_hours_is_one_owner_alert() {
    let h = Host::Gitlab;
    let c = world("long", h);
    file_one(&c, h);
    let later = drover::Ctx {
        now: c.now + 4 * 3600,
        ..c.clone()
    };
    watch(&later, h, &poll(&[(101, St::Red)], &[(101, 2, St::Red)]));
    watch(&later, h, &poll(&[(101, St::Red)], &[(101, 2, St::Red)]));
    let long = kinds(&c, "watch-red-long");
    assert_eq!(long.len(), 1);
    assert!(long[0].is_push() && long[0].issue == Some(ISSUE));
}

#[test]
fn a_mirror_on_no_known_ci_host_is_not_watched() {
    let cfg = config(Host::Gitlab).replace("git@gitlab.com:group/app.git", "git@git.example.org:group/app.git");
    let c = ctx(&tmpdir("mirror-ci-unknown"), &cfg);
    let f = Fake::default();
    let (code, out) = run(&c, &f, &["mirror", "watch", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        f.calls.borrow().iter().all(|l| !l.starts_with("glab")),
        "{:?}",
        f.calls.borrow()
    );
}

#[test]
fn a_red_at_a_sha_that_holds_the_merged_fix_sends_the_issue_back_to_a_fix_round() {
    let h = Host::Gitlab;
    let c = world("refix", h);
    file_one(&c, h);
    let merged = json!({"pr": "77", "merge_sha": sha(150), "into": "staging"});
    append(&c.state, &Event::new(c.now, "sendmeter", Some(ISSUE), "merged", merged)).unwrap();
    let p = poll(&[(102, St::Red)], &[(102, 1, St::Red)]);
    let holds = |f: Fake| f.once("git -C", 0, "").reply("git -C", "");
    let f = holds(fake(h, &p));
    let (code, out) = run(&c, &f, &["mirror", "watch", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(filed(&f).is_empty() && !f.called("gh issue close"));
    let st = drover::events::fold(&read(&c.state).unwrap())[&("sendmeter".to_string(), ISSUE)].clone();
    assert!(st.state.starts_with("fix("), "{}", st.state);
    assert_eq!(kinds(&c, "watch-refix").len(), 1);
    assert!(kinds(&c, "needs-human").is_empty(), "one refix is no card");
    let again = json!({"pr": "78", "merge_sha": sha(160), "into": "staging"});
    append(&c.state, &Event::new(c.now, "sendmeter", Some(ISSUE), "merged", again)).unwrap();
    let f = holds(fake(h, &poll(&[(103, St::Red)], &[(103, 1, St::Red)])));
    run(&c, &f, &["mirror", "watch", "sendmeter"]);
    let nh = kinds(&c, "needs-human");
    assert_eq!(nh.len(), 1, "a second refix is STUCK");
    assert_eq!(nh[0].str("code"), Some("STUCK"));
}

fn nightly_world(name: &str, h: Host) -> drover::Ctx {
    let cfg = config(h).replacen("[fleet.sendmeter]\n", "[fleet.sendmeter]\nlocal_nightly = false\n", 1);
    let host = match h {
        Host::Gitlab => "gitlab",
        Host::Github => "github",
        Host::Azure => "azure",
    };
    ctx(&tmpdir(&format!("mirror-ci-night-{name}-{host}")), &cfg)
}

fn scheduled(h: Host, list: &[(u64, St)]) -> String {
    h.runs(list)
        .replace(r#""source":"push""#, r#""source":"schedule""#)
        .replace(r#""event":"push""#, r#""event":"schedule""#)
        .replace(r#""reason":"individualCI""#, r#""reason":"schedule""#)
}

fn night(c: &drover::Ctx, h: Host, (id, st): (u64, St)) -> Fake {
    let f = fake_of(h, &poll(&[(id, st)], &[(id, 1, st)]), &scheduled(h, &[(id, st)]));
    let (code, out) = run(c, &f, &["mirror", "watch", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("not read"), "{out}");
    f
}

fn nightly_report(c: &drover::Ctx) -> String {
    let (code, out) = run(c, &Fake::default(), &["integration", "sendmeter", "nightly"]);
    assert_eq!(code, 0, "{out}");
    out
}

fn desk(c: &drover::Ctx, part: &str) -> usize {
    kinds(c, "thread-msg")
        .iter()
        .filter_map(|e| e.str("text").map(String::from))
        .filter(|t| t.contains(part))
        .count()
}

#[test]
fn a_first_red_night_is_one_desk_line_and_files_nothing() {
    for h in HOSTS {
        let c = nightly_world("strike", h);
        night(&c, h, (100, St::Green));
        assert!(nightly_report(&c).contains(": green: "));
        let f = night(&c, h, (101, St::Red));
        assert!(
            !f.called(h.rerun_line()),
            "a red night is not rerun: {:?}",
            f.calls.borrow()
        );
        assert_eq!(filed(&f), Vec::<String>::new());
        let red = kinds(&c, "watch-red");
        assert_eq!((red.len(), red[0].issue), (1, None));
        assert_eq!(desk(&c, "the first red run"), 1, "{:?}", kinds(&c, "thread-msg"));
        assert!(kinds(&c, "sweep-red").is_empty());
        let report = nightly_report(&c);
        let url = kinds(&c, "watch-run").last().unwrap().str("url").unwrap().to_string();
        assert!(report.contains(&format!("red ({}): {url}", h.job())), "{report}");
        night(&c, h, (101, St::Red));
        assert_eq!(
            kinds(&c, "watch-red").len(),
            1,
            "the same night seen again is no second strike"
        );
    }
}

#[test]
fn the_second_red_night_files_one_nightly_issue_and_a_third_adds_to_it() {
    for h in HOSTS {
        let c = nightly_world("file", h);
        night(&c, h, (100, St::Green));
        night(&c, h, (101, St::Red));
        let f = night(&c, h, (102, St::Red));
        let made = filed(&f);
        assert_eq!(made.len(), 1, "{:?}", f.calls.borrow());
        assert!(
            made[0].contains("--title nightly: sendmeter red at 4f1c2a0 --body "),
            "{}",
            made[0]
        );
        let since = format!("- PRs since the last green run ({}):", &sha(100)[..7]);
        assert!(made[0].contains(&since), "{}", made[0]);
        let events = read(&c.state).unwrap();
        assert_eq!(
            drover::queue::replay(&events, "sendmeter").first().map(|i| i.issue),
            Some(ISSUE)
        );
        let f = night(&c, h, (103, St::Red));
        assert_eq!(
            filed(&f),
            Vec::<String>::new(),
            "a further red night adds, never files again"
        );
        assert!(f.called("gh issue edit"), "{:?}", f.calls.borrow());
        let red = kinds(&c, "watch-red");
        assert_eq!(red.iter().filter(|e| e.issue == Some(ISSUE)).count(), 2);
    }
}

fn blocking_world(name: &str, h: Host, blocking: &str) -> drover::Ctx {
    let cfg = config(h)
        .replacen("[fleet.sendmeter]\n", "[fleet.sendmeter]\nlocal_nightly = false\n", 1)
        .replacen(
            "public = false\n\n[fleet.sendmeter.role",
            &format!("public = false\nnightly_blocking = [\"{blocking}\"]\n\n[fleet.sendmeter.role"),
            1,
        );
    let host = match h {
        Host::Gitlab => "gitlab",
        Host::Github => "github",
        Host::Azure => "azure",
    };
    ctx(&tmpdir(&format!("mirror-ci-blocking-{name}-{host}")), &cfg)
}

#[test]
fn a_report_only_job_files_on_its_first_red_night_and_a_blocking_one_strikes() {
    for h in HOSTS {
        let c = blocking_world("report", h, "nightly-coverage");
        night(&c, h, (100, St::Green));
        let f = night(&c, h, (101, St::Red));
        assert!(!f.called(h.rerun_line()), "a report-only red is not rerun");
        let made = filed(&f);
        assert_eq!(
            made.len(),
            1,
            "a report-only red files on first sight: {:?}",
            f.calls.borrow()
        );
        assert!(
            made[0].contains("--title nightly: sendmeter red at 4f1c2a0"),
            "{}",
            made[0]
        );
        let red = kinds(&c, "watch-red");
        assert_eq!((red.len(), red[0].issue), (1, Some(ISSUE)));
        let (code, out) = run(&c, &Fake::default(), &["mirror", "ci", "sendmeter"]);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains(&format!("{} red report-only #{ISSUE}", h.job())), "{out}");
        let f = night(&c, h, (102, St::Green));
        assert!(f.called("gh issue close"), "{:?}", f.calls.borrow());

        let c = blocking_world("strike", h, "build-image");
        night(&c, h, (100, St::Green));
        let f = night(&c, h, (101, St::Red));
        assert_eq!(
            filed(&f),
            Vec::<String>::new(),
            "a blocking job's first red is a strike"
        );
        let red = kinds(&c, "watch-red");
        assert_eq!((red.len(), red[0].issue), (1, None));
    }
}

#[test]
fn a_green_night_closes_the_nightly_issue() {
    for h in HOSTS {
        let c = nightly_world("close", h);
        night(&c, h, (100, St::Green));
        night(&c, h, (101, St::Red));
        night(&c, h, (102, St::Red));
        let f = night(&c, h, (103, St::Green));
        assert!(f.called("gh issue close"), "{:?}", f.calls.borrow());
        let green = kinds(&c, "watch-green");
        assert_eq!((green.len(), green[0].issue), (1, Some(ISSUE)));
        let report = nightly_report(&c);
        assert!(report.contains(&format!("at {}: green", &sha(103)[..7])), "{report}");
        assert!(!report.contains(&format!("#{ISSUE}")), "{report}");
    }
}

#[test]
fn red_nights_hold_new_starts_only_after_a_first_green_night() {
    for h in HOSTS {
        let c = nightly_world("nobase", h);
        for id in 101..=104 {
            night(&c, h, (id, St::Red));
        }
        assert_eq!(kinds(&c, "watch-red").len(), 4);
        assert!(kinds(&c, "sweep-red").is_empty(), "no hold before a green baseline");
        let c = nightly_world("base", h);
        night(&c, h, (100, St::Green));
        night(&c, h, (101, St::Red));
        night(&c, h, (102, St::Red));
        assert!(
            kinds(&c, "sweep-red").is_empty(),
            "two red nights are under sweep_red_max"
        );
        night(&c, h, (103, St::Red));
        let hold = kinds(&c, "sweep-red");
        assert_eq!((hold.len(), hold[0].issue), (1, Some(ISSUE)));
        night(&c, h, (104, St::Red));
        assert_eq!(kinds(&c, "sweep-red").len(), 1, "one hold per issue");
    }
}

#[test]
fn a_fleet_that_runs_its_nightly_on_host_has_no_nightly_watch() {
    let h = Host::Gitlab;
    let c = world("onhost", h);
    for id in 101..=102 {
        night(&c, h, (id, St::Red));
    }
    assert!(kinds(&c, "watch-red").is_empty() && kinds(&c, "watch-run").is_empty());
}

fn dual_config(nightly: &str, github_watch: &str, gitlab_watch: &str) -> String {
    CONFIG.replacen(
        "[fleet.sendmeter]\n",
        &format!("[fleet.sendmeter]\npaused = true\npublic = false\nnightly = \"{nightly}\"\n"),
        1,
    ) + &format!(
        "\n[[fleet.sendmeter.mirror]]\nname = \"github\"\nurl = \"{}\"\npublic = false\n{github_watch}\
         \n[[fleet.sendmeter.mirror]]\nname = \"gitlab\"\nurl = \"{}\"\npublic = false\n{gitlab_watch}\
         \n[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\n",
        Host::Github.url(),
        Host::Gitlab.url()
    )
}

#[test]
fn dual_mirror_watch_filter_queries_only_selected_mirror_and_matches_workflow_dispatch_and_api() {
    let cfg = dual_config("mirror:github", "", "watch = []\n");
    let c = ctx(&tmpdir("mirror-ci-dual-gh"), &cfg);
    let dispatched = Host::Github
        .runs(&[(200, St::Green)])
        .replace(r#""event":"push""#, r#""event":"workflow_dispatch""#);
    let f = fake_of(
        Host::Github,
        &poll(&[(200, St::Green)], &[(200, 1, St::Green)]),
        &dispatched,
    );
    let (code, out) = run(&c, &f, &["mirror", "watch", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        f.calls.borrow().iter().all(|l| !l.starts_with("glab")),
        "gitlab with watch = [] must never be queried: {:?}",
        f.calls.borrow()
    );
    let runs = kinds(&c, "watch-run");
    assert_eq!(runs.len(), 1, "workflow_dispatch matches nightly watch only: {runs:?}");
    assert_eq!(runs[0].str("watch"), Some("nightly"));
    assert_eq!(runs[0].str("mirror"), Some("github"));

    let cfg_gl = dual_config("mirror:gitlab", "watch = []\n", "watch = [\"push\", \"nightly\"]\n");
    let c_gl = ctx(&tmpdir("mirror-ci-dual-gl"), &cfg_gl);
    let api_run = Host::Gitlab
        .runs(&[(300, St::Green)])
        .replace(r#""source":"push""#, r#""source":"api""#);
    let f_gl = fake_of(
        Host::Gitlab,
        &poll(&[(300, St::Green)], &[(300, 1, St::Green)]),
        &api_run,
    );
    let (code, out) = run(&c_gl, &f_gl, &["mirror", "watch", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        f_gl.calls.borrow().iter().all(|l| !l.starts_with("gh api")),
        "github with watch = [] must never be queried: {:?}",
        f_gl.calls.borrow()
    );
    let gl_runs = kinds(&c_gl, "watch-run");
    assert_eq!(gl_runs.len(), 1, "api pipeline matches nightly watch only: {gl_runs:?}");
    assert_eq!(gl_runs[0].str("watch"), Some("nightly"));
    assert_eq!(gl_runs[0].str("mirror"), Some("gitlab"));
}

#[test]
fn mirror_ci_and_mirror_status_show_watch_roles_and_nightly_target() {
    let dir = tmpdir("mirror-ci-status-view");
    let local = dir.join("repo");
    std::fs::create_dir_all(&local).unwrap();
    let cfg = dual_config("mirror:github", "watch = [\"push\", \"nightly\"]\n", "watch = []\n")
        .replace("/tmp/does-not-matter/sendmeter", &local.to_string_lossy());
    let c = ctx(&dir, &cfg);
    let f = Fake::default().reply("git -C", "").reply("env ", "");

    let (code, ci_text) = run(&c, &f, &["mirror", "ci", "sendmeter"]);
    assert_eq!(code, 0, "{ci_text}");
    assert!(ci_text.contains("sendmeter: nightly mirror:github"), "{ci_text}");
    assert!(ci_text.contains("github: watch push, nightly"), "{ci_text}");
    assert!(ci_text.contains("gitlab: watch none"), "{ci_text}");

    let (code, ci_json) = run(&c, &f, &["mirror", "ci", "sendmeter", "--json"]);
    assert_eq!(code, 0, "{ci_json}");
    let v: Value = serde_json::from_str(&ci_json).unwrap();
    assert_eq!(v["nightly"], json!("mirror:github"));
    assert_eq!(
        v["mirrors"],
        json!([
            {"mirror": "github", "watch": ["push", "nightly"]},
            {"mirror": "gitlab", "watch": []}
        ])
    );

    let (code, st_text) = run(&c, &f, &["mirror", "status", "sendmeter"]);
    assert_eq!(code, 0, "{st_text}");
    assert!(st_text.contains("sendmeter: nightly mirror:github"), "{st_text}");
    assert!(st_text.contains("watch push, nightly"), "{st_text}");
    assert!(st_text.contains("watch none"), "{st_text}");

    let (code, st_json) = run(&c, &f, &["mirror", "status", "sendmeter", "--json"]);
    assert_eq!(code, 0, "{st_json}");
    let rows: Value = serde_json::from_str(&st_json).unwrap();
    assert_eq!(rows[0]["nightly"], json!("mirror:github"));
    assert_eq!(rows[0]["watch"], json!(["push", "nightly"]));
    assert_eq!(rows[1]["nightly"], json!("mirror:github"));
    assert_eq!(rows[1]["watch"], json!([]));
}

#[test]
fn mirror_watch_polls_dispatched_release_tag_respecting_watch_filter() {
    let base = CONFIG.replacen(
        "repo = \"jirathip-dev/sendmeter\"",
        "repo = \"jirathip-dev/sendmeter\"\nforge = \"local\"\nforge_path = \"/tmp/s.git\"\n\
         tracker = \"local\"\nissue_start = 100\nlocal_check = \"true\"\nrelease = \"mirror:github\"",
        1,
    );
    let cfg = format!(
        "{base}\n[[fleet.sendmeter.mirror]]\nname = \"github\"\nurl = \"{}\"\nwatch = [\"push\"]\n\
         [[fleet.sendmeter.mirror]]\nname = \"gitlab\"\nurl = \"{}\"\nwatch = []\n",
        Host::Github.url(),
        Host::Gitlab.url()
    );
    let c = ctx(&tmpdir("mirror-ci-release-tag"), &cfg);
    append(
        &c.state,
        &Event::new(
            c.now,
            "sendmeter",
            None,
            "release-dispatched",
            json!({"mirror": "github", "tag": "v1.2.3"}),
        )
        .passive(),
    )
    .unwrap();
    let tag_run = Host::Github
        .runs(&[(400, St::Green)])
        .replace(r#""event":"push""#, r#""event":"workflow_dispatch""#);
    let f = Fake::default()
        .reply(&Host::Github.runs_line("staging"), Host::Github.empty())
        .reply(&Host::Github.runs_line("main"), Host::Github.empty())
        .reply(&Host::Github.runs_line("v1.2.3"), &tag_run)
        .reply(&Host::Github.jobs_line(400), &Host::Github.jobs(400, 1, St::Green));

    let (code, out) = run(&c, &f, &["mirror", "watch", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(f.calls.borrow().iter().all(|l| !l.starts_with("glab")));
    let runs = kinds(&c, "watch-run");
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].str("watch"), Some("release"));
    assert_eq!(runs[0].str("mirror"), Some("github"));
    assert_eq!(runs[0].str("branch"), Some("v1.2.3"));

    let cfg_off = cfg.replacen("watch = [\"push\"]", "watch = []", 1);
    let c_off = ctx(&tmpdir("mirror-ci-release-tag-off"), &cfg_off);
    append(
        &c_off.state,
        &Event::new(
            c_off.now,
            "sendmeter",
            None,
            "release-dispatched",
            json!({"mirror": "github", "tag": "v1.2.3"}),
        )
        .passive(),
    )
    .unwrap();
    let f_off = Fake::default();
    let (code, out) = run(&c_off, &f_off, &["mirror", "watch", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(f_off.calls.borrow().is_empty());
}

fn close_issue(c: &drover::Ctx) {
    append(
        &c.state,
        &Event::new(c.now, "sendmeter", Some(ISSUE), "closed", json!({})),
    )
    .unwrap();
}

#[test]
fn closing_a_red_jobs_issue_never_makes_its_old_red_run_new_again() {
    for h in HOSTS {
        let c = nightly_world("rewind", h);
        night(&c, h, (100, St::Green));
        night(&c, h, (101, St::Red));
        night(&c, h, (102, St::Red));
        assert_eq!(kinds(&c, "watch-red").len(), 2);
        close_issue(&c);
        let (desk_before, red_before) = (kinds(&c, "thread-msg").len(), kinds(&c, "watch-red").len());
        let f = night(&c, h, (102, St::Red));
        assert!(!f.called(h.rerun_line()), "{:?}", f.calls.borrow());
        assert_eq!(filed(&f), Vec::<String>::new());
        assert_eq!(
            kinds(&c, "thread-msg").len(),
            desk_before,
            "{:?}",
            kinds(&c, "thread-msg")
        );
        assert_eq!(kinds(&c, "watch-red").len(), red_before);

        let c = world("rewind", h);
        file_one(&c, h);
        close_issue(&c);
        let f = watch(&c, h, &poll(&[(101, St::Red)], &[(101, 2, St::Red)]));
        assert!(!f.called(h.rerun_line()), "{:?}", f.calls.borrow());
        assert_eq!(filed(&f), Vec::<String>::new());
        assert!(kinds(&c, "watch-rerun").len() == 1, "{:?}", kinds(&c, "watch-rerun"));
    }
}

fn past_the_tail(c: &drover::Ctx) {
    let db = rusqlite::Connection::open(drover::db::file(&c.state)).unwrap();
    let q = "INSERT INTO events (seq, ts, fleet, type, json) \
        SELECT MAX(seq) + ?1, ?2, 'sendmeter', 'drive-pass', ?3 FROM events";
    let pass = Event::new(c.now, "sendmeter", None, "drive-pass", json!({}));
    let row = rusqlite::params![drover::view::TAIL + 1, c.now, serde_json::to_string(&pass).unwrap()];
    db.execute(q, row).unwrap();
    let stamp = "INSERT OR REPLACE INTO snapshot (key, ts, json) VALUES ('archived', ?1, '{}')";
    db.execute(stamp, [c.now + 1]).unwrap();
}

fn handled(c: &drover::Ctx, h: Host) -> Option<(u64, u32)> {
    let log = drover::events::working(&c.state).unwrap();
    let key = drover::ci::episode::Key {
        fleet: "sendmeter",
        watch: "release",
        mirror: "ci",
    };
    drover::ci::episode::Episode::read(&log, key)[h.job()].last
}

#[test]
fn a_closed_issue_whose_red_run_left_the_working_set_never_refiles_that_run() {
    for h in HOSTS {
        let c = world("refile", h);
        assert_eq!(filed(&file_one(&c, h)).len(), 1);
        close_issue(&c);
        past_the_tail(&c);
        let st = drover::events::states(&c.state).unwrap();
        assert!(
            st[&("sendmeter".to_string(), ISSUE)].settled(),
            "the closed issue is settled"
        );
        assert_eq!(handled(&c, h), Some((101, 2)), "last survives the close");

        let f = watch(&c, h, &poll(&[(101, St::Red)], &[(101, 2, St::Red)]));
        assert!(!f.called(h.rerun_line()), "{:?}", f.calls.borrow());
        assert_eq!(filed(&f), Vec::<String>::new(), "the same red run is never filed twice");

        let f = watch(&c, h, &poll(&[(102, St::Red)], &[(102, 1, St::Red)]));
        assert_eq!(f.count(h.rerun_line()), 1, "{:?}", f.calls.borrow());
        let f = watch(&c, h, &poll(&[(102, St::Red)], &[(102, 2, St::Red)]));
        assert_eq!(filed(&f).len(), 1, "a newer red run files one new issue");

        let red = kinds(&c, "watch-red");
        let at: Vec<_> = red
            .iter()
            .map(|e| (e.val("run").as_u64(), e.val("attempt").as_u64()))
            .collect();
        assert_eq!(at, vec![(Some(101), Some(2)), (Some(102), Some(2))]);

        let later = c.now + 91 * 86_400;
        drover::db::compact(&c.state, later, &drover::db::Tuning::default()).unwrap();
        assert_eq!(handled(&c, h), Some((102, 2)), "the archive keeps the handled run");
    }
}

#[test]
fn an_azure_build_queued_by_hand_of_a_scheduled_pipeline_is_the_nightly_watchs_alone() {
    let h = Host::Azure;
    let c = nightly_world("by-hand", h);
    let by_hand = h
        .runs(&[(101, St::Red)])
        .replace(r#""reason":"individualCI""#, r#""reason":"manual""#);
    let f = Fake::default()
        .reply(&h.runs_line("staging"), &by_hand)
        .reply(&h.runs_line("main"), h.empty())
        .reply(SCHEDULED, &scheduled(h, &[(100, St::Green)]))
        .reply(&h.jobs_line(101), &h.jobs(101, 1, St::Red))
        .reply(h.log_line(), &log_text());
    let (code, out) = run(&c, &f, &["mirror", "watch", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let runs = kinds(&c, "watch-run");
    let watches: Vec<_> = runs.iter().map(|e| (e.str("watch"), e.val("run").as_u64())).collect();
    assert_eq!(watches, vec![(Some("nightly"), Some(101))]);
    let red = kinds(&c, "watch-red");
    assert_eq!((red.len(), red[0].str("watch")), (1, Some("nightly")), "{red:?}");
    assert!(kinds(&c, "watch-rerun").is_empty(), "the release watch never reads it");
}

#[test]
fn a_red_job_holding_an_issue_from_one_watch_gets_no_second_issue_from_another() {
    for h in HOSTS {
        let c = nightly_world("one-issue", h);
        night(&c, h, (100, St::Green));
        let d = json!({"watch": "release", "mirror": "ci", "branch": "staging", "run": 99, "attempt": 2,
            "sha": sha(99), "url": "u", "job": h.job()});
        append(
            &c.state,
            &Event::new(c.now, "sendmeter", Some(ISSUE), "watch-red", d).passive(),
        )
        .unwrap();
        night(&c, h, (101, St::Red));
        let f = night(&c, h, (102, St::Red));
        assert_eq!(filed(&f), Vec::<String>::new(), "{:?}", f.calls.borrow());
        assert!(f.called("gh issue edit"), "{:?}", f.calls.borrow());
        let red = kinds(&c, "watch-red");
        assert_eq!(
            red.last().map(|e| (e.str("watch"), e.issue)),
            Some((Some("nightly"), Some(ISSUE)))
        );
    }
}

#[test]
fn mirror_ci_labels_a_green_sha_as_the_last_green_run_seen() {
    let h = Host::Github;
    let c = world("green-label", h);
    watch(&c, h, &poll(&[(100, St::Green)], &[(100, 1, St::Green)]));
    let (code, out) = run(&c, &Fake::default(), &["mirror", "ci", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    let row = format!(
        "sendmeter ci release {} green last green run seen: staging {:.7}\n",
        h.job(),
        sha(100)
    );
    assert!(out.contains(&row), "{out}");
}

const ESCAPES_REFUSED: &str =
    "the response contains terminal escape sequences; pass --allow-escape-sequences to output it anyway";

fn refused(prefix: &str) -> (String, drover::runner::Out) {
    let out = drover::runner::Out {
        code: 1,
        stdout: String::new(),
        stderr: ESCAPES_REFUSED.into(),
    };
    (prefix.into(), out)
}

#[test]
fn a_github_job_log_is_read_past_gh_escape_refusal_with_its_escapes_stripped() {
    let path = "repos/owner/app/actions/jobs/7/logs";
    let raw = "\u{1b}[36;1mStep 1\u{1b}[0m\nerror: \u{1b}]8;;https://x\u{7}boom\u{1b}]8;;\u{1b}\\ here\u{1b}c\n";
    let mut f = Fake::default().reply(&format!("gh api {path} --allow-escape-sequences"), raw);
    f.replies.push(refused(&format!("gh api {path}")));
    let project = drover::ci::host::project(Host::Github.url()).unwrap();
    let log = drover::ci::Call::new(&f, project, None).text(path).unwrap();
    assert_eq!(log, "Step 1\nerror: boom here\n");
    assert!(!log.contains('\u{1b}'), "{log:?}");
}

#[test]
fn a_job_log_that_cannot_be_read_still_logs_the_run_and_the_nightly_after_it() {
    let h = Host::Github;
    let c = nightly_world("unread", h);
    let mut runs: Value = serde_json::from_str(&h.runs(&[(101, St::Red)])).unwrap();
    let night: Value = serde_json::from_str(&scheduled(h, &[(102, St::Green)])).unwrap();
    runs["workflow_runs"]
        .as_array_mut()
        .unwrap()
        .extend(night["workflow_runs"].as_array().unwrap().iter().cloned());
    let mut f = Fake::default();
    f.replies.push(refused("gh api repos/owner/app/actions/jobs/1011/logs"));
    let f = f
        .reply(&h.runs_line("staging"), &runs.to_string())
        .reply(&h.runs_line("main"), h.empty())
        .reply(&h.jobs_line(101), &h.jobs(101, 1, St::Red))
        .reply(&h.jobs_line(102), &h.jobs(102, 1, St::Green))
        .reply(h.rerun_line(), "{}");
    let (code, out) = run(&c, &f, &["mirror", "watch", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("ci: not read:"), "{out}");
    assert!(
        out.contains("unknown (log not read: gh GET repos/owner/app/actions/jobs/1011/logs"),
        "{out}"
    );
    let ids: Vec<Value> = kinds(&c, "watch-run").iter().map(|e| e.val("run").clone()).collect();
    assert_eq!(ids, vec![json!(101), json!(102)]);
    assert_eq!(f.count(h.rerun_line()), 1, "{:?}", f.calls.borrow());
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let events = read(&c.state).unwrap();
    assert_eq!(
        drover::ci::nightly_standing(&events, "sendmeter", cfg.fleet("sendmeter").unwrap()),
        Ok(())
    );
}

const CI_YML: &str = "gh api repos/owner/app/contents/.github/workflows/ci.yml?ref=staging";

fn ci_yml_runs(h: Host, id: u64) -> String {
    let mut runs: Value = serde_json::from_str(&h.runs(&[(id, St::Red)])).unwrap();
    runs["workflow_runs"][0]["path"] = json!(".github/workflows/ci.yml");
    runs.to_string()
}

fn red_twice(c: &drover::Ctx, retired: bool) -> Vec<Fake> {
    let h = Host::Github;
    [1, 2]
        .into_iter()
        .map(|attempt| {
            let p = poll(&[(101, St::Red)], &[(101, attempt, St::Red)]);
            let f = fake_of(h, &p, &ci_yml_runs(h, 101));
            let f = if retired {
                f.once_err(CI_YML, 1, "gh: Not Found (HTTP 404)")
            } else {
                f.reply(CI_YML, r#"{"name":"ci.yml"}"#)
            };
            let (code, out) = run(c, &f, &["mirror", "watch", "sendmeter"]);
            assert_eq!(code, 0, "{out}");
            assert!(f.called(CI_YML), "{:?}", f.calls.borrow());
            f
        })
        .collect()
}

#[test]
fn a_red_run_of_a_workflow_gone_at_the_branch_head_is_never_filed_nor_shown_red() {
    let c = world("retired", Host::Github);
    let polls = red_twice(&c, true);
    for f in &polls {
        assert!(
            !f.called(Host::Github.rerun_line()) && filed(f).is_empty(),
            "{:?}",
            f.calls.borrow()
        );
    }
    assert!(kinds(&c, "watch-red").is_empty() && kinds(&c, "watch-run").is_empty());
    let (code, out) = run(&c, &Fake::default(), &["mirror", "ci", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains(" red "), "{out}");
}

#[test]
fn a_red_run_of_a_workflow_still_at_the_branch_head_still_files_its_issue() {
    let c = world("live-wf", Host::Github);
    let polls = red_twice(&c, false);
    assert_eq!(
        polls[0].count(Host::Github.rerun_line()),
        1,
        "{:?}",
        polls[0].calls.borrow()
    );
    assert_eq!(filed(&polls[1]).len(), 1, "{:?}", polls[1].calls.borrow());
    let (_, out) = run(&c, &Fake::default(), &["mirror", "ci", "sendmeter"]);
    assert!(out.contains(&format!("{} red #{ISSUE}", Host::Github.job())), "{out}");
}

use super::*;

const RUNS: &str = "gh api repos/owner/app/actions/workflows/testflight.yml/runs?event=workflow_dispatch";
const POST: &str = "gh api --method POST repos/owner/app/actions/workflows/testflight.yml/dispatches";

fn on_world(name: &str, entry: &str) -> World {
    let w = world(name);
    let mut cfg = std::fs::read_to_string(&w.c.config).unwrap();
    cfg.push_str(&format!(
        "\n[[fleet.sendmeter.mirror]]\nname = \"github\"\nurl = \"https://github.com/owner/app\"\n{entry}"
    ));
    std::fs::write(&w.c.config, cfg).unwrap();
    w
}

fn gh_runs(list: &[(u64, &str, &str)]) -> String {
    let runs: Vec<Value> = list
        .iter()
        .map(|(id, status, conclusion)| {
            json!({"id": id, "status": status, "conclusion": conclusion, "html_url": format!("https://github.com/owner/app/actions/runs/{id}")})
        })
        .collect();
    json!({"workflow_runs": runs}).to_string()
}

fn mirror_fake(list: &[(u64, &str, &str)]) -> Fake {
    Fake::default().reply(RUNS, &gh_runs(list)).reply(POST, "")
}

fn posts(fake: &Fake) -> Vec<Value> {
    (fake.inputs.borrow().iter())
        .filter(|(c, _)| c.starts_with(POST))
        .map(|(_, body)| serde_json::from_str(body).unwrap())
        .collect()
}

fn ran_a_step(r: &Host) -> bool {
    r.argvs.lock().unwrap().iter().any(|a| a.starts_with("sh "))
}

fn merged(w: &World, file: &str) -> (u64, String) {
    let sha = commit_on(w, "staging", &[(file, file)]);
    let fake = Fake::default();
    let r = Host::new(&fake);
    let out = pass(w, &r);
    let run = all(w, Some("testflight")).into_iter().find(|r| r.sha == sha);
    let id = run.unwrap_or_else(|| panic!("no testflight run at {sha}: {out}")).id;
    let start = ["pipeline", "run", "sendmeter", &id.to_string()]
        .map(String::from)
        .to_vec();
    assert!(r.starts().contains(&start), "a step's needs hold no mirror run: {out}");
    (id, sha)
}

fn poll(w: &World, r: &Host, id: u64) -> (i32, String) {
    run(&w.c, r, &["pipeline", "run", "sendmeter", &id.to_string()])
}

const TESTFLIGHT: &str =
    "on = [\"merge\"]\n[[step]]\nname = \"upload\"\nrun = \"echo uploaded\"\nneeds = [\"xcode\"]\n";

#[test]
fn a_mirror_pipeline_dispatches_its_workflow_at_the_merge_sha_and_its_run_ends_it() {
    let w = on_world(
        "pl-on-mirror",
        "[fleet.sendmeter.pipeline.testflight]\non = \"mirror:github\"\n",
    );
    pipeline(&w, "testflight", TESTFLIGHT);
    pass(&w, &Host::new(&Fake::default()));
    let (id, sha) = merged(&w, "a.txt");

    let fake = mirror_fake(&[(7, "completed", "success")]);
    let r = Host::new(&fake);
    let (code, out) = poll(&w, &r, id);
    assert_eq!(code, 0, "{out}");
    assert_eq!(posts(&fake), [json!({"ref": "staging", "inputs": {"sha": sha}})]);
    assert!(!ran_a_step(&r), "no local step runs: {:?}", r.argvs.lock().unwrap());
    assert_eq!(runs::get(&w.c, id).unwrap().unwrap().state, "queued", "{out}");
    let sent = kinds(&w, "pipeline-dispatched");
    assert_eq!(sent.len(), 1);
    assert_eq!(
        (sent[0].val("after"), sent[0].str("sha")),
        (&json!(7), Some(sha.as_str()))
    );

    let fake = mirror_fake(&[(9, "in_progress", ""), (7, "completed", "success")]);
    let (code, out) = poll(&w, &Host::new(&fake), id);
    assert_eq!(code, 0, "{out}");
    assert!(posts(&fake).is_empty(), "one dispatch per run: {out}");
    assert_eq!(runs::get(&w.c, id).unwrap().unwrap().state, "queued");
    assert_eq!(kinds(&w, "pipeline-mirror-run")[0].val("mirror_run"), &json!(9));

    let fake = mirror_fake(&[(10, "in_progress", ""), (9, "completed", "success")]);
    let r = Host::new(&fake);
    let (code, out) = poll(&w, &r, id);
    assert_eq!(code, 0, "{out}");
    assert_eq!(runs::get(&w.c, id).unwrap().unwrap().state, "success", "{out}");
    assert_eq!(steps(&w, id), [("upload".to_string(), "success".to_string())]);
    assert!(!ran_a_step(&r));

    let (id2, sha2) = merged(&w, "b.txt");
    let fake = mirror_fake(&[(10, "in_progress", ""), (9, "completed", "success")]);
    poll(&w, &Host::new(&fake), id2);
    assert_eq!(posts(&fake), [json!({"ref": "staging", "inputs": {"sha": sha2}})]);
    let fake = mirror_fake(&[(11, "completed", "failure"), (10, "completed", "success")]);
    let (code, out) = poll(&w, &Host::new(&fake), id2);
    assert_eq!(code, 1, "{out}");
    let red = runs::get(&w.c, id2).unwrap().unwrap();
    assert_eq!(red.state, "failure", "{out}");
    assert!(
        red.why.contains("actions/runs/11"),
        "only a run dispatched after it is its own: {}",
        red.why
    );
    assert_eq!(kinds(&w, "pipeline-failed").len(), 1);

    let (_, out) = run(&w.c, &Host::new(&Fake::default()), &["pipeline", "ls", "sendmeter"]);
    assert!(
        out.contains("testflight on merge") && out.contains("runs on mirror:github"),
        "{out}"
    );
}

#[test]
fn on_local_runs_the_local_steps_as_before() {
    let w = on_world("pl-on-local", "[fleet.sendmeter.pipeline.deploy]\non = \"local\"\n");
    pipeline(
        &w,
        "deploy",
        "on = [\"card\"]\n[[step]]\nname = \"ship\"\nrun = \"echo shipped\"\nheavy = false\n",
    );
    let fake = Fake::default();
    let r = Host::new(&fake);
    let (id, code, out) = started(&w, &r, "deploy");
    assert_eq!(code, 0, "{out}");
    assert_eq!(runs::get(&w.c, id).unwrap().unwrap().state, "success");
    let log = std::fs::read_to_string(&runs::steps(&w.c, id).unwrap()[0].log_path).unwrap();
    assert!(log.contains("shipped"), "{log}");
    assert!(!fake.called("gh "), "{:?}", fake.calls.borrow());
    assert!(kinds(&w, "pipeline-dispatched").is_empty());
}

#[test]
fn an_approve_step_on_a_mirror_pipeline_is_the_owners_card_before_any_dispatch() {
    let w = on_world(
        "pl-on-approve",
        "[fleet.sendmeter.pipeline.testflight]\non = \"mirror:github\"\nrunner = \"macos-latest\"\n",
    );
    let toml = "on = [\"card\"]\n[[step]]\nname = \"ok\"\nrun = \"true\"\nheavy = false\napprove = true\n\n\
        [[step]]\nname = \"upload\"\nrun = \"echo uploaded\"\nsecrets = [\"ASC_KEY\"]\n";
    pipeline(&w, "testflight", toml);
    let fake = mirror_fake(&[]);
    let (id, code, out) = started(&w, &Host::new(&fake), "testflight");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("step ok waits for the owner's run card r1"), "{out}");
    assert!(posts(&fake).is_empty() && kinds(&w, "pipeline-dispatched").is_empty());

    let fake = mirror_fake(&[]);
    let r = Host::new(&fake);
    pass(&w, &r);
    assert!(
        r.starts().is_empty() && posts(&fake).is_empty(),
        "nothing goes before the tap"
    );

    let cfg = Config::load(&w.c.config).unwrap();
    drover::card::settle(&w.c, &cfg, &r, "r1", true, None).unwrap();
    let approve = ["pipeline", "approve", "sendmeter", &id.to_string(), "ok"];
    assert_eq!(run(&w.c, &r, &approve).0, 0);
    let (code, out) = go(&w, &r, id);
    assert_eq!(code, 0, "{out}");
    let sha = runs::get(&w.c, id).unwrap().unwrap().sha;
    assert_eq!(
        posts(&fake),
        [json!({"ref": "staging", "inputs": {"sha": sha, "runner": "macos-latest"}})]
    );
}

#[test]
fn doctor_warns_when_a_mirror_pipelines_workflow_is_missing_on_the_integration_branch() {
    let w = on_world(
        "pl-on-doctor",
        "[fleet.sendmeter.pipeline.testflight]\non = \"mirror:github\"\n",
    );
    let probe = "gh api repos/owner/app/contents/.github/workflows/testflight.yml?ref=staging";
    let line = "pipeline.testflight.on = \"mirror:github\": testflight.yml is not on github's staging branch";
    let fake = Fake::default().once_err(probe, 1, "gh: Not Found (HTTP 404)");
    let (_, out) = run(&w.c, &Host::new(&fake), &["doctor"]);
    assert!(out.contains(line), "{out}");

    let fake = Fake::default().reply(probe, "{\"name\":\"testflight.yml\"}");
    let (_, out) = run(&w.c, &Host::new(&fake), &["doctor"]);
    assert!(fake.called(probe), "{:?}", fake.calls.borrow());
    assert!(!out.contains("pipeline.testflight"), "{out}");
}

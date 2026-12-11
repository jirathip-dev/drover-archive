use super::super::{exec, g, local_cfg};
use super::{all, kinds, pass, started, steps, Host, World, HOLD};
use crate::common::*;
use serde_json::json;
use std::path::{Path, PathBuf};

fn step(name: &str, more: &str, seen: &Path) -> String {
    let s = seen.display();
    format!("[[step]]\nname = \"{name}\"\nrun = \"echo x >> {s}/{name}\"\nheavy = false\n{more}")
}

fn setup(name: &str, pipes: impl FnOnce(&Path) -> Vec<(&'static str, String)>) -> (World, PathBuf, PathBuf) {
    let d = tmpdir(name);
    let (adm, forge, seen) = (d.join("adm"), d.join("forge/sendmeter.git"), d.join("seen"));
    std::fs::create_dir_all(&adm).unwrap();
    std::fs::create_dir_all(&seen).unwrap();
    g(&adm, &["init", "-q", "-b", "staging"]);
    write_files(&adm, &[("meter.txt", "one\n")]);
    for (p, text) in pipes(&seen) {
        write_files(&adm, &[(&format!(".drover/pipelines/{p}.toml"), text.as_str())]);
    }
    g(&adm, &["add", "-A"]);
    g(&adm, &["commit", "-qm", "init"]);
    std::fs::create_dir_all(forge.parent().unwrap()).unwrap();
    g(
        &d,
        &[
            "clone",
            "-q",
            "--bare",
            &adm.to_string_lossy(),
            &forge.to_string_lossy(),
        ],
    );
    let cfg = local_cfg(&forge, &adm, "");
    let mut c = ctx(&d.join("drover"), &cfg);
    let stub = d.join("bin/drover");
    std::fs::create_dir_all(stub.parent().unwrap()).unwrap();
    std::fs::write(&stub, HOLD).unwrap();
    exec(&stub);
    c.exe = stub.to_string_lossy().into_owned();
    (
        World {
            c,
            work: d.join("work"),
            adm,
        },
        forge,
        seen,
    )
}

fn write_files(dir: &Path, files: &[(&str, &str)]) {
    for (p, text) in files {
        let at = dir.join(p);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, text).unwrap();
    }
}

fn merged(w: &World, forge: &Path, r: &Host, p: &str, files: &[(&str, &str)]) -> u64 {
    write_files(&w.adm, files);
    g(&w.adm, &["add", "-A"]);
    g(&w.adm, &["commit", "-qm", &format!("staging: {}", files.len())]);
    g(&w.adm, &["push", "-q", &forge.to_string_lossy(), "HEAD:staging"]);
    let out = pass(w, r);
    let last = all(w, Some(p))[0].clone();
    if last.state == "running" {
        run(&w.c, r, &["pipeline", "run", "sendmeter", &last.id.to_string()]);
    }
    assert!(out.contains("(merge into staging)"), "{out}");
    last.id
}

fn times(seen: &Path, name: &str) -> usize {
    std::fs::read_to_string(seen.join(name)).map_or(0, |t| t.lines().count())
}

fn pair(a: &str, b: &str) -> (String, String) {
    (a.to_string(), b.to_string())
}

#[test]
fn a_docs_only_merge_skips_a_pipeline_whose_paths_it_misses() {
    let fake = Fake::default();
    let r = Host::new(&fake);
    let (w, forge, seen) = setup("pl-paths-skip", |seen| {
        vec![(
            "api",
            format!(
                "on = [\"merge\"]\npaths = [\"src/**\"]\npaths_ignore = [\"src/**/*.md\"]\n{}",
                step("api", "", seen)
            ),
        )]
    });
    pass(&w, &r);
    let first = merged(&w, &forge, &r, "api", &[("src/lib.rs", "fn a() {}\n")]);
    assert_eq!(all(&w, Some("api"))[0].state, "success");
    let docs = merged(&w, &forge, &r, "api", &[("docs/a.md", "a\n"), ("src/notes.md", "n\n")]);
    assert_ne!(docs, first);
    let run_ = runs_of(&w, docs);
    assert_eq!((run_.state.as_str(), run_.why.as_str()), ("skipped", "paths"));
    assert!(steps(&w, docs).is_empty(), "no step runs");
    assert_eq!(times(&seen, "api"), 1);
    assert!(kinds(&w, "pipeline-failed").is_empty());
    let (code, out) = run(&w.c, &r, &["pipeline", "runs", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(&format!("run {docs} api merge at")), "{out}");
    assert!(out.contains("staging skipped (paths)"), "{out}");
    let (code, out) = run(&w.c, &r, &["pipeline", "ls", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(&format!("last run {docs} skipped (paths) at")), "{out}");
    pass(&w, &r);
    assert_eq!(all(&w, Some("api")).len(), 2, "once per merge");
    merged(&w, &forge, &r, "api", &[("src/lib.rs", "fn b() {}\n")]);
    assert_eq!(times(&seen, "api"), 2, "a merge into its paths runs it");
}

fn runs_of(w: &World, id: u64) -> drover::pipelines::runs::Run {
    drover::pipelines::runs::get(&w.c, id).unwrap().unwrap()
}

#[test]
fn a_step_whose_paths_a_merge_misses_is_skipped_and_the_run_is_green_from_the_rest() {
    let fake = Fake::default();
    let r = Host::new(&fake);
    let web = "[[step]]\nname = \"web\"\nrun = \"exit 1\"\nheavy = false\npaths = [\"web/**\"]\n";
    let (w, forge, _) = setup("pl-paths-step", |seen| {
        vec![(
            "ci",
            format!(
                "on = [\"merge\"]\n{}{web}{}",
                step("rust", "paths = [\"src/**\"]\n", seen),
                step("all", "", seen)
            ),
        )]
    });
    pass(&w, &r);
    let id = merged(&w, &forge, &r, "ci", &[("src/lib.rs", "fn a() {}\n")]);
    assert_eq!(
        steps(&w, id),
        [pair("rust", "success"), pair("web", "skipped"), pair("all", "success")]
    );
    assert_eq!(runs_of(&w, id).state, "success");
    let log = drover::pipelines::runs::steps(&w.c, id).unwrap()[1].log_path.clone();
    let log = std::fs::read_to_string(log).unwrap();
    assert!(log.contains("web: skipped (paths)"), "{log}");
    let id = merged(&w, &forge, &r, "ci", &[("web/app.ts", "x\n")]);
    assert_eq!(runs_of(&w, id).state, "failure", "a merge into web/ runs the red step");
}

#[test]
fn a_step_with_paths_is_reused_across_merges_that_touch_only_other_paths() {
    let fake = Fake::default();
    let r = Host::new(&fake);
    let (w, forge, seen) = setup("pl-paths-reuse", |seen| {
        vec![(
            "ci",
            format!(
                "on = [\"merge\"]\n{}{}",
                step("rust", "paths = [\"src/**\", \"Cargo.toml\"]\n", seen),
                step("all", "", seen)
            ),
        )]
    });
    pass(&w, &r);
    let first = merged(
        &w,
        &forge,
        &r,
        "ci",
        &[("src/lib.rs", "fn a() {}\n"), ("web/a.ts", "1\n")],
    );
    let second = merged(&w, &forge, &r, "ci", &[("web/a.ts", "2\n")]);
    let third = merged(&w, &forge, &r, "ci", &[("docs/a.md", "3\n")]);
    assert_eq!(steps(&w, first), [pair("rust", "success"), pair("all", "success")]);
    for id in [second, third] {
        assert_eq!(steps(&w, id), [pair("rust", "reused"), pair("all", "success")]);
        let s = drover::pipelines::runs::steps(&w.c, id).unwrap();
        assert_eq!(s[0].reused_from, Some(first));
    }
    assert_eq!((times(&seen, "rust"), times(&seen, "all")), (1, 3));
    let run_ = runs_of(&w, first);
    let first_steps = drover::pipelines::runs::steps(&w.c, first).unwrap();
    assert_ne!(run_.tree, "");
    assert_eq!(
        drover::pipelines::filter::tree(&run_, &first_steps[0].spec, None),
        run_.tree
    );
    let (code, out) = run(&w.c, &r, &["pipeline", "stats", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("  rust: 3 runs · 66% reused"), "{out}");
    let id = merged(&w, &forge, &r, "ci", &[("src/lib.rs", "fn b() {}\n")]);
    assert_eq!(steps(&w, id), [pair("rust", "success"), pair("all", "success")]);
}

#[test]
fn a_card_run_ignores_the_paths_filters() {
    let fake = Fake::default();
    let r = Host::new(&fake);
    let (w, forge, seen) = setup("pl-paths-card", |seen| {
        vec![(
            "ci",
            format!(
                "on = [\"merge\", \"card\"]\npaths = [\"src/**\"]\n{}",
                step("web", "paths = [\"web/**\"]\n", seen)
            ),
        )]
    });
    pass(&w, &r);
    let docs = merged(&w, &forge, &r, "ci", &[("docs/a.md", "a\n")]);
    assert_eq!(runs_of(&w, docs).state, "skipped");
    let (id, code, out) = started(&w, &r, "ci");
    assert_eq!(code, 0, "{out}");
    assert_eq!(steps(&w, id), [pair("web", "success")]);
    assert_eq!(times(&seen, "web"), 1);
}

#[test]
fn a_bad_paths_glob_is_pipeline_invalid() {
    let fake = Fake::default();
    let r = Host::new(&fake);
    let (w, _, _) = setup("pl-paths-bad", |_| {
        vec![
            (
                "bad",
                "on = [\"merge\"]\npaths = [\"/src/**\"]\n[[step]]\nname = \"x\"\nrun = \"true\"\n".into(),
            ),
            (
                "check",
                "on = [\"head\"]\npaths = [\"src/**\"]\n[[step]]\nname = \"x\"\nrun = \"true\"\n".into(),
            ),
            (
                "worse",
                "on = [\"merge\"]\n[[step]]\nname = \"x\"\nrun = \"true\"\npaths_ignore = [\"web/[a-z]*\"]\n".into(),
            ),
        ]
    });
    pass(&w, &r);
    let alerts = kinds(&w, "pipeline-invalid");
    let got: Vec<_> = alerts
        .iter()
        .map(|a| (a.data["file"].clone(), a.data["line"].clone()))
        .collect();
    assert_eq!(
        got,
        [
            (json!(".drover/pipelines/bad.toml"), json!(2)),
            (json!(".drover/pipelines/check.toml"), json!(2)),
            (json!(".drover/pipelines/worse.toml"), json!(5)),
        ],
        "{alerts:?}"
    );
    assert!(
        alerts[0].data["error"].as_str().unwrap().contains("not relative"),
        "{alerts:?}"
    );
    assert!(
        alerts[2].data["error"].as_str().unwrap().contains("`*`, `**` and `?`"),
        "{alerts:?}"
    );
}

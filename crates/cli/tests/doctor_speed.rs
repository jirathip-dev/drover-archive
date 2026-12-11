use crate::common;
use common::{ctx, run, tmpdir, Fake};
use drover::events::{append, Event};
use drover::runner::{Out, Real, Runner};
use serde_json::json;
use std::path::Path;
use std::process::Command;

struct Git<'a>(&'a Fake);

impl Runner for Git<'_> {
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
    fn sleep(&self, _: u64) {}
}

fn fleet(d: &Path, extra: &str) -> String {
    format!(
        "[fleet.sendmeter]\nrepo = \"o/sendmeter\"\nlocal = \"{}\"\nintegration = \"staging\"\nmerge_label = \"off\"\n{extra}\n\
         [fleet.sendmeter.role.impl]\nharness = \"claude\"\n",
        d.join("local").display()
    )
}

fn doctor(c: &drover::Ctx, fake: &Fake) -> Vec<String> {
    let (_, out) = run(c, &Git(fake), &["doctor"]);
    out.lines().filter(|l| l.starts_with('!')).map(String::from).collect()
}

fn has(rows: &[String], pre: &str) -> Vec<String> {
    rows.iter().filter(|l| l.starts_with(pre)).cloned().collect()
}

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
}

fn repo(d: &Path, files: &[(&str, &str)]) {
    let local = d.join("local");
    std::fs::create_dir_all(&local).unwrap();
    git(&local, &["init", "-q", "-b", "staging"]);
    for (p, text) in files {
        std::fs::create_dir_all(local.join(p).parent().unwrap()).unwrap();
        std::fs::write(local.join(p), text).unwrap();
    }
    git(&local, &["add", "-A"]);
    git(
        &local,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "seed",
            "--allow-empty",
        ],
    );
}

#[test]
fn done_checks_the_fast_tier_already_runs_are_flagged_and_others_are_not() {
    let d = tmpdir("doc-dupes");
    repo(&d, &[(".gatekeeper/gates/law-flow.toml", "run = \"true\"\n")]);
    let list = "local_check = \"./.gatekeeper/run check\"\ndone_checks = [\"drover arch-check\", \"cargo fmt --check\", \
                \"./.gatekeeper/run check --gate local/law-flow\", \"./.gatekeeper/run check --gate local/nope\", \"npm run lint\"]";
    let c = ctx(&d, &fleet(&d, list));
    let rows = has(&doctor(&c, &Fake::default()), "! done_checks sendmeter");
    assert_eq!(rows.len(), 3, "{rows:#?}");
    for e in ["drover arch-check", "cargo fmt --check", "--gate local/law-flow"] {
        assert!(
            rows.iter()
                .any(|l| l.contains(e) && l.contains("fast tier already runs it")),
            "{e}: {rows:#?}"
        );
    }
    let d = tmpdir("doc-dupes-none");
    repo(&d, &[]);
    let c = ctx(
        &d,
        &fleet(&d, "done_checks = [\"drover arch-check\", \"npm run lint\"]"),
    );
    assert!(
        has(&doctor(&c, &Fake::default()), "! done_checks").is_empty(),
        "no local_check: nothing runs them twice"
    );
}

#[test]
fn a_pipeline_on_every_head_and_a_release_build_on_staging_are_flagged() {
    let d = tmpdir("doc-pipes");
    let lint = "on = [\"head\"]\n\n[[step]]\nname = \"lint\"\nrun = \"npm run lint\"\n";
    let pack =
        "on = [\"merge\"]\nbranch = [\"staging\"]\n\n[[step]]\nname = \"build\"\nrun = \"cargo build --release\"\n\n\
                [[step]]\nname = \"notarize\"\nrun = \"xcrun notarytool submit x.zip\"\n";
    repo(
        &d,
        &[
            (".drover/pipelines/lint.toml", lint),
            (".drover/pipelines/pack.toml", pack),
        ],
    );
    let c = ctx(&d, &fleet(&d, ""));
    let rows = has(&doctor(&c, &Fake::default()), "! pipeline sendmeter");
    assert_eq!(rows.len(), 3, "{rows:#?}");
    assert!(
        rows.iter()
            .any(|l| l.contains(".drover/pipelines/lint.toml runs on every head (step `lint`)")),
        "{rows:#?}"
    );
    for step in ["build", "notarize"] {
        let want = format!(".drover/pipelines/pack.toml step `{step}` builds a release on staging");
        assert!(rows.iter().any(|l| l.contains(&want)), "{want}: {rows:#?}");
    }
    let d = tmpdir("doc-pipes-none");
    let pack = pack.replace("[\"staging\"]", "[\"main\"]");
    repo(&d, &[(".drover/pipelines/pack.toml", &pack)]);
    let c = ctx(&d, &fleet(&d, ""));
    assert_eq!(has(&doctor(&c, &Fake::default()), "! pipeline"), Vec::<String>::new());
}

#[test]
fn a_ready_qualified_runners_machine_with_no_check_on_is_flagged() {
    let d = tmpdir("doc-runners");
    let c = ctx(&d, &fleet(&d, ""));
    let ls =
        "pool: 0/0 VMs, $0.00 of $120 this month\nair: macos ssh ready, slots 0/1, sendmeter qualified 2026-12-06\n";
    let rows = doctor(&c, &Fake::default().reply("runners machine ls", ls));
    let line = "! runners sendmeter — air is ready and qualified for sendmeter but the fleet has no check_on → set [fleet.sendmeter] check_on = \"macos\"";
    assert_eq!(has(&rows, "! runners sendmeter"), [line], "{rows:#?}");
    let other = ls.replace("sendmeter qualified", "berth qualified");
    let rows = doctor(&c, &Fake::default().reply("runners machine ls", &other));
    assert!(has(&rows, "! runners sendmeter").is_empty(), "{rows:#?}");
    let c = ctx(&d, &fleet(&d, "check_on = \"macos\""));
    let rows = doctor(&c, &Fake::default().reply("runners machine ls", ls));
    assert!(has(&rows, "! runners sendmeter").is_empty(), "{rows:#?}");
}

#[test]
fn a_wal_over_wal_max_mb_is_flagged_and_a_small_one_is_not() {
    let d = tmpdir("doc-wal");
    let c = ctx(&d, &fleet(&d, "\n[limits]\nwal_max_mb = 1\n"));
    append(
        &c.state,
        &Event::new(c.now, "sendmeter", None, "queue", json!({"op": "add", "issues": [1]})),
    )
    .unwrap();
    assert_eq!(has(&doctor(&c, &Fake::default()), "! state.db"), Vec::<String>::new());
    let reader = rusqlite::Connection::open(drover::db::file(&c.state)).unwrap();
    reader.execute_batch("BEGIN; SELECT COUNT(*) FROM events;").unwrap();
    let big = "x".repeat(8 << 10);
    for i in 0..300 {
        append(
            &c.state,
            &Event::new(c.now + i, "sendmeter", Some(1), "stall", json!({"r": big})),
        )
        .unwrap();
    }
    reader.execute_batch("COMMIT").unwrap();
    let rows = has(&doctor(&c, &Fake::default()), "! state.db");
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert!(rows[0].contains("over wal_max_mb (1 MB)"), "{rows:#?}");
}

#[test]
fn worktree_folders_of_merged_or_closed_issues_are_counted_old_lane_names_too() {
    let d = tmpdir("doc-trees");
    let c = ctx(&d, &fleet(&d, ""));
    let spawn =
        |n: u64| json!({"role": "impl", "agent": format!("sendmeter-impl-{n}"), "branch": format!("issue-{n}")});
    for (n, end) in [(5, Some("merged")), (6, Some("closed")), (7, None)] {
        append(&c.state, &Event::new(c.now, "sendmeter", Some(n), "spawn", spawn(n))).unwrap();
        if let Some(k) = end {
            append(&c.state, &Event::new(c.now, "sendmeter", Some(n), k, json!({}))).unwrap();
        }
    }
    let root = c.worktrees.join("sendmeter");
    std::fs::create_dir_all(root.join("issue-7")).unwrap();
    assert!(
        has(&doctor(&c, &Fake::default()), "! worktrees").is_empty(),
        "an open issue's folder"
    );
    std::fs::create_dir_all(root.join("issue-5")).unwrap();
    std::fs::create_dir_all(root.join("berth-rev-6-r1")).unwrap();
    std::fs::write(root.join("issue-5/big"), vec![0u8; 1 << 20]).unwrap();
    let rows = has(&doctor(&c, &Fake::default()), "! worktrees");
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert!(
        rows[0].starts_with("! worktrees — 2 folders of merged or closed issues remain ("),
        "{rows:#?}"
    );
}

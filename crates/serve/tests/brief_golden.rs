use crate::common;
use common::*;
use drover::events::{append, Event};
use serde_json::json;
use std::path::Path;

const DESIGN: &str = "\n[fleet.api.role.design]\nharness = \"claude\"\nprofile = \"fleet-design\"\n\n[fleet.api.role.verify]\nharness = \"claude\"\nprofile = \"fleet-verify\"\n";

fn fake() -> Fake {
    fake_spec(r#"{"title":"Fix the meter","body":"AC: it {works} \\ `ok`"}"#)
}

fn fake_spec(issue: &str) -> Fake {
    Fake::default()
        .reply("gh issue view 12", issue)
        .once_err("git -C /tmp/does-not-matter/api show origin/staging:", 128, "no rules")
        .once_err("git -C /tmp/does-not-matter/api show origin/staging:", 128, "no rules")
        .once_err("git -C /tmp/does-not-matter/api show origin/staging:", 128, "no rules")
        .reply("git -C /tmp/does-not-matter/api show origin/staging:.blocks", "")
        .reply("git -C", "0\n")
        .reply("which shed", "/opt/shed/bin/shed\n")
}

fn seed_brief_state(c: &drover::Ctx, name: &str, issue: &str, fail: bool) {
    std::fs::write(c.config.with_file_name("policy.md"), "OWNER-POLICY-LINE\n").unwrap();
    if fail {
        let body = "FAIL\n\n1. **blocking**: src/x.rs:3 off by {one}.";
        let data = json!({"verdict": "FAIL", "sha": "a".repeat(40), "body": body});
        append(&c.state, &Event::new(10, "api", Some(12), "verdict", data)).unwrap();
    }
    if name.ends_with("-design") {
        let data = json!({"role": "design", "design_folder": "12-meter", "design_sha": "b".repeat(40)});
        append(&c.state, &Event::new(9, "api", Some(12), "design-approved", data)).unwrap();
    }
    if name.ends_with("repro") {
        assert_eq!(run(c, &fake(), &["queue", "api", "add", issue, "--repro"]).0, 0);
    }
}

fn write_skills(wt: &Path) {
    let skill = |n: &str, text: &str| {
        std::fs::create_dir_all(wt.join(".agents/skills").join(n)).unwrap();
        std::fs::write(wt.join(".agents/skills").join(n).join("SKILL.md"), text).unwrap();
    };
    skill(
        "ship-it",
        "---\nname: ship-it\ndescription: Cut a release.\n---\nSecret body steps.\n",
    );
    skill("broken", "no front matter here\n");
    skill(
        "wordy",
        &format!("---\nname: wordy\ndescription: {}\n---\n", "x".repeat(1025)),
    );
}

fn write_scoped_skills(wt: &Path) {
    let skill = |n: &str, scope: &str| {
        std::fs::create_dir_all(wt.join(".agents/skills").join(n)).unwrap();
        let text = format!("---\nname: {n}\ndescription: The {n} steps.\n{scope}---\nBody.\n");
        std::fs::write(wt.join(".agents/skills").join(n).join("SKILL.md"), text).unwrap();
    };
    skill("everyone", "");
    skill("rev-only", "roles: [rev]\n");
    skill("impl-only", "roles: [\"impl\"]\n");
    skill("core-docs", "paths:\n  - crates/core/**\n");
    skill("web-ui", "paths: [\"web/**\"]\n");
    skill("bad-scope", "roles: impl\n");
}

fn brief_runner(c: &drover::Ctx, name: &str, role: &str, diff_files: Option<&str>) -> Fake {
    let mut r = if name.ends_with("-ac") {
        fake_spec(&json!({"title": "Fix the meter", "body": AC_SPEC}).to_string())
    } else {
        fake()
    };
    if let Some(files) = diff_files {
        let wt = brief_path(c, role).parent().unwrap().to_path_buf();
        r = r.once(&format!("git -C {} diff --name-only", wt.display()), 0, files);
    }
    if name.ends_with("scoped") {
        let wt = brief_path(c, role).parent().unwrap().to_path_buf();
        write_scoped_skills(&wt);
        r = r.once(&format!("git -C {} status", wt.display()), 0, "");
    }
    if name.ends_with("recipes") {
        let wt = c.worktrees.join("api/issue-12");
        std::fs::create_dir_all(wt.join(".drover")).unwrap();
        std::fs::write(wt.join(".drover/recipes.md"), "### A new verb\n\n- Edit: cli.rs\n").unwrap();
        r = r.once(&format!("git -C {} status", wt.display()), 0, "");
    }
    if name.ends_with("rev-instructions") {
        let wt = c.worktrees.join("api/rev-12-r1/.agents");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join("instructions.md"), "PR-REWRITTEN-TEXT\n").unwrap();
        let show = "git -C /tmp/does-not-matter/api show origin/staging:.agents/instructions.md";
        let out = drover::runner::Out {
            code: 0,
            stdout: "INTEGRATION-TEXT\n".into(),
            stderr: String::new(),
        };
        r.onces.borrow_mut().insert(0, (show.into(), out));
        r = r.once(&format!("git -C {} status", wt.parent().unwrap().display()), 0, "");
    }
    if name.ends_with("skills") {
        let wt = c.worktrees.join("api/issue-12");
        write_skills(&wt);
        std::fs::write(wt.join("AGENTS.md"), "Run just check.\n").unwrap();
        std::fs::write(wt.join(".agents/instructions.md"), "Run just gen.\n").unwrap();
        r = r.once(&format!("git -C {} status", wt.display()), 0, "");
    }
    r
}

fn brief_path(c: &drover::Ctx, role: &str) -> std::path::PathBuf {
    match role {
        "rev" => c.worktrees.join("api/rev-12-r1/.brief.md"),
        "verify" => c.worktrees.join("api/verify-12-r1/.brief.md"),
        "design" => c.worktrees.join("api/design-12/.brief.md"),
        _ => c.worktrees.join("api/issue-12/.brief.md"),
    }
}

fn brief_with(
    name: &str,
    issue: &str,
    role: &str,
    fail: bool,
    update: bool,
    extra_cfg: &str,
    diff_files: Option<&str>,
) -> String {
    let d = tmpdir(&format!("brief-{name}"));
    let mut base = CONFIG
        .replace("jirathip-dev/sendmeter", "acme/api")
        .replace("sendmeter", "api");
    if !extra_cfg.is_empty() {
        base = base.replacen("[fleet.api]\n", &format!("[fleet.api]\n{extra_cfg}"), 1);
    }
    let c = ctx(&d, &(base + DESIGN));
    let sh = FakeShed::new();
    sh.attach(&c);
    seed_brief_state(&c, name, issue, fail);
    let r = brief_runner(&c, name, role, diff_files);
    let args = ["spawn", "api", issue, role, "--update"];
    let (code, out) = run(&c, &r, &args[..4 + usize::from(update)]);
    assert!(code == 0 || code == 4, "{name}: {code} {out}");
    std::fs::read_to_string(brief_path(&c, role))
        .unwrap()
        .replace(d.to_str().unwrap(), "<TMP>")
}

fn skill(role: &str) -> String {
    let base = CONFIG
        .replace("jirathip-dev/sendmeter", "acme/api")
        .replace("sendmeter", "api");
    let c = ctx(&tmpdir(&format!("skill-{role}")), &(base + DESIGN));
    let (code, out) = run(
        &c,
        &Fake::default(),
        &["help", "--skill", "--fleet", "api", "--role", role],
    );
    assert_eq!(code, 0, "{out}");
    out
}

fn brief(name: &str, issue: &str, role: &str, fail: bool, update: bool) -> String {
    if name == "rev-security" {
        return brief_with(
            name,
            issue,
            role,
            fail,
            update,
            "sensitive_paths = [\"crates/core/src/hook.rs\", \"crates/server/src/**\"]\n",
            Some("crates/core/src/hook.rs\ncrates/server/src/serve/v1.rs\nREADME.md\n"),
        );
    }
    brief_with(name, issue, role, fail, update, "", None)
}

#[test]
fn lane_briefs_match_staging() {
    let cases = [
        ("impl", "12", "impl", false, false),
        ("impl-recipes", "12", "impl", false, false),
        ("impl-fix", "12", "impl", true, false),
        ("impl-update", "12", "impl", false, true),
        ("rev", "12", "rev", false, false),
        ("design", "12", "design", false, false),
        ("impl-repro", "12", "impl", false, false),
        ("rev-repro", "12", "rev", false, false),
        ("rev-security", "12", "rev", false, false),
        ("impl-design", "12", "impl", false, false),
        ("rev-design", "12", "rev", false, false),
        ("verify-design", "12", "verify", false, false),
    ];
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/briefs");
    for (name, issue, role, fail, update) in cases {
        let got = brief(name, issue, role, fail, update);
        let file = dir.join(format!("{name}.md"));
        if std::env::var_os("BLESS").is_some() {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&file, &got).unwrap();
        }
        assert_eq!(
            got,
            std::fs::read_to_string(&file).unwrap(),
            "{name} brief differs from staging's"
        );
    }
}

const AC_SPEC: &str = "Meter it.\n\n## AC\n\n- [ ] The meter counts each retry once.\n- `drover x` exits 0.\n\n\
## Amendments\n\n- **Amendment (2026-12-01)**: A zero-byte send counts too.\n";

#[test]
fn an_impl_brief_scaffolds_the_exact_ac_check_lines_and_turn_done_reads_them_back() {
    let imp = brief("scaffold-impl-ac", "12", "impl", false, false);
    let block = imp
        .split("```markdown\n")
        .nth(1)
        .and_then(|b| b.split("```").next())
        .unwrap_or_else(|| panic!("no scaffold: {imp}"));
    let want = drover::ac_check::lines(AC_SPEC);
    assert_eq!(want.len(), 3, "{want:?}");
    for a in &want {
        assert!(
            block.contains(&format!("- \"{a}\" — <file:line or test>")),
            "{a}: {block}"
        );
    }
    let unfilled = drover::ac_check::missing(AC_SPEC, block).unwrap_or_default();
    assert!(unfilled.contains("names no `file:line`"), "{unfilled}");
    let filled = block.replace("<file:line or test>", "crates/meter/src/send.rs:41");
    assert_eq!(drover::ac_check::missing(AC_SPEC, &filled), None, "{filled}");
    let rev = brief("scaffold-rev-ac", "12", "rev", false, false);
    assert!(!rev.contains("## AC check scaffold"), "{rev}");
    let plain = brief("scaffold-impl", "12", "impl", false, false);
    assert!(
        !plain.contains("## AC check scaffold"),
        "no AC section, no scaffold: {plain}"
    );
}

#[test]
fn the_skills_carry_the_test_antipatterns() {
    let (rev, imp) = (skill("rev"), skill("impl"));
    for w in [
        "re-implement production logic instead of exercising it",
        "assert only mock calls or values their own mocks supplied",
        "a fixture that bypasses the real server path",
        "pixel or interaction coverage from static markup",
        "persistence at a path the code never writes",
        "a capability flag instead of delivery or acknowledgement",
        "without hitting the real rejection path",
        "real time or networks instead of fake clocks",
        "Production code added only for tests",
    ] {
        assert!(rev.contains(w) && imp.contains(w), "missing {w}");
    }
    assert!(rev.contains("## Tests that don't count"), "{rev}");
    assert!(
        imp.contains("## Write tests that would fail without your change"),
        "{imp}"
    );
    assert!(rev.contains("`Tests checked against anti-patterns: yes`"), "{rev}");
    assert!(
        rev.contains("has a `## Parity` section in its body") && rev.contains("without an owner q-number"),
        "{rev}"
    );
}

#[test]
fn the_rev_skill_says_formatter_layout_is_never_a_finding() {
    let rev = skill("rev");
    assert!(
        rev.contains("Formatter layout is never a finding (#2047)")
            && rev.contains("run the repo's formatter check on that file")
            && rev.contains("If the formatter\n  requires that layout, drop the finding"),
        "{rev}"
    );
}

#[test]
fn only_a_repro_issues_briefs_carry_the_repro_steps() {
    let (imp, rev) = (
        brief("r-impl-repro", "12", "impl", false, false),
        brief("r-rev-repro", "12", "rev", false, false),
    );
    assert!(imp.contains("commit 1 holds only the regression test"), "{imp}");
    assert!(rev.contains("`Repro: run`") && rev.contains("`NO_REPRO`"), "{rev}");
    for b in [
        brief("r-impl", "12", "impl", false, false),
        brief("r-rev", "12", "rev", false, false),
    ] {
        assert!(!b.contains("--repro") && !b.contains("Repro:"), "{b}");
    }
}

#[test]
fn rev_brief_carries_security_section_only_when_diff_touches_sensitive_paths() {
    let cfg = "sensitive_paths = [\"crates/core/src/hook.rs\", \"crates/server/src/**\"]\n";
    let touching = brief_with(
        "sec-touch",
        "12",
        "rev",
        false,
        false,
        cfg,
        Some("crates/core/src/hook.rs\ncrates/server/src/serve/v1.rs\ndocs/other.md\n"),
    );
    assert!(touching.contains("\n## Security check\n"), "{touching}");
    assert!(
        touching
            .contains("This PR changes sensitive files: `crates/core/src/hook.rs`, `crates/server/src/serve/v1.rs`."),
        "{touching}"
    );
    assert!(!touching.contains("`docs/other.md`"), "{touching}");

    let non_touching = brief_with("sec-miss", "12", "rev", false, false, cfg, Some("docs/other.md\n"));
    assert!(
        !non_touching.contains("\n## Security check\n") && !non_touching.contains("This PR changes sensitive files:"),
        "{non_touching}"
    );

    let plain = brief("sec-none", "12", "rev", false, false);
    assert!(
        !plain.contains("\n## Security check\n") && !plain.contains("This PR changes sensitive files:"),
        "{plain}"
    );

    let verify = brief_with(
        "sec-verify",
        "12",
        "verify",
        false,
        false,
        cfg,
        Some("crates/core/src/hook.rs\n"),
    );
    assert!(
        !verify.contains("\n## Security check\n") && !verify.contains("This PR changes sensitive files:"),
        "{verify}"
    );
}

#[test]
fn a_repo_with_skills_lists_each_by_name_and_names_the_bad_ones_skipped() {
    let b = brief("impl-skills", "12", "impl", false, false);
    assert!(
        b.contains(
            "## Your skills (.agents/skills)\n\nRead one before you use it: `shed skill read <name>`.\n\n\
             - `ship-it`: Cut a release.\n\
             - skipped `.agents/skills/broken/SKILL.md`: no front matter"
        ) && b.contains("- skipped `.agents/skills/wordy/SKILL.md`: description is 1025 characters, at most 1024"),
        "{b}"
    );
    assert!(
        b.contains("## Repo instructions (.agents/instructions.md)\n\nRun just gen.\n\n")
            && !b.contains("Run just check.")
            && !b.contains("Secret body steps"),
        "{b}"
    );
    let none = brief("bare", "12", "impl", false, false);
    assert!(
        !none.contains("## Your skills") && !none.contains("## Repo instructions"),
        "{none}"
    );
}

#[test]
fn a_reviewer_gets_the_integration_heads_repo_instructions_never_the_prs_own() {
    let b = brief("rev-instructions", "12", "rev", false, false);
    assert!(
        b.contains("## Repo instructions (.agents/instructions.md)\n\nINTEGRATION-TEXT\n\n")
            && !b.contains("PR-REWRITTEN-TEXT"),
        "{b}"
    );
}

#[test]
fn a_first_impl_round_lists_every_skill_of_its_role_with_its_paths_hint() {
    let b = brief_with("impl-scoped", "12", "impl", false, false, "", Some(""));
    assert!(
        b.contains(
            "- `core-docs`: The core-docs steps. (paths: crates/core/**)\n\
             - `everyone`: The everyone steps.\n\
             - `impl-only`: The impl-only steps.\n\
             - `web-ui`: The web-ui steps. (paths: web/**)\n\
             - skipped `.agents/skills/bad-scope/SKILL.md`: `roles:` is a list of strings"
        ) && !b.contains("rev-only")
            && !b.contains("read before proceeding"),
        "{b}"
    );
}

#[test]
fn a_reviewer_gets_the_skills_its_diff_touches_first_and_never_another_roles_or_paths() {
    let b = brief_with(
        "rev-scoped",
        "12",
        "rev",
        false,
        false,
        "",
        Some("crates/core/src/x.rs\nREADME.md\n"),
    );
    assert!(
        b.contains(
            "- **read before proceeding**: `core-docs`: The core-docs steps. (paths: crates/core/**)\n\
             - `everyone`: The everyone steps.\n\
             - `rev-only`: The rev-only steps.\n"
        ) && !b.contains("impl-only")
            && !b.contains("web-ui"),
        "{b}"
    );
}

#[test]
fn a_fix_round_scopes_its_skills_by_the_prs_diff() {
    let b = brief_with(
        "impl-fix-scoped",
        "12",
        "impl",
        true,
        false,
        "",
        Some("web/src/board.ts\n"),
    );
    assert!(
        b.contains("- **read before proceeding**: `web-ui`: The web-ui steps. (paths: web/**)\n- `everyone`:")
            && !b.contains("core-docs")
            && !b.contains("rev-only"),
        "{b}"
    );
}

fn orchestrator_brief(repo: &str) -> String {
    let d = tmpdir(&format!("brief-orchestrator-{repo}"));
    let b = FakeShed::new();
    let cfg = format!(
        "{CONFIG}\n[fleet.sendmeter.role.orchestrator]\nharness = \"claude\"\n\n[fleet.sendmeter.runtime]\nkind = \"shed-acp\"\nsocket = \"{}\"\n",
        b.sock.display()
    );
    let mut c = ctx(&d, &cfg);
    c.exe = crate::common::drover_bin().into();
    assert_eq!(run(&c, &Fake::default(), &["profiles", "sync"]).0, 0);
    std::fs::write(c.config.with_file_name("policy.md"), "## Replies\n\n- Short.\n").unwrap();
    assert_eq!(run(&c, &Fake::default(), &["thread", "new", repo, "Golden"]).1, "t1\n");
    let agents = json!([{"id": "claude-acp", "version": "0.101.0", "distribution": "npx", "cmd": ["echo"]}]);
    let host = Fake::default()
        .reply("shed agents --json", &agents.to_string())
        .reply(
            "git -C /tmp/does-not-matter/sendmeter show origin/staging:.drover/orchestrator.md",
            "## This repo\n\n- Screens are drover-only.\n",
        )
        .reply(
            "git -C /tmp/does-not-matter/sendmeter rev-parse --short=7 origin/staging",
            "abc1234\n",
        );
    assert_eq!(run(&c, &b.cli(&host), &["thread", "say", "t1", "hi"]).0, 0);
    let at = c.state.with_file_name("orchestrator").join("t1/.brief.md");
    std::fs::read_to_string(at)
        .unwrap()
        .replace(d.to_str().unwrap(), "<TMP>")
}

#[test]
fn orchestrator_briefs_match_staging() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/briefs");
    for (name, repo) in [("orchestrator", "sendmeter"), ("orchestrator-all", "all")] {
        let got = orchestrator_brief(repo);
        let file = dir.join(format!("{name}.md"));
        if std::env::var_os("BLESS").is_some() {
            std::fs::write(&file, &got).unwrap();
        }
        assert_eq!(
            got,
            std::fs::read_to_string(&file).unwrap(),
            "{name} brief differs from staging's"
        );
    }
}

#[test]
fn lane_briefs_carry_no_owner_policy() {
    for (name, role) in [("np-impl", "impl"), ("np-rev", "rev")] {
        let b = brief(name, "12", role, false, false);
        assert!(
            !b.contains("OWNER-POLICY-LINE") && !b.contains("## Owner policy"),
            "{b}"
        );
    }
}

#[test]
fn a_lane_brief_is_one_always_on_line_and_the_skill_carries_its_role_prompt() {
    let b = brief("one-line", "12", "impl", false, false);
    let mut lines = b.lines().skip(2);
    assert_eq!(
        lines.next().unwrap(),
        "You are the drover impl lane api-impl-12 on api#12 (acme/api). Hard nos: never merge, never push to the integration branch or main, never edit fleet or harness config, no host installs or containers, never print or send a secret. Read the drover skill (`drover help --skill --fleet api --role impl`) before you start: it carries your role prompt and the usage doc."
    );
    assert_eq!(lines.next(), Some(""));
    assert!(
        !b.contains("# ROLE: IMPLEMENTER") && !b.contains("# drover — usage for agents"),
        "{b}"
    );
    assert!(b.contains("## Shared rules (rules/shared.md)"), "{b}");
    let s = skill("impl");
    assert!(s.starts_with("# The drover skill: the impl lane (drover "), "{s}");
    assert!(
        s.contains("# ROLE: IMPLEMENTER") && s.contains("# drover — usage for agents"),
        "{s}"
    );
    assert!(s.contains("## Write tests that would fail without your change"), "{s}");
}

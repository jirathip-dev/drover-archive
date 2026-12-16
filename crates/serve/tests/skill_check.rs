use crate::common::tmpdir;
use std::path::Path;

fn skill(root: &Path, name: &str, front: &str, body_lines: usize) {
    let dir = root.join(".agents/skills").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let head = format!("---\nname: {name}\ndescription: The {name} steps.\n{front}---\n");
    let used = head.lines().count();
    std::fs::write(
        dir.join("SKILL.md"),
        head + &"step\n".repeat(body_lines.saturating_sub(used)),
    )
    .unwrap();
}

fn check(root: &Path) -> (i32, String) {
    drover(root, &["skill-check"])
}

fn weight(root: &Path, args: &[&str]) -> (i32, String) {
    drover(root, &[&["skill", "weight"], args].concat())
}

fn drover(root: &Path, args: &[&str]) -> (i32, String) {
    let o = std::process::Command::new(crate::common::drover_bin())
        .args(args)
        .env("HOME", root.join("home"))
        .env("FLEET_CONFIG", root.join("none.toml"))
        .current_dir(root)
        .output()
        .unwrap();
    (
        o.status.code().unwrap(),
        String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr),
    )
}

#[test]
fn a_valid_repo_passes_with_examples_beside_a_skill_and_no_instructions_file() {
    let d = tmpdir("skill-check-ok");
    assert_eq!(check(&d), (0, "skill-check: 0 skills, 0 problems\n".into()));
    skill(
        &d,
        "ship-it",
        "roles: [impl, rev]\npaths:\n  - crates/**\n  - \"web/src/*.ts\"\n",
        150,
    );
    std::fs::create_dir_all(d.join(".agents/skills/ship-it/examples")).unwrap();
    std::fs::write(d.join(".agents/skills/ship-it/examples/long.md"), "x\n".repeat(900)).unwrap();
    assert_eq!(check(&d), (0, "skill-check: 1 skills, 0 problems\n".into()));
}

#[test]
fn a_new_skill_over_150_lines_and_a_shed_refused_one_fail() {
    let d = tmpdir("skill-check-cap");
    skill(&d, "long", "", 151);
    std::fs::create_dir_all(d.join(".agents/skills/broken")).unwrap();
    std::fs::write(d.join(".agents/skills/broken/SKILL.md"), "no front matter\n").unwrap();
    let (code, out) = check(&d);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("FAIL .agents/skills/long/SKILL.md: 151 lines, over 150"),
        "{out}"
    );
    assert!(
        out.contains("FAIL .agents/skills/broken/SKILL.md: no front matter"),
        "{out}"
    );
}

#[test]
fn a_baselined_skill_may_not_grow_and_drops_its_entry_once_within_the_cap() {
    let d = tmpdir("skill-check-ratchet");
    std::fs::create_dir_all(d.join(".drover")).unwrap();
    std::fs::write(d.join(".drover/skill-baseline.toml"), "old = 300\n").unwrap();
    skill(&d, "old", "", 300);
    assert_eq!(check(&d).0, 0);
    skill(&d, "old", "", 301);
    let (code, out) = check(&d);
    assert!(code == 1 && out.contains("301 lines, over its baseline 300"), "{out}");
    skill(&d, "old", "", 150);
    let (code, out) = check(&d);
    assert!(
        code == 1 && out.contains("drop its entry from .drover/skill-baseline.toml"),
        "{out}"
    );
    std::fs::remove_dir_all(d.join(".agents/skills/old")).unwrap();
    let (code, out) = check(&d);
    assert!(code == 1 && out.contains("`old` is no skill"), "{out}");
}

#[test]
fn bad_roles_or_paths_front_matter_fails() {
    for (front, why) in [
        ("roles: impl\n", "`roles:` is a list of strings"),
        ("roles: [Impl]\n", "`roles:` holds \"Impl\""),
        ("paths: []\n", "`paths:` is empty"),
        ("paths: [\"/etc/**\"]\n", "`paths:` \"/etc/**\" is a repo-relative glob"),
        ("paths:\n  - crates/../x\n", "is a repo-relative glob"),
    ] {
        let d = tmpdir("skill-check-front");
        skill(&d, "scoped", front, 10);
        let (code, out) = check(&d);
        assert!(code == 1 && out.contains(why), "{front}: {out}");
    }
}

#[test]
fn repo_instructions_over_40_lines_fail() {
    let d = tmpdir("skill-check-instructions");
    std::fs::create_dir_all(d.join(".agents")).unwrap();
    std::fs::write(d.join(".agents/instructions.md"), "line\n".repeat(40)).unwrap();
    assert_eq!(check(&d).0, 0);
    std::fs::write(d.join(".agents/instructions.md"), "line\n".repeat(41)).unwrap();
    let (code, out) = check(&d);
    assert!(
        code == 1 && out.contains(".agents/instructions.md: 41 lines, over 40"),
        "{out}"
    );
}

#[test]
fn brief_weight_fails_a_role_without_a_baseline_or_over_110_percent_of_it() {
    let d = tmpdir("skill-check-brief");
    std::fs::create_dir_all(d.join(".drover")).unwrap();
    let (code, out) = weight(&d, &[]);
    assert!(
        code == 1 && out.contains("impl: ") && out.contains("FAIL: no baseline"),
        "{out}"
    );
    assert_eq!(weight(&d, &["--write-baseline"]).0, 0);
    let base = std::fs::read_to_string(d.join(".drover/brief-baseline.toml")).unwrap();
    let impl_ = base.lines().find_map(|l| l.strip_prefix("impl = ")).unwrap();
    let (code, out) = weight(&d, &[]);
    assert!(code == 0 && out.contains(&format!("impl: {impl_} tokens")), "{out}");
    std::fs::write(d.join(".drover/rules.md"), "x".repeat(400)).unwrap();
    let (code, out) = weight(&d, &[]);
    assert!(code == 0 && out.contains("rules 100 +"), "{out}");
    std::fs::create_dir_all(d.join(".agents")).unwrap();
    std::fs::write(d.join(".agents/instructions.md"), "x".repeat(12_000)).unwrap();
    let (code, out) = weight(&d, &[]);
    assert!(
        code == 1 && out.contains(&format!("FAIL: over 110% of its baseline {impl_}")),
        "{out}"
    );
    std::fs::write(
        d.join(".drover/brief-baseline.toml"),
        base.replace(&format!("impl = {impl_}"), "impl = 99999"),
    )
    .unwrap();
    std::fs::remove_file(d.join(".agents/instructions.md")).unwrap();
    let (code, out) = weight(&d, &[]);
    assert!(code == 0 && out.contains("(baseline 99999: lower it"), "{out}");
}

fn texts(p: &Path, out: &mut Vec<(String, String)>) {
    if p.is_dir() {
        for e in std::fs::read_dir(p).unwrap() {
            texts(&e.unwrap().path(), out);
        }
    } else if let Ok(t) = std::fs::read_to_string(p) {
        out.push((p.display().to_string(), t));
    }
}

#[test]
fn no_role_prompt_usage_part_or_skill_check_names_a_legacy_agent_file() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut all = Vec::new();
    texts(&root.join("roles"), &mut all);
    for src in ["curator.rs", "skills.rs"] {
        texts(&root.join("crates/core/src").join(src), &mut all);
    }
    let bad: Vec<String> = (all.iter())
        .flat_map(|(f, t)| t.lines().enumerate().map(move |(i, l)| (f, i + 1, l)))
        .filter(|(_, _, l)| l.contains("CLAUDE.md") || l.contains("AGENTS.md"))
        .map(|(f, n, l)| format!("{f}:{n}: {l}"))
        .collect();
    assert!(
        bad.is_empty(),
        "the repo's agent file is .agents/instructions.md:\n{}",
        bad.join("\n")
    );
}

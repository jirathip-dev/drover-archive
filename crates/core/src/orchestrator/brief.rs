use crate::config::{expand, Config};
use crate::events::Event;
use crate::policy::{Policy, Scope};
use crate::runner::Runner;
use crate::Ctx;

const ROLE: &str = include_str!("../../roles/orchestrator/role.md");
const THREAD: &str = include_str!("../../roles/orchestrator/thread.md");
const SOURCE: &str = "https://github.com/jirathip-dev/drover/tree/staging/roles/orchestrator";

/// Thread `t`'s brief: where it sits and where its asks go, then the owner policy, its repo's file and the hard nos.
pub fn thread(ctx: &Ctx, cfg: &Config, r: &dyn Runner, t: &Event) -> String {
    let (id, title) = (t.str("thread").unwrap_or_default(), t.str("title").unwrap_or_default());
    let scope = Scope::of(&t.fleet);
    let (on, global) = match cfg.fleet.get(&t.fleet).filter(|_| matches!(scope, Scope::Fleet(_))) {
        Some(f) => (format!("{} (checkout {})", f.repo, f.local), ""),
        None => (
            "all repos".into(),
            "This thread is on all repos. Before you act on a repo, run `drover policy show <fleet>`: that repo's file applies to what you do there.\n",
        ),
    };
    let asks = match scope {
        Scope::All => "all",
        Scope::Fleet(f) => f,
    };
    let policy = Policy::load(ctx, cfg, r, scope).render();
    format!(
        "You are the drover orchestrator of drover thread {id} ({title}) on {on}; asks go on: {asks}. \
         The owner reads only the thread, never your pane: send every reply with `drover thread reply {id} \"<text>\"`. \
         Read the drover skill (`drover help --skill`) before any drover verb. The skill is long; page from the top if truncated.\n\
         {global}\n{policy}"
    )
}

/// The drover skill: the orchestrator's role and thread parts and the usage doc of this binary, then the owner's setup and skills.
pub fn skill(ctx: &Ctx, cfg: Option<&Config>) -> String {
    let head = format!(
        "# The drover skill (drover {}; read-only, source: {SOURCE})",
        crate::VERSION
    );
    let usage = crate::cli::usage_doc();
    let hard = crate::hard_no::block();
    let parts = [head.as_str(), ROLE, THREAD, &hard, &usage].map(str::trim_end);
    parts.join("\n\n") + "\n" + &cfg.map(standing).unwrap_or_default() + &skills(ctx, cfg)
}

fn skills(ctx: &Ctx, cfg: Option<&Config>) -> String {
    let dir = super::skills::dir(ctx, cfg);
    let index = super::skills::index(&shed_skills::Folder::at(&dir, shed_skills::Limit::CrossAgent));
    format!(
        "\n## Skills (built in, and {}: a folder's skill wins over a built-in one)\n\n\
         Read one before you use it: `drover skill read <name>`.\n\n{index}",
        dir.display()
    )
}

fn standing(cfg: &Config) -> String {
    let mut s = String::new();
    let c = &cfg.orchestrator;
    s += &setup_facts(cfg);
    let files = |d: &Option<String>| {
        let all = d.as_deref().and_then(|d| std::fs::read_dir(expand(d)).ok());
        let mut v: Vec<_> = all.into_iter().flatten().flatten().map(|e| e.path()).collect();
        v.sort();
        v
    };
    for m in files(&c.memory)
        .iter()
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
    {
        let text = std::fs::read_to_string(m).unwrap_or_default();
        s += &format!("\n## Memory: {}\n\n{}\n", m.display(), text.trim_end());
    }
    s += "\n## Capability groups ([orchestrator] allow)\n\n";
    for (g, verbs) in crate::config::GROUPS {
        let on = if c.groups().contains(g) { "on" } else { "off" };
        s += &format!("- `{g}` ({on}): {verbs}\n");
    }
    s += "\nA verb of an off group is refused `GROUP_OFF`: ask the owner for an `[orchestrator] allow` change.\n";
    s
}

pub(crate) fn setup_facts(cfg: &Config) -> String {
    let mut s = String::from("\n## This setup (from fleet.toml)\n\n");
    let mut on: Vec<&str> = vec![];
    for (name, f) in &cfg.fleet {
        let roles: Vec<&str> = f.role.keys().map(String::as_str).collect();
        let checks = if f.check_on.is_empty() {
            String::new()
        } else {
            let p: Vec<&str> = f.check_on.iter().map(|p| p.word()).collect();
            format!("; checks also on {}", p.join(", "))
        };
        let paused = if f.paused { "; paused" } else { "" };
        s += &format!(
            "- {name}: {}, checkout {}, integration {}, tracker {}, forge {}; roles {}{checks}{paused}\n",
            f.repo,
            f.local,
            f.integration,
            format!("{:?}", f.tracker).to_lowercase(),
            format!("{:?}", f.forge).to_lowercase(),
            roles.join(", ")
        );
        on.extend(f.check_on.iter().map(|p| p.word()));
    }
    on.sort_unstable();
    on.dedup();
    s += "\nLanes run on the main host.";
    if !on.is_empty() {
        s += &format!(" CI parts also run on: {} (runners).", on.join(", "));
    }
    s + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::Out;
    use serde_json::json;

    struct Quiet;

    impl Runner for Quiet {
        fn run(&self, _prog: &str, _args: &[String]) -> anyhow::Result<Out> {
            Ok(Out {
                code: 1,
                stdout: String::new(),
                stderr: String::new(),
            })
        }
    }

    #[test]
    fn thread_brief_names_reply_verb_and_pane_visibility() {
        let ctx = Ctx {
            config: std::path::PathBuf::from("/nonexistent/fleet.toml"),
            state: std::path::PathBuf::from("/nonexistent/events.jsonl"),
            worktrees: std::path::PathBuf::from("/nonexistent/wt"),
            exe: "drover".into(),
            now: 0,
            home: std::path::PathBuf::from("/nonexistent"),
        };
        let cfg = Config::default();
        let t = Event::new(0, "all", None, "thread-new", json!({"thread": "t7", "title": "Check"}));
        let text = thread(&ctx, &cfg, &Quiet, &t);
        assert!(text.contains("drover thread reply t7 \"<text>\""), "{text}");
        assert!(
            text.contains("The owner reads only the thread, never your pane"),
            "{text}"
        );
        assert!(text.contains("drover help --skill"), "{text}");
        assert!(text.contains("truncated"), "{text}");
    }

    #[test]
    fn skill_lists_built_in_and_local_skills_as_a_name_description_index() {
        let root = std::env::temp_dir().join(format!("fleet-test-brief-skills-{}", crate::runner::pid()));
        let own = root.join("skills/review-notes");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(
            own.join("SKILL.md"),
            "---\nname: review-notes\ndescription: How I read PRs\n---\nBody.\n",
        )
        .unwrap();
        let ctx = Ctx {
            config: root.join("fleet.toml"),
            state: root.join("events.jsonl"),
            worktrees: root.join("wt"),
            exe: "drover".into(),
            now: 0,
            home: root.clone(),
        };
        let text = skill(&ctx, Some(&Config::default()));
        std::fs::remove_dir_all(&root).ok();
        assert!(
            text.contains("Read one before you use it: `drover skill read <name>`."),
            "{text}"
        );
        assert!(text.contains("\n- `grill`: "), "{text}");
        assert!(text.contains("\n- `review-notes`: How I read PRs\n"), "{text}");
        assert!(!text.contains("Body."), "{text}");
    }
}

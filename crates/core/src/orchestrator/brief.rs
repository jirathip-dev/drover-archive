use super::chat::Seat;
use crate::config::{expand, Config};
use crate::events::Event;

const ROLE: &str = include_str!("../../roles/orchestrator/role.md");
const THREAD: &str = include_str!("../../roles/orchestrator/thread.md");
const CHAT: &str = include_str!("../../roles/orchestrator/chat.md");
const SOURCE: &str = "https://github.com/jirathip-dev/drover/tree/staging/roles/orchestrator";

pub fn thread(cfg: &Config, t: &Event, fleet: &str) -> String {
    let (id, title) = (t.str("thread").unwrap_or_default(), t.str("title").unwrap_or_default());
    let repo = cfg
        .fleet
        .get(&t.fleet)
        .map_or("all repos".into(), |f| format!("{} (checkout {})", f.repo, f.local));
    line(&format!("drover thread {id} ({title}) on {repo}"), fleet)
}

pub fn chat(seat: &Seat) -> String {
    let at = format!(
        "{} ({}), a cooee chat (thread `$DROVER_THREAD`) on fleets {}",
        seat.name,
        seat.id,
        seat.fleets.join(", ")
    );
    line(&at, seat.fleet)
}

fn line(at: &str, fleet: &str) -> String {
    format!(
        "You are the drover orchestrator of {at}; fleet for asks: {fleet}. Hard nos: merge overrides, park, spend (a new paid service, account or plan, or a raised budget cap; CI VMs inside runners' cap are routine), secrets, main and production stay the owner's, and never print or send a secret. Read the drover skill (`drover help --skill`) before any drover verb.\n"
    )
}

/// The drover skill: the orchestrator's role, thread and chat parts and the usage doc of this binary, then the owner's setup.
pub fn skill(cfg: Option<&Config>) -> String {
    let head = format!(
        "# The drover skill (drover {}; read-only, source: {SOURCE})",
        crate::VERSION
    );
    let usage = crate::cli::usage_doc();
    let parts = [head.as_str(), ROLE, THREAD, CHAT, &usage].map(str::trim_end);
    parts.join("\n\n") + "\n" + &cfg.map(standing).unwrap_or_default()
}

fn standing(cfg: &Config) -> String {
    let mut s = String::new();
    let c = &cfg.orchestrator;
    if let Some(p) = &c.instructions {
        s += &format!("\n## The owner's Orchestrator file\n\nRead `{p}`: the owner's own instructions.\n");
    }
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
    let skills = files(&c.skills);
    if !skills.is_empty() {
        s += "\n## Skills (read one when it applies)\n\n";
        s += &skills
            .iter()
            .map(|p| format!("- {}\n", p.display()))
            .collect::<String>();
    }
    s
}

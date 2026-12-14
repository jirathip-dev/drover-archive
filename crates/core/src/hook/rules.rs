use super::Rules;
use crate::config::{Config, Deny};

/// Whom a hook rule binds: every lane, an orchestrator only, every lane but an orchestrator, or one kind of lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    All,
    Orchestrator,
    Lanes,
    Reviewer,
    Design,
    Triage,
    Deny,
    Local,
}

/// One rule the hook enforces: its refusal code, the plain reason, what it blocks in words, and whom it binds.
pub struct Rule {
    pub id: &'static str,
    pub who: Who,
    pub reason: &'static str,
    pub blocks: &'static str,
}

/// Every refusal code the hook gives, beside the ones fleet.toml's `deny_commands` and `mcp_deny` configure.
pub const RULES: &[Rule] = &[
    Rule {
        id: "NO_BROAD_KILL",
        who: Who::All,
        reason: "lanes share one user, so a kill by name reaches every lane's processes",
        blocks: "`pkill`, `killall`, and `pgrep` piped into `kill`",
    },
    Rule {
        id: "HOST_STRESS",
        who: Who::All,
        reason: "lanes share the host's CPU, so one lane's burn holds back every other lane",
        blocks: "uncapped `yes` into a file or a loop, `stress`, `stress-ng`, a loop that backgrounds its body",
    },
    Rule {
        id: "NO_FULL_GATE",
        who: Who::Deny,
        reason: "run targeted tests and single cheap static gates only, push and `drover turn done`; CI runs the full \
                 gate and a red CI comes back as a fix round",
        blocks: "a gatekeeper full or heavy/compile/test gate run (its `check`, bare `<gate>`, heavy/compile/test \
                 gates or multi-gate flags; its `pin`, `list`, `help`, `baseline <gate>` and `check --gate \
                 <cheap-static>` pass, `check --gate rust/complexity|rust/clippy` too under `drover heavy cargo`), `just check|gate`, `pnpm -r test`, `cargo test` and `cargo nextest run` with \
                 `--workspace`/`--all` or unscoped at a workspace root, `npm test` at a pnpm workspace root",
    },
    Rule {
        id: "SHALLOW_FETCH",
        who: Who::All,
        reason: "a lane's worktree shares its fleet clone's .git, so a shallow fetch cuts every lane's history",
        blocks: "`git fetch`, `git pull` and `git clone` with `--depth`, `--shallow-since`, `--shallow-exclude` or \
                 `--deepen`",
    },
    Rule {
        id: "MODE_SWITCH",
        who: Who::All,
        reason: "a lane keeps the permission mode it started in",
        blocks: "switching the harness's permission mode",
    },
    Rule {
        id: "OPAQUE_SHELL",
        who: Who::All,
        reason: "the guard cannot judge a command it cannot read",
        blocks: "a shell or `eval` that runs a variable, a decoded or a downloaded script",
    },
    Rule {
        id: "PROTECTED_PATH",
        who: Who::All,
        reason: "drover's config, state and profiles change only through drover itself",
        blocks: "writing under drover's config or state folder, fleet-operations or a lane's rules file",
    },
    Rule {
        id: "PUSH_GATED",
        who: Who::All,
        reason: "integration branches change only through a gated `drover merge`",
        blocks: "`git push` to main, master, staging or an integration branch, `git push --all` or `--mirror`",
    },
    Rule {
        id: "LOCAL_FORGE",
        who: Who::Local,
        reason: "a local fleet has no GitHub: drover's verbs do what `gh` does elsewhere",
        blocks: "every `gh` call (a local tracker alone: `gh issue` and `gh label`)",
    },
    Rule {
        id: "MERGE_GATED",
        who: Who::All,
        reason: "a merge needs a review PASS at the exact head and green CI",
        blocks: "`gh pr merge` and merges through `gh api`",
    },
    Rule {
        id: "NO_COMMENT",
        who: Who::All,
        reason: "lanes report in their pane; drover writes the one closing comment",
        blocks: "`gh issue comment`, `gh pr comment`, `gh pr review` and comment writes through `gh api`",
    },
    Rule {
        id: "STATUS_DROVER_ONLY",
        who: Who::All,
        reason: "only drover posts its review, verify and override statuses",
        blocks: "commit status writes through `gh api`",
    },
    Rule {
        id: "NOTES_DROVER_ONLY",
        who: Who::All,
        reason: "a non-obvious reason goes in the PR body, never in git notes",
        blocks: "`git notes` writes and pushes to `refs/notes`",
    },
    Rule {
        id: "SCRATCH_TARGET",
        who: Who::All,
        reason: "builds go in the lane's scratch folder, never /tmp or the worktree",
        blocks: "a Cargo or Swift build folder outside the host's build root",
    },
    Rule {
        id: "PUBLIC_LEAK",
        who: Who::All,
        reason: "text for a public repo never names a home path, a host, a session or a private name",
        blocks: "`gh` issue, PR and comment text for a public repo that names one",
    },
    Rule {
        id: "HOOK_FAILED_CLOSED",
        who: Who::All,
        reason: "a call the hook cannot judge never runs",
        blocks: "every call while the hook's input or fleet.toml cannot be read",
    },
    Rule {
        id: "OWNER_ONLY",
        who: Who::All,
        reason: "some drover verbs are the owner's alone",
        blocks: "pairing devices, `config apply|discard`, `rollout dismiss`, `secret ls|rm`, `hygiene push`, \
                 `card approve|deny|run`, `fleet rename`, `baseline`, `wip` but `--dry-run`, `chat`, `setup`, `promote`, \
                 `release` (except `status`/`--dry-run` or orchestrator `patch`/`minor`/`resume`/`abort` when `release_by = \"orchestrator\"`)",
    },
    Rule {
        id: "OWNER_ONLY",
        who: Who::Lanes,
        reason: "some drover verbs are the owner's alone",
        blocks: "`compact` but `--dry-run`, `spawn --force`, `triage bundle --force`, `limit`, a design spawn and the capability group \
                 verbs (`set`, `pause`, `resume`, `hosts on|off|refresh`, `reclaim`, `clean --yes`)",
    },
    Rule {
        id: "ORCHESTRATOR_ONLY",
        who: Who::Lanes,
        reason: "orchestrators and the owner steer the fleet; a lane works its own issue",
        blocks: "running a job by hand, `triage` but a triage lane's own verbs, `epic`, `queue --epic`, `amend`, \
                 `timer install`, `card`",
    },
    Rule {
        id: "OWN_ISSUE",
        who: Who::Lanes,
        reason: "a lane holds or frees only its own issue",
        blocks: "`queue block|unblock` of another issue",
    },
    Rule {
        id: "CARD_FORBIDDEN",
        who: Who::Orchestrator,
        reason: "some commands never run, not even on an approved card",
        blocks: "printing a secret, deleting production data, force-pushing or rewriting history, turning off \
                 branch protection or drover's gates",
    },
    Rule {
        id: "GROUP_OFF",
        who: Who::Orchestrator,
        reason: "an orchestrator uses a capability group only when [orchestrator] allow turns it on",
        blocks: "a drover verb of a group that is off",
    },
    Rule {
        id: "READ_ONLY",
        who: Who::Reviewer,
        reason: "reviewers judge the branch; they never change it",
        blocks: "any edit but verdict.md, `git commit|push|merge|rebase|cherry-pick|revert|am|reset`",
    },
    Rule {
        id: "DESIGN_PATH",
        who: Who::Design,
        reason: "a design lane writes only its issue's design folders",
        blocks: "edits outside the design paths",
    },
    Rule {
        id: "TRIAGE_VERBS",
        who: Who::Triage,
        reason: "triage changes issues only through drover's guarded verbs",
        blocks: "`gh issue close|edit|reopen`",
    },
];

/// One rule as a client shows it.
#[derive(Debug, PartialEq, Eq)]
pub struct Shown {
    pub id: String,
    pub reason: String,
    pub blocks: String,
}

pub(crate) fn binds_who(w: Who, [orchestrator, reviewer, design, triage, local]: [bool; 5]) -> bool {
    match w {
        Who::All | Who::Deny => true,
        Who::Orchestrator => orchestrator,
        Who::Lanes => !orchestrator,
        Who::Reviewer => reviewer,
        Who::Design => design,
        Who::Triage => triage,
        Who::Local => local,
    }
}

/// The rules the hook enforces on a `profile` lane of `fleet` (fleet.toml's defaults for an unknown one): the table's, then `deny_commands` and `mcp_deny` with their values.
pub fn of(cfg: &Config, fleet: &str, profile: &str) -> Vec<Shown> {
    let rules = Rules::resolve(cfg, fleet, profile, "");
    let orchestrator = crate::orchestrator::is_role(profile);
    let binds = |w: Who| {
        binds_who(
            w,
            [
                orchestrator,
                rules.reviewer,
                profile == "design",
                profile == "triage",
                rules.local_forge || rules.local_tracker,
            ],
        )
    };
    let mut out: Vec<Shown> = vec![];
    let mut add =
        |id: &str, reason: &str, blocks: String| match out.iter_mut().find(|s| s.id == id && s.reason == reason) {
            Some(s) => s.blocks = format!("{}, {blocks}", s.blocks),
            None => out.push(Shown {
                id: id.into(),
                reason: reason.into(),
                blocks,
            }),
        };
    let kept = |id: &str| rules.deny.iter().any(|d| code(&d.reason()).0 == id);
    for r in RULES
        .iter()
        .filter(|r| binds(r.who) && (r.who != Who::Deny || kept(r.id)))
    {
        add(r.id, r.reason, r.blocks.into());
    }
    for d in rules
        .deny
        .iter()
        .filter(|d| !RULES.iter().any(|r| r.id == code(&d.reason()).0))
    {
        let why = match d {
            Deny::Cmd(_) => "REFUSED NO_COMMAND: lanes never run a command the fleet's deny_commands lists".into(),
            Deny::Why { why, .. } => why.clone(),
        };
        let (id, reason) = code(&why);
        add(id, reason, format!("`{}`", d.cmd()));
    }
    if !cfg.mcp_deny.is_empty() {
        let names = cfg
            .mcp_deny
            .iter()
            .map(|m| format!("`{m}`"))
            .collect::<Vec<_>>()
            .join(", ");
        add(
            "MCP_FORBIDDEN",
            "a lane never gets an MCP server whose name matches mcp_deny",
            format!("MCP servers named like {names}"),
        );
    }
    out
}

fn code(why: &str) -> (&str, &str) {
    let rest = why.strip_prefix("REFUSED ").and_then(|w| w.split_once(": "));
    rest.filter(|(c, _)| !c.is_empty() && c.chars().all(|c| c.is_ascii_uppercase() || c == '_'))
        .unwrap_or(("NO_COMMAND", why))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(src: &str) -> Vec<&str> {
        src.split("REFUSED ")
            .skip(1)
            .map(|s| s.split(|c: char| !(c.is_ascii_uppercase() || c == '_')).next().unwrap())
            .filter(|c| !c.is_empty())
            .collect()
    }

    #[test]
    fn every_refusal_code_the_hook_gives_is_in_the_table() {
        let mut given = codes(include_str!("../hook.rs"));
        given.extend([crate::hygiene::CODE, "HOOK_FAILED_CLOSED"]);
        assert!(given.len() > 15, "{given:?}");
        let missing: Vec<_> = given.iter().filter(|c| !RULES.iter().any(|r| r.id == **c)).collect();
        assert!(missing.is_empty(), "add these to hook::rules::RULES: {missing:?}");
    }

    #[test]
    fn every_lane_lists_no_full_gate_by_default_and_a_host_may_drop_it() {
        let cfg: Config = toml::from_str("[hosts.host_a]\nallow_commands = [\"just gate\"]\n").unwrap();
        for profile in ["impl", "rev", "orchestrator"] {
            let rules = of(&cfg, "none", profile);
            let gate = rules.iter().find(|r| r.id == "NO_FULL_GATE").unwrap();
            assert!(gate.blocks.contains("gatekeeper"), "{}", gate.blocks);
            assert!(gate.blocks.contains("`cargo nextest run`"), "{}", gate.blocks);
        }
        let host_a = Rules::resolve(&cfg, "none", "impl", "host_a");
        assert!(!host_a.deny.iter().any(|d| d.cmd() == "just gate"));
        assert!(host_a.deny.iter().any(|d| d.cmd() == "just check"));
        let off: Config = toml::from_str("[limits]\ndeny_commands = []\n").unwrap();
        assert!(!of(&off, "none", "impl").iter().any(|r| r.id == "NO_FULL_GATE"));
    }

    #[test]
    fn the_orchestrator_gets_its_rules_with_the_configured_deny_commands_and_mcp_deny() {
        let cfg: Config = toml::from_str(
            "mcp_deny = [\"*prod*\", \"bank\"]\n[limits]\ndeny_commands = [\"terraform\", \
             { cmd = \"docker\", why = \"REFUSED NO_CONTAINERS: no containers\" }, \
             { cmd = \"podman\", why = \"REFUSED NO_CONTAINERS: no containers\" }]\n",
        )
        .unwrap();
        let rules = of(&cfg, "none", "orchestrator");
        let ids: Vec<&str> = rules.iter().map(|r| r.id.as_str()).collect();
        for id in [
            "NO_BROAD_KILL",
            "CARD_FORBIDDEN",
            "GROUP_OFF",
            "OWNER_ONLY",
            "PUSH_GATED",
        ] {
            assert!(ids.contains(&id), "{id}: {ids:?}");
        }
        for id in ["ORCHESTRATOR_ONLY", "READ_ONLY", "TRIAGE_VERBS"] {
            assert!(!ids.contains(&id), "{id}: {ids:?}");
        }
        assert_eq!(ids.iter().filter(|i| **i == "NO_BROAD_KILL").count(), 1, "{ids:?}");
        let by = |id: &str| rules.iter().find(|r| r.id == id).unwrap();
        assert_eq!(
            by("NO_CONTAINERS"),
            &Shown {
                id: "NO_CONTAINERS".into(),
                reason: "no containers".into(),
                blocks: "`docker`, `podman`".into(),
            }
        );
        assert_eq!(by("NO_COMMAND").blocks, "`terraform`");
        assert_eq!(by("MCP_FORBIDDEN").blocks, "MCP servers named like `*prod*`, `bank`");
        let lane: Vec<String> = of(&cfg, "none", "impl").into_iter().map(|r| r.id).collect();
        assert!(lane.contains(&"ORCHESTRATOR_ONLY".into()) && !lane.contains(&"CARD_FORBIDDEN".into()));
    }
}

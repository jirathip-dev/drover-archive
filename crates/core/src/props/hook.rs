use crate::config::Deny;
use crate::forge::words::Local;
use crate::hook::{broad_kill, call, decide, Policy};
use crate::runner::{Out, Runner};
use proptest::prelude::*;
use proptest::sample::select;
use serde_json::{json, Value};

struct NoRun;

impl Runner for NoRun {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        anyhow::bail!("no {prog} {} in a property", args.join(" "))
    }
}

fn policy(scratch: Option<String>, groups: Vec<String>) -> Policy {
    let mut deny = broad_kill();
    deny.push(Deny::Cmd("docker".into()));
    Policy {
        branches: vec!["main".into(), "staging".into()],
        paths: vec!["/cfg/drover".into()],
        reviewer: false,
        deny,
        orchestrator: false,
        own: None,
        groups,
        scratch,
        design: None,
        renders: false,
        hygiene: None,
        held: None,
        local: Local {
            forge: true,
            tracker: true,
        },
        release_fleets: vec![],
        heavy: None,
    }
}

const REFUSED: &[(&str, &str)] = &[
    ("Bash", "pkill -f cargo"),
    ("Bash", "killall node"),
    ("Bash", "docker run --rm alpine"),
    ("Bash", "git push origin staging"),
    ("Bash", "git push origin HEAD:main"),
    ("Bash", "git fetch --depth 1 origin"),
    ("Bash", "gh pr list"),
    ("Bash", "pgrep x | xargs kill"),
    ("Write", "/cfg/drover/fleet.toml"),
    ("Edit", "/cfg/drover/state.db"),
];

fn input(tool: &str, arg: &str, cwd: &str, extra: &[(String, String)]) -> Value {
    let key = if tool == "Bash" { "command" } else { "file_path" };
    let mut v = json!({"tool_name": tool, "cwd": cwd, "tool_input": {key: arg}});
    for (k, x) in extra {
        v[format!("x_{k}")] = json!(x);
        v["tool_input"][format!("x_{k}")] = json!(x);
    }
    v
}

type Noise = (String, Vec<(String, String)>, Option<String>, Vec<String>);

fn noise() -> impl Strategy<Value = Noise> {
    (
        "/[a-z]{1,8}(/[a-z]{1,8}){0,3}",
        prop::collection::vec(("[a-z]{1,8}", "[ -~]{0,16}"), 0..4),
        proptest::option::of("/[a-z]{1,8}/scratch"),
        prop::collection::vec("[a-z]{1,8}", 0..3),
    )
}

proptest! {
    #[test]
    fn prop_hook_decision_is_a_function_of_its_input(cmd in "[ -~]{0,40}", (cwd, extra, scratch, groups) in noise()) {
        let (i, p) = (input("Bash", &cmd, &cwd, &extra), policy(scratch, groups));
        prop_assert_eq!(decide(&call(&i), &p, &NoRun), decide(&call(&i), &p, &NoRun));
    }

    #[test]
    fn prop_a_refused_call_stays_refused_under_irrelevant_fields(case in select(REFUSED), (cwd, extra, scratch, groups) in noise()) {
        let (tool, arg) = case;
        let base = decide(&call(&input(tool, arg, "/w", &[])), &policy(None, vec![]), &NoRun);
        prop_assert!(base.is_some(), "{arg}: not refused in the base case");
        let noisy = decide(&call(&input(tool, arg, &cwd, &extra)), &policy(scratch, groups), &NoRun);
        prop_assert_eq!(noisy, base);
    }
}

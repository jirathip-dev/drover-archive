#![no_main]

use drover_core::forge::words::Local;
use drover_core::hook::{self, Policy};
use drover_core::runner::{Out, Runner};
use libfuzzer_sys::fuzz_target;
use serde_json::Value;
use std::time::Duration;

struct NoRun;

impl Runner for NoRun {
    fn run(&self, _prog: &str, _args: &[String]) -> anyhow::Result<Out> {
        Ok(Out {
            code: 1,
            stdout: String::new(),
            stderr: String::new(),
        })
    }
    fn sleep(&self, _secs: u64) {}
    fn detach(&self, _exe: &str, _args: &[String], _log: &std::path::Path) -> anyhow::Result<u32> {
        Ok(0)
    }
    fn attached(&self, _prog: &str, _args: &[String]) -> anyhow::Result<i32> {
        Ok(1)
    }
    fn attached_until(&self, _p: &str, _a: &[String], _l: Duration, _s: &dyn Fn() -> bool) -> anyhow::Result<i32> {
        Ok(1)
    }
    fn stream(&self, _p: &str, _a: &[String], _i: &str) -> anyhow::Result<Box<dyn std::io::Read + Send>> {
        Ok(Box::new(std::io::empty()))
    }
}

fn policy(reviewer: bool, orchestrator: bool) -> Policy {
    Policy {
        branches: ["main", "master", "staging"].map(String::from).to_vec(),
        paths: vec!["/fuzz/state".into(), "/fuzz/config".into()],
        reviewer,
        deny: hook::broad_kill(),
        orchestrator,
        own: orchestrator.then(|| "/fuzz/thread".into()),
        groups: vec!["merge".into()],
        scratch: Some("/fuzz/build/.scratch/lane".into()),
        design: None,
        renders: false,
        hygiene: None,
        held: None,
        local: Local {
            forge: true,
            tracker: true,
        },
        release_fleets: vec!["drover".into()],
        heavy: None,
    }
}

fuzz_target!(|data: &[u8]| {
    let Ok(input) = serde_json::from_slice::<Value>(data) else {
        return;
    };
    let _ = (hook::after(&input), hook::pre_call(&input));
    let _ = (hook::reported(&input), hook::kick_why(&input));
    let _ = (hook::issue_filed(&input), hook::filed_issue(&input));
    let _ = (hook::push_dir(&input), hook::fleet_cmd(&input).map(hook::group_of));
    let call = hook::call(&input);
    for (reviewer, orchestrator) in [(false, false), (true, false), (false, true)] {
        if let Some(reason) = hook::decide(&call, &policy(reviewer, orchestrator), &NoRun) {
            let out = hook::deny_json(&input, &reason);
            let back = serde_json::from_str::<Value>(&out.to_string()).ok();
            assert_eq!(back.as_ref(), Some(&out), "deny json does not round trip");
        }
    }
});

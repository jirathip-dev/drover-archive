use super::release::{Red, Watch};
use super::Trigger;
use crate::config::Fleet;

fn off_host(f: &Fleet) -> bool {
    !f.local_nightly
}

fn integration(f: &Fleet) -> Vec<String> {
    vec![f.integration.clone()]
}

fn title(r: &Red) -> String {
    format!("nightly: {} red at {:.7}", r.fleet, r.sha)
}

/// #2785: a `local_nightly = false` fleet's scheduled run on its integration branch; a first red night is a desk line, the second files one issue per fleet and mirror, which feeds `sweep-red` once a green night was seen.
pub const NIGHTLY: Watch = Watch {
    name: "nightly",
    trigger: Trigger::Schedule,
    applies: off_host,
    branches: integration,
    rerun_first: false,
    one_issue: true,
    holds_starts: true,
    title,
};

use super::release::{Red, Watch};
use super::Trigger;
use crate::config::{Fleet, Mirror};

fn nightly_watch(f: &Fleet, m: &Mirror) -> bool {
    m.watches_role(f, "nightly")
}

fn integration(f: &Fleet) -> Vec<String> {
    vec![f.integration.clone()]
}

fn title(r: &Red) -> String {
    format!("nightly: {} red at {:.7}", r.fleet, r.sha)
}

/// #2785: an off-host nightly run on the integration branch; a first red night is a desk line, the second files one issue per fleet and mirror, which feeds `sweep-red` once a green night was seen.
pub const NIGHTLY: Watch = Watch {
    name: "nightly",
    trigger: Trigger::Schedule,
    applies: nightly_watch,
    branches: integration,
    rerun_first: false,
    one_issue: true,
    holds_starts: true,
    title,
};

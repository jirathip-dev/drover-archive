use crate::config::{set_value, Config};
use crate::gate::{findings, follow_ups, BLOCKING};
use proptest::prelude::*;
use proptest::sample::select;

const NAME: &str = "[a-z][a-z0-9-]{0,11}";
const VALUE: &str = "[a-z][a-z0-9.-]{0,19}";

fn fleet(f: &str, role: &str, model: Option<&str>, note: &str) -> String {
    let line = model.map_or(String::new(), |m| format!("model = \"{m}\"{note}\n"));
    format!("# fleet\n[fleet.{f}]\nrepo = \"o/{f}\"\nlocal = \"/w/{f}\"\nintegration = \"staging\"\n\n[fleet.{f}.role.{role}]\nharness = \"fake\"\n{line}")
}

fn model_of(text: &str, f: &str, role: &str) -> Option<String> {
    let cfg = Config::parse(text).unwrap();
    cfg.fleet[f].role[role].model.clone()
}

#[derive(Debug, Clone)]
struct Finding {
    blocking: bool,
    category: String,
    at: String,
    what: String,
}

impl Finding {
    fn line(&self) -> String {
        let kind = if self.blocking { "blocking" } else { "follow-up" };
        format!("- {kind} [{}] {}: {}", self.category, self.at, self.what)
    }
}

fn finding() -> impl Strategy<Value = Finding> {
    let at = ("[a-z]{1,8}(/[a-z]{1,8}){0,3}[.]rs", 1u32..10_000).prop_map(|(f, n)| format!("{f}:{n}"));
    (
        any::<bool>(),
        select(&BLOCKING[..]),
        "[a-z]{2,10}",
        at,
        "[a-z]{1,8}( [a-z]{1,8}){0,5}",
    )
        .prop_map(|(blocking, tag, cat, at, what)| Finding {
            category: if blocking { tag.into() } else { cat },
            blocking,
            at,
            what,
        })
}

fn verdict_md(all: &[Finding]) -> String {
    let mut out = String::from("FAIL\n\n");
    for f in all {
        out += &f.line();
        out.push('\n');
        if f.blocking {
            out += &format!("  Proof: spec\n  > {}\n  {}\n", f.what, f.at);
        }
    }
    out
}

proptest! {
    #[test]
    fn prop_fleet_toml_set_then_parse_round_trips(f in NAME, role in NAME, old in proptest::option::of(VALUE), new in VALUE, note in select(vec!["", " # pinned"])) {
        let text = fleet(&f, &role, old.as_deref(), note);
        prop_assert_eq!(model_of(&text, &f, &role), old.clone());
        let set = set_value(&text, &f, &role, "model", &new).unwrap();
        prop_assert_eq!(model_of(&set, &f, &role), Some(new.clone()));
        prop_assert_eq!(set_value(&set, &f, &role, "model", &new).unwrap(), set.clone());
        if let Some(old) = old {
            prop_assert_eq!(set_value(&set, &f, &role, "model", &old).unwrap(), text);
        }
    }

    #[test]
    fn prop_verdict_md_findings_round_trip(all in prop::collection::vec(finding(), 1..6)) {
        let body = verdict_md(&all);
        let parsed: Vec<String> = findings(&body).into_iter().filter(|f| f.0).map(|(_, ls)| ls[0].to_string()).collect();
        let printed: Vec<String> = all.iter().filter(|f| f.blocking).map(Finding::line).collect();
        prop_assert_eq!(parsed, printed);
        let follow: Vec<String> = all.iter().filter(|f| !f.blocking).map(|f| format!("[{}] {}: {}", f.category, f.at, f.what)).collect();
        prop_assert_eq!(follow_ups(&body), follow);
    }
}

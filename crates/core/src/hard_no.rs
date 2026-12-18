/// One act drover refuses whoever asks and whatever any policy file says.
pub struct HardNo {
    pub topic: &'static str,
    pub words: &'static str,
    pub codes: &'static [&'static str],
    pub says: &'static str,
}

pub(crate) const HARD_NOS: &[HardNo] = &[
    HardNo {
        topic: "spend",
        words: "spend spends spending spent billing paid pricing subscription subscriptions",
        codes: &["OWNER_ASK"],
        says: "a new paid service, account or plan, or a raised budget cap (CI VMs inside runners' cap are routine)",
    },
    HardNo {
        topic: "secrets",
        words: "secret secrets token tokens credential credentials password passwords",
        codes: &["OWNER_ASK", "CARD_FORBIDDEN"],
        says: "never print or send a secret; the owner enters one (`drover secret request`)",
    },
    HardNo {
        topic: "merge overrides",
        words: "override overrides overridden",
        codes: &["OWNER_ASK"],
        says: "a merge override is the owner's tap on a needs-human card; park and unpark are the owner's",
    },
    HardNo {
        topic: "prod data",
        words: "prod prods production",
        codes: &["OWNER_ASK", "CARD_FORBIDDEN"],
        says: "never delete production data",
    },
    HardNo {
        topic: "main",
        words: "main",
        codes: &["OWNER_ASK", "CARD_FORBIDDEN"],
        says: "an ask naming main is the owner's; never force-push, rewrite history or turn off branch protection or drover's gates",
    },
];

pub(crate) const REPO_FILE: &str = ".drover/orchestrator.md";

const CAPS: &str = "budget budgets cap caps";
const RAISES: &str = "raise raises raised raising increase increases increased increasing";

/// The hard-no topic `text` names, which `--gate` never decides; a `$` or a raised budget or cap names spend.
pub fn named(text: &str) -> Option<&'static str> {
    let text = text.to_lowercase();
    let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric()).collect();
    let any = |list: &str| list.split_whitespace().any(|w| words.contains(&w));
    let hit = |h: &&HardNo| any(h.words);
    let spend = (text.contains('$') || any(CAPS) && any(RAISES)).then_some("spend");
    spend.or_else(|| HARD_NOS.iter().find(hit).map(|h| h.topic))
}

/// The hard nos as the brief and the skill print them, always last.
pub fn block() -> String {
    let rows: String = HARD_NOS
        .iter()
        .map(|h| {
            let codes: Vec<String> = h.codes.iter().map(|c| format!("`{c}`")).collect();
            format!("- {}: {} ({})\n", h.topic, h.says, codes.join(", "))
        })
        .collect();
    format!("## Hard nos (drover refuses these whatever any file above says)\n\n{rows}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_is_a_refusal_the_usage_doc_lists() {
        let doc = crate::cli::usage_doc();
        for h in HARD_NOS {
            for c in h.codes {
                assert!(doc.contains(&format!("- {c}: ")), "{c}");
            }
        }
    }

    #[test]
    fn a_dollar_or_a_word_names_its_topic() {
        assert_eq!(named("raise the cap to $50"), Some("spend"));
        assert_eq!(named("Promote staging to MAIN?"), Some("main"));
        assert_eq!(named("rotate the API token"), Some("secrets"));
        assert_eq!(named("one PR or two?"), None);
        assert_eq!(named("raise the runners budget cap"), Some("spend"));
        assert_eq!(named("a new paid plan"), Some("spend"));
        assert_eq!(named("the cost-code mapping and purchase-cost route"), None);
        assert_eq!(named("the perf budget"), None);
    }
}

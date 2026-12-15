use crate::config::{Config, Fleet, ForgeKind, TrackerKind};

const FORGE: &str = "<!--gh-->";
const TRACKER: &str = "<!--gh-issue-->";
const LOCAL: &str = "<!--local-->";
const END: &str = "<!--/-->";

/// The wording a fleet's lanes get in docs marked `<!--gh-->` (its forge) or `<!--gh-issue-->` (its tracker) `…<!--local-->…<!--/-->`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Local {
    pub forge: bool,
    pub tracker: bool,
}

impl Local {
    pub fn of(f: &Fleet) -> Local {
        Local {
            forge: f.forge == ForgeKind::Local,
            tracker: f.tracker == TrackerKind::Local,
        }
    }

    /// Profile `profile`'s wording: local only where every fleet naming it is.
    pub fn profile(cfg: &Config, profile: &str) -> Local {
        let mut fs = (cfg.fleet.values()).filter(|g| g.role.iter().any(|(k, r)| r.profile_or(k) == profile));
        let first = fs.next().map(Local::of).unwrap_or_default();
        fs.fold(first, |a, f| {
            let b = Local::of(f);
            Local {
                forge: a.forge && b.forge,
                tracker: a.tracker && b.tracker,
            }
        })
    }

    /// The calling lane's (`DROVER_LANE`) fleet's wording, else GitHub's.
    pub fn lane(ctx: &crate::Ctx) -> Local {
        let lane = crate::config::env("DROVER_LANE").unwrap_or_default();
        let cfg = Config::load(&ctx.config).ok();
        let f = cfg
            .as_ref()
            .and_then(|c| c.fleet.get(lane.split(':').next().unwrap_or_default()));
        f.map(Local::of).unwrap_or_default()
    }

    /// `drover profiles sync --profile`'s flags for this wording (a remote lane's host has no fleet.toml).
    pub fn flags(self) -> Vec<&'static str> {
        let mut v = vec![];
        v.extend(self.forge.then_some("--local-forge"));
        v.extend(self.tracker.then_some("--local-tracker"));
        v
    }

    /// `text` in this wording, every marker gone; a marker left open keeps the rest as it is.
    pub fn words(self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        loop {
            let next = [(FORGE, self.forge), (TRACKER, self.tracker)]
                .into_iter()
                .filter_map(|(m, local)| rest.find(m).map(|i| (i, m, local)))
                .min_by_key(|(i, ..)| *i);
            let Some((i, m, local)) = next else { break };
            let body = &rest[i + m.len()..];
            let Some((gh, tail)) = body.split_once(LOCAL) else {
                break;
            };
            let Some((here, tail)) = tail.split_once(END) else {
                break;
            };
            out.push_str(&rest[..i]);
            out.push_str(if local { here } else { gh });
            rest = tail;
        }
        out.push_str(rest);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOTH: Local = Local {
        forge: true,
        tracker: true,
    };

    #[test]
    fn each_marker_switches_on_its_own_axis_and_github_reads_as_before() {
        let t = "a <!--gh-->`gh pr edit`<!--local-->`drover pr edit`<!--/--> b <!--gh-issue-->gh issue<!--local-->drover issue<!--/--> c";
        assert_eq!(Local::default().words(t), "a `gh pr edit` b gh issue c");
        assert_eq!(BOTH.words(t), "a `drover pr edit` b drover issue c");
        let forge = Local {
            forge: true,
            tracker: false,
        };
        assert_eq!(forge.words(t), "a `drover pr edit` b gh issue c");
        assert_eq!(BOTH.words("x <!--gh-->open"), "x <!--gh-->open");
    }

    #[test]
    fn every_shipped_doc_closes_its_markers() {
        let docs = [
            include_str!("../../roles/impl.md"),
            include_str!("../../roles/brief-impl.md"),
            include_str!("../../roles/brief-update.md"),
            include_str!("../../roles/rev.md"),
            include_str!("../../roles/verify.md"),
            include_str!("../../roles/triage.md"),
            include_str!("../../roles/deps.md"),
            include_str!("../../roles/prune.md"),
            include_str!("../../roles/skills.md"),
            include_str!("../../roles/lesson.md"),
            include_str!("../../roles/usage-head.md"),
            include_str!(concat!(env!("OUT_DIR"), "/usage-tail.md")),
        ];
        for d in docs {
            for w in [Local::default(), BOTH] {
                let got = w.words(d);
                assert!(
                    !got.contains("<!--gh") && !got.contains(LOCAL) && !got.contains(END),
                    "{got}"
                );
            }
        }
    }
}

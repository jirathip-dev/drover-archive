use crate::api::Lane;
use crate::config::{Config, Fleet, TrackerKind};
use crate::events::{Event, IssueState, Json, Log};
use crate::serve::kit::{sheet, url};
use crate::serve::screens::parts::{list, Q};
use crate::serve::{enc, gh, Ctx};
use blocks_core as k;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::serve) const STAGES: [&str; 6] = ["queued", "design", "impl", "review", "ready", "merged"];
pub(in crate::serve) const STAGE_FILTERS: [&str; 8] = [
    "queued",
    "design",
    "impl",
    "review",
    "ready",
    "merged",
    "needs-human",
    "parked",
];
pub(in crate::serve) const GROUPS: [&str; 4] = ["none", "epic", "stage", "fleet"];
pub(in crate::serve) const BLOCKED_OPTS: [&str; 3] = ["any", "yes", "no"];
pub(in crate::serve) const MERGED_DAYS: u64 = 7;
pub(in crate::serve) const MERGED_PAGE: usize = 20;

const MERGED_SECS: u64 = MERGED_DAYS * 86_400;

const PALETTE: [&str; 12] = [
    "#c94a4a", "#7b5fd6", "#c07a24", "#2f7fb8", "#3a8a6e", "#b8324c", "#526d82", "#8e5ea2", "#2e8b57", "#d2691e",
    "#4682b4", "#6b7280",
];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(in crate::serve) struct LabelChip {
    pub(in crate::serve) name: String,
    pub(in crate::serve) color: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(in crate::serve) struct BlockerRef {
    pub(in crate::serve) text: String,
    pub(in crate::serve) fleet: Option<String>,
    pub(in crate::serve) issue: u64,
    pub(in crate::serve) url: Option<String>,
    pub(in crate::serve) open: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub(in crate::serve) struct DeskItem {
    pub(in crate::serve) fleet: String,
    pub(in crate::serve) issue: u64,
    pub(in crate::serve) title: String,
    pub(in crate::serve) stage: String,
    pub(in crate::serve) state: String,
    pub(in crate::serve) badge: Option<String>,
    pub(in crate::serve) lane: Option<String>,
    pub(in crate::serve) lane_state: Option<String>,
    pub(in crate::serve) epic: Option<u64>,
    pub(in crate::serve) epic_title: Option<String>,
    pub(in crate::serve) labels: Vec<LabelChip>,
    pub(in crate::serve) blockers: Vec<BlockerRef>,
    pub(in crate::serve) pos: Option<usize>,
    pub(in crate::serve) t: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(in crate::serve) struct Filter {
    pub(in crate::serve) fleets: Vec<String>,
    pub(in crate::serve) labels: Vec<String>,
    pub(in crate::serve) stages: Vec<String>,
    pub(in crate::serve) epics: Vec<String>,
    pub(in crate::serve) blocked: String,
    pub(in crate::serve) group: String,
    pub(in crate::serve) view: Option<String>,
    pub(in crate::serve) page: usize,
    #[serde(skip)]
    pub(in crate::serve) explicit_fleet: bool,
}

#[derive(Clone, Debug, Default)]
pub(in crate::serve) struct FilterOptions {
    pub(in crate::serve) fleets: Vec<String>,
    pub(in crate::serve) labels: Vec<String>,
    pub(in crate::serve) epics: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(in crate::serve) struct BacklogGroup {
    pub(in crate::serve) id: String,
    pub(in crate::serve) label: String,
    pub(in crate::serve) count: usize,
    pub(in crate::serve) items: Vec<DeskItem>,
}

#[derive(Clone, Debug, Serialize)]
pub(in crate::serve) struct BacklogApi {
    pub(in crate::serve) group: String,
    pub(in crate::serve) total: usize,
    pub(in crate::serve) items: Vec<DeskItem>,
    pub(in crate::serve) groups: Vec<BacklogGroup>,
}

#[derive(Clone, Debug, Serialize)]
pub(in crate::serve) struct BoardColumn {
    pub(in crate::serve) stage: String,
    pub(in crate::serve) count: usize,
    pub(in crate::serve) items: Vec<DeskItem>,
    pub(in crate::serve) more: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(in crate::serve) struct BoardApi {
    pub(in crate::serve) days: u64,
    pub(in crate::serve) page: usize,
    pub(in crate::serve) columns: Vec<BoardColumn>,
}

pub(in crate::serve) fn label_color(name: &str, cached: Option<&str>) -> String {
    if let Some(c) = cached {
        let hex = c.trim().trim_start_matches('#');
        if hex.len() == 6 && hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
            return format!("#{}", hex.to_lowercase());
        }
    }
    let lower = name.trim().to_lowercase();
    let known = match lower.as_str() {
        "bug" => Some("#c94a4a"),
        "ui" => Some("#7b5fd6"),
        "perf" => Some("#c07a24"),
        "security" => Some("#b8324c"),
        "docs" => Some("#2f7fb8"),
        "design" => Some("#8e5ea2"),
        "refactor" => Some("#3a8a6e"),
        "infra" => Some("#526d82"),
        _ => None,
    };
    if let Some(hex) = known {
        return hex.to_string();
    }
    let hash = lower
        .bytes()
        .fold(5381usize, |h, b| h.wrapping_mul(33) ^ usize::from(b));
    let idx = hash % PALETTE.len();
    PALETTE.get(idx).copied().unwrap_or("#6b7280").to_string()
}

pub(in crate::serve) fn issue_tap(cfg: &Config, fleet: &str, issue: u64) -> k::Tap {
    if cfg.fleet.get(fleet).is_some_and(|fc| fc.tracker == TrackerKind::Local) {
        sheet(format!("/screens/issues/{fleet}/{issue}"))
    } else {
        sheet(format!("/screens/issue?repo={fleet}&issue={issue}"))
    }
}

pub(in crate::serve) fn blocker_tap(cfg: &Config, b: &BlockerRef) -> k::Tap {
    if let Some(f) = &b.fleet {
        return issue_tap(cfg, f, b.issue);
    }
    if let Some(u) = &b.url {
        return url(u.as_str());
    }
    url(format!("https://github.com/issues/{}", b.issue))
}

pub(in crate::serve) fn stage_tone(stage: &str, badge: Option<&str>) -> k::Tone {
    match badge {
        Some("needs-human") => return k::Tone::Bad,
        Some("parked") => return k::Tone::Mute,
        _ => {}
    }
    match stage {
        "queued" => k::Tone::Idle,
        "design" => k::Tone::Needs,
        "impl" => k::Tone::Working,
        "review" => k::Tone::Info,
        "ready" => k::Tone::Ok,
        "merged" => k::Tone::Done,
        _ => k::Tone::Mute,
    }
}

fn split_csv(s: &str) -> Vec<String> {
    let mut out = vec![];
    for raw in s.split(',') {
        let t = raw.trim();
        if !t.is_empty() && t != "all" && !out.iter().any(|x| x == t) {
            out.push(t.to_string());
        }
    }
    out
}

fn norm_epic(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("all") {
        return None;
    }
    if t.eq_ignore_ascii_case("none") || t.eq_ignore_ascii_case("no epic") {
        return Some("none".into());
    }
    let head = t.split_whitespace().next().unwrap_or(t);
    if let Some((f, n)) = head.split_once('#') {
        if let Ok(num) = n.parse::<u64>() {
            return Some(if f.is_empty() {
                format!("#{num}")
            } else {
                format!("{f}#{num}")
            });
        }
    }
    if let Ok(num) = head.trim_start_matches('#').parse::<u64>() {
        return Some(format!("#{num}"));
    }
    None
}

impl Filter {
    pub(in crate::serve) fn from_q(q: &Q) -> Self {
        let fleets = q.get("fleet").map_or_else(Vec::new, |s| split_csv(s));
        let explicit_fleet = q.contains_key("fleet");
        let labels = q.get("label").map_or_else(Vec::new, |s| split_csv(s));
        let stages = q
            .get("stage")
            .map_or_else(Vec::new, |s| split_csv(s))
            .into_iter()
            .filter(|s| STAGE_FILTERS.contains(&s.as_str()))
            .collect();
        let epics = q.get("epic").map_or_else(Vec::new, |s| {
            split_csv(s).into_iter().filter_map(|e| norm_epic(&e)).collect()
        });
        let blocked = q
            .get("blocked")
            .map(|s| s.trim().to_lowercase())
            .filter(|s| BLOCKED_OPTS.contains(&s.as_str()))
            .unwrap_or_else(|| "any".into());
        let group = q
            .get("group")
            .map(|s| s.trim().to_lowercase())
            .filter(|s| GROUPS.contains(&s.as_str()))
            .unwrap_or_else(|| "none".into());
        let view = q.get("view").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let page = q.get("page").and_then(|p| p.parse().ok()).unwrap_or(0);
        Self {
            fleets,
            labels,
            stages,
            epics,
            blocked,
            group,
            view,
            page,
            explicit_fleet,
        }
    }

    pub(in crate::serve) fn from_values(v: &Value) -> Self {
        let mut q = Q::new();
        for key in ["fleet", "label", "stage", "epic", "blocked", "group"] {
            if let Some(val) = v.get(key) {
                let s = list(val);
                if key == "fleet" || (!s.is_empty() && s != "all") {
                    q.insert(key.into(), s);
                }
            }
        }
        Self::from_q(&q)
    }

    pub(in crate::serve) fn apply_values(&self, v: &Value) -> Self {
        let mut next = self.clone();
        if let Some(val) = v.get("fleet") {
            next.fleets = split_csv(&list(val));
            next.explicit_fleet = true;
        }
        if let Some(val) = v.get("label") {
            next.labels = split_csv(&list(val));
        }
        if let Some(val) = v.get("stage") {
            next.stages = split_csv(&list(val))
                .into_iter()
                .filter(|s| STAGE_FILTERS.contains(&s.as_str()))
                .collect();
        }
        if let Some(val) = v.get("epic") {
            next.epics = split_csv(&list(val))
                .into_iter()
                .filter_map(|e| norm_epic(&e))
                .collect();
        }
        if let Some(val) = v.get("blocked") {
            let b = list(val).trim().to_lowercase();
            next.blocked = if BLOCKED_OPTS.contains(&b.as_str()) {
                b
            } else {
                "any".into()
            };
        }
        if let Some(val) = v.get("group") {
            let g = list(val).trim().to_lowercase();
            next.group = if GROUPS.contains(&g.as_str()) { g } else { "none".into() };
        }
        next.view = None;
        next.page = 0;
        next
    }

    pub(in crate::serve) fn to_q(&self, include_group: bool) -> Q {
        let mut q = Q::new();
        if !self.fleets.is_empty() {
            q.insert("fleet".into(), self.fleets.join(","));
        } else if self.explicit_fleet {
            q.insert("fleet".into(), "all".into());
        }
        if !self.labels.is_empty() {
            q.insert("label".into(), self.labels.join(","));
        }
        if !self.stages.is_empty() {
            q.insert("stage".into(), self.stages.join(","));
        }
        if !self.epics.is_empty() {
            q.insert("epic".into(), self.epics.join(","));
        }
        if !self.blocked.is_empty() && self.blocked != "any" {
            q.insert("blocked".into(), self.blocked.clone());
        }
        if include_group && !self.group.is_empty() && self.group != "none" {
            q.insert("group".into(), self.group.clone());
        }
        if let Some(v) = &self.view {
            q.insert("view".into(), v.clone());
        }
        q
    }

    pub(in crate::serve) fn to_query(&self, include_group: bool) -> String {
        let mut parts = vec![];
        let mut push = |k: &str, v: &str| {
            if !v.is_empty() {
                parts.push(format!("{k}={}", enc(v)));
            }
        };
        if !self.fleets.is_empty() {
            push("fleet", &self.fleets.join(","));
        } else if self.explicit_fleet {
            push("fleet", "all");
        }
        if !self.labels.is_empty() {
            push("label", &self.labels.join(","));
        }
        if !self.stages.is_empty() {
            push("stage", &self.stages.join(","));
        }
        if !self.epics.is_empty() {
            push("epic", &self.epics.join(","));
        }
        if !self.blocked.is_empty() && self.blocked != "any" {
            push("blocked", &self.blocked);
        }
        if include_group && !self.group.is_empty() && self.group != "none" {
            push("group", &self.group);
        }
        if let Some(v) = &self.view {
            push("view", v);
        }
        parts.join("&")
    }

    pub(in crate::serve) fn with_label(&self, name: &str) -> Self {
        let mut next = self.clone();
        if !next.labels.iter().any(|l| l.eq_ignore_ascii_case(name)) {
            next.labels.push(name.to_string());
        }
        next.view = None;
        next.page = 0;
        next
    }

    pub(in crate::serve) fn has_narrowing(&self) -> bool {
        !self.labels.is_empty()
            || !self.stages.is_empty()
            || !self.epics.is_empty()
            || (!self.blocked.is_empty() && self.blocked != "any")
    }

    pub(in crate::serve) fn active_count(&self) -> usize {
        self.fleets.len()
            + self.labels.len()
            + self.stages.len()
            + self.epics.len()
            + usize::from(!self.blocked.is_empty() && self.blocked != "any")
    }
}

pub(in crate::serve) fn path_with(path: &str, query: &str) -> String {
    if query.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{query}")
    }
}

fn prior_stage(ev: &[Event], fleet: &str, issue: u64) -> &'static str {
    for e in crate::events::of_issue(ev, fleet, issue).into_iter().rev() {
        match e.kind.as_str() {
            "merged" | "epic-landed" => return "merged",
            "design-approved" | "design-revise" | "reopened" | "fast-reverted" => return "queued",
            "design-rejected" | "design-review" => return "design",
            "spawn" => {
                if crate::events::checks(e) {
                    return "review";
                }
                match e.str("role").unwrap_or_default() {
                    "design" | "architect" => return "design",
                    "impl" | "fix" => return "impl",
                    _ => {}
                }
            }
            "verdict" => {
                return if e.str("verdict") == Some("PASS") {
                    "ready"
                } else {
                    "impl"
                };
            }
            "land-fix" | "watch-refix" | "reverted" => return "impl",
            _ => {}
        }
    }
    "queued"
}

pub(in crate::serve) fn stage_of(
    ev: &[Event],
    fleet: &str,
    issue: u64,
    raw: &str,
) -> (&'static str, Option<&'static str>) {
    match raw {
        "merged" => ("merged", None),
        "ready" => ("ready", None),
        "queued" | "blocked" => ("queued", None),
        "needs-human" => (prior_stage(ev, fleet, issue), Some("needs-human")),
        "parked" => (prior_stage(ev, fleet, issue), Some("parked")),
        s if s.starts_with("design") || s.starts_with("architect") => ("design", None),
        s if s.starts_with("review") || s.starts_with("verify") || s.starts_with("rev") => ("review", None),
        s if s == "impl" || s.starts_with("fix") => ("impl", None),
        _ => ("queued", None),
    }
}

struct Meta {
    title: String,
    labels: Vec<LabelChip>,
    closed: bool,
}

fn parse_labels(v: &Value) -> Vec<LabelChip> {
    let mut out = vec![];
    let Some(arr) = v.as_array() else {
        return out;
    };
    for item in arr {
        let (name, col) = match item {
            Value::String(s) => (s.as_str(), None),
            Value::Object(m) => (
                m.get("name").and_then(Value::as_str).unwrap_or_default(),
                m.get("color").and_then(Value::as_str),
            ),
            _ => ("", None),
        };
        let name = name.trim();
        if !name.is_empty() && !out.iter().any(|l: &LabelChip| l.name.eq_ignore_ascii_case(name)) {
            out.push(LabelChip {
                name: name.to_string(),
                color: label_color(name, col),
            });
        }
    }
    out
}

fn fleet_meta(ctx: &Ctx, fc: &Fleet) -> BTreeMap<u64, Meta> {
    let mut map = BTreeMap::new();
    if fc.tracker == TrackerKind::Local {
        let t = crate::tracker::local::LocalTracker::new(ctx, &fc.name, fc.issue_start.unwrap_or(1));
        for i in t.all("all").unwrap_or_default() {
            let labels = i
                .labels
                .into_iter()
                .map(|name| {
                    let color = label_color(&name, None);
                    LabelChip { name, color }
                })
                .collect();
            map.insert(
                i.number,
                Meta {
                    title: i.title,
                    labels,
                    closed: i.state != "OPEN",
                },
            );
        }
        return map;
    }
    if let Some(backlog) = gh::cached(ctx, "backlog", &fc.name, 0) {
        if let Some(issues) = backlog.at("issues").as_object() {
            for (k, v) in issues {
                let Ok(n) = k.parse::<u64>() else { continue };
                let title = v.at("title").as_str().unwrap_or_default().to_string();
                let labels = parse_labels(v.at("labels"));
                let closed = v.at("state").as_str().is_some_and(|s| s != "OPEN");
                map.insert(n, Meta { title, labels, closed });
            }
        }
    }
    map
}

pub(in crate::serve) fn issue_title(ctx: &Ctx, cfg: &Config, fleet: &str, n: u64) -> String {
    if let Some(fc) = cfg.fleet.get(fleet) {
        if fc.tracker == TrackerKind::Local {
            let t = crate::tracker::local::LocalTracker::new(ctx, fleet, fc.issue_start.unwrap_or(1));
            if let Ok(Some(i)) = t.get(n) {
                return i.title;
            }
        }
    }
    gh::cached_title(ctx, fleet, n).unwrap_or_default()
}

pub(in crate::serve) fn issue_labels(ctx: &Ctx, cfg: &Config, fleet: &str, n: u64) -> Vec<LabelChip> {
    if let Some(fc) = cfg.fleet.get(fleet) {
        if fc.tracker == TrackerKind::Local {
            let t = crate::tracker::local::LocalTracker::new(ctx, fleet, fc.issue_start.unwrap_or(1));
            if let Ok(Some(i)) = t.get(n) {
                return i
                    .labels
                    .into_iter()
                    .map(|name| {
                        let color = label_color(&name, None);
                        LabelChip { name, color }
                    })
                    .collect();
            }
        }
    }
    if let Some(spec) = gh::cached_spec(ctx, fleet, n) {
        let got = parse_labels(spec.at("labels"));
        if !got.is_empty() {
            return got;
        }
    }
    if let Some(backlog) = gh::cached(ctx, "backlog", fleet, 0) {
        let got = parse_labels(backlog.at("issues").at(n.to_string()).at("labels"));
        if !got.is_empty() {
            return got;
        }
    }
    vec![]
}

pub(in crate::serve) fn resolve_blocker(
    cfg: &Config,
    ev: &Log,
    closed_ext: &BTreeSet<String>,
    local_closed: &BTreeSet<(String, u64)>,
    fleet: &str,
    raw: &str,
) -> Option<BlockerRef> {
    let (on, num_str) = raw.rsplit_once('#')?;
    let issue: u64 = num_str.parse().ok()?;
    let fleet_match = cfg
        .fleet
        .iter()
        .find(|(name, fc)| name.as_str() == on || fc.repo == on)
        .map(|(name, _)| name.clone());
    let done = |bf: &str, bn: u64| {
        let st = ev.states.get(&(bf.to_string(), bn)).map_or("", |s| s.state.as_str());
        matches!(st, "merged" | "closed") || local_closed.contains(&(bf.to_string(), bn))
    };
    if let Some(bf) = fleet_match {
        let open = !done(&bf, issue) && !closed_ext.contains(raw) && !closed_ext.contains(&format!("{bf}#{issue}"));
        let text = if bf == fleet {
            format!("#{issue}")
        } else {
            format!("{bf}#{issue}")
        };
        return Some(BlockerRef {
            text,
            fleet: Some(bf),
            issue,
            url: None,
            open,
        });
    }
    let open = !closed_ext.contains(raw);
    let link = on
        .contains('/')
        .then(|| format!("https://github.com/{on}/issues/{issue}"));
    Some(BlockerRef {
        text: raw.to_string(),
        fleet: None,
        issue,
        url: link,
        open,
    })
}

pub(in crate::serve) fn closed_refs(ev: &[Event]) -> BTreeSet<String> {
    crate::events::of_kind(ev, &["blocker-closed"])
        .into_iter()
        .filter_map(|e| e.str("ref").map(String::from))
        .collect()
}

pub(in crate::serve) fn item_blockers(
    cfg: &Config,
    ev: &Log,
    closed_ext: &BTreeSet<String>,
    local_closed: &BTreeSet<(String, u64)>,
    fleet: &str,
    qitem: &crate::queue::Item,
) -> Vec<BlockerRef> {
    let mut out = vec![];
    for &b in &qitem.blockers {
        if let Some(r) = resolve_blocker(cfg, ev, closed_ext, local_closed, fleet, &format!("{fleet}#{b}")) {
            if !out.iter().any(|x: &BlockerRef| x.text == r.text) {
                out.push(r);
            }
        }
    }
    for ext in &qitem.ext {
        if let Some(r) = resolve_blocker(cfg, ev, closed_ext, local_closed, fleet, ext) {
            if !out.iter().any(|x: &BlockerRef| x.text == r.text) {
                out.push(r);
            }
        }
    }
    out
}

type MetaByFleet = BTreeMap<String, BTreeMap<u64, Meta>>;

fn metas(ctx: &Ctx, cfg: &Config) -> (MetaByFleet, BTreeSet<(String, u64)>) {
    let mut meta_by_fleet: MetaByFleet = BTreeMap::new();
    let mut local_closed: BTreeSet<(String, u64)> = BTreeSet::new();
    for (fname, fc) in &cfg.fleet {
        let m = fleet_meta(ctx, fc);
        for (&n, info) in &m {
            if info.closed {
                local_closed.insert((fname.clone(), n));
            }
        }
        meta_by_fleet.insert(fname.clone(), m);
    }
    (meta_by_fleet, local_closed)
}

struct ItemBuild<'a> {
    ctx: &'a Ctx,
    cfg: &'a Config,
    ev: &'a Log,
    lanes: &'a [Lane],
    closed_ext: &'a BTreeSet<String>,
    local_closed: &'a BTreeSet<(String, u64)>,
    fname: &'a String,
    qmap: BTreeMap<u64, &'a crate::queue::Item>,
    epic_titles: BTreeMap<u64, String>,
    meta: Option<&'a BTreeMap<u64, Meta>>,
}

impl ItemBuild<'_> {
    fn title_labels(&self, n: u64) -> (String, Vec<LabelChip>) {
        let (ctx, fname) = (self.ctx, self.fname);
        let m = self.meta.and_then(|m| m.get(&n));
        let title = m
            .map(|x| x.title.clone())
            .filter(|t| !t.is_empty())
            .or_else(|| gh::cached_title(ctx, fname, n))
            .unwrap_or_default();
        let labels = m
            .map(|x| x.labels.clone())
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| {
                gh::cached_spec(ctx, fname, n)
                    .map(|s| parse_labels(s.at("labels")))
                    .unwrap_or_default()
            });
        (title, labels)
    }

    fn blockers(&self, n: u64) -> Vec<BlockerRef> {
        self.qmap
            .get(&n)
            .map(|qi| {
                item_blockers(self.cfg, self.ev, self.closed_ext, self.local_closed, self.fname, qi)
                    .into_iter()
                    .filter(|b| b.open)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn epic_title(&self, epic: Option<u64>) -> Option<String> {
        epic.map(|p| {
            self.epic_titles
                .get(&p)
                .cloned()
                .filter(|t| !t.is_empty())
                .or_else(|| issue_title(self.ctx, self.cfg, self.fname, p).into())
                .unwrap_or_default()
        })
    }

    fn item(&self, n: u64, pos: Option<usize>, st: Option<&IssueState>) -> DeskItem {
        let (ev, fname) = (self.ev, self.fname);
        let raw_state = st.map_or("queued", |s| s.state.as_str());
        let (stage, badge) = stage_of(ev, fname, n, raw_state);
        let (title, labels) = self.title_labels(n);
        let epic = crate::epic::parent_of(ev, &ev.states, fname, n);
        let lane_name = st.and_then(|s| s.lane.clone()).filter(|_| stage != "merged");
        let lane_state = lane_name
            .as_ref()
            .and_then(|ln| self.lanes.iter().find(|l| l.name == *ln))
            .map(|l| l.state.clone());
        let t = st
            .map(|s| s.last_ts)
            .filter(|&ts| ts > 0)
            .unwrap_or_else(|| crate::queue::queued_at(ev, fname, n));
        DeskItem {
            fleet: fname.clone(),
            issue: n,
            title,
            stage: stage.to_string(),
            state: raw_state.to_string(),
            badge: badge.map(String::from),
            lane: lane_name,
            lane_state,
            epic,
            epic_title: self.epic_title(epic),
            labels,
            blockers: self.blockers(n),
            pos,
            t,
        }
    }
}

pub(in crate::serve) fn collect(ctx: &Ctx, cfg: &Config, ev: &Log, lanes: &[Lane]) -> Vec<DeskItem> {
    let closed_ext = closed_refs(ev);
    let (meta_by_fleet, local_closed) = metas(ctx, cfg);
    let mut out = vec![];
    for fname in cfg.fleet.keys() {
        let replayed = crate::queue::replay(ev, fname);
        let epics = crate::epic::open(ctx, ev, &ev.states, fname);
        let b = ItemBuild {
            ctx,
            cfg,
            ev,
            lanes,
            closed_ext: &closed_ext,
            local_closed: &local_closed,
            fname,
            qmap: replayed.iter().map(|i| (i.issue, i)).collect(),
            epic_titles: epics.into_iter().map(|e| (e.parent, e.title)).collect(),
            meta: meta_by_fleet.get(fname),
        };
        fleet_items(&b, &mut out);
    }
    out
}

fn fleet_items(b: &ItemBuild<'_>, out: &mut Vec<DeskItem>) {
    let (ctx, ev, fname) = (b.ctx, b.ev, b.fname);
    let view = crate::queue::view(ev, &ev.states, fname);
    let mut seen = BTreeSet::new();
    for (idx, qi) in view.iter().enumerate() {
        seen.insert(qi.issue);
        let st = ev.states.get(&(fname.clone(), qi.issue));
        out.push(b.item(qi.issue, Some(idx + 1), st));
    }

    let mut extra: Vec<&IssueState> = ev
        .states
        .values()
        .filter(|s| s.fleet == *fname && !seen.contains(&s.issue) && s.state != "closed")
        .filter(|s| s.state != "merged" || ctx.now.saturating_sub(s.last_ts) <= MERGED_SECS)
        .filter(|s| !gh::cached_spec(ctx, fname, s.issue).is_some_and(|v| gh::is_pr(&v)))
        .collect();
    extra.sort_by(|a, b| b.last_ts.cmp(&a.last_ts).then(a.issue.cmp(&b.issue)));
    for s in extra {
        seen.insert(s.issue);
        out.push(b.item(s.issue, None, Some(s)));
    }
}

pub(in crate::serve) fn matches(item: &DeskItem, f: &Filter) -> bool {
    if !f.fleets.is_empty() && !f.fleets.iter().any(|x| x == &item.fleet) {
        return false;
    }
    if !f.labels.is_empty()
        && !f
            .labels
            .iter()
            .any(|want| item.labels.iter().any(|l| l.name.eq_ignore_ascii_case(want)))
    {
        return false;
    }
    if !f.stages.is_empty() {
        let hit = f.stages.iter().any(|want| match want.as_str() {
            "needs-human" => item.badge.as_deref() == Some("needs-human"),
            "parked" => item.badge.as_deref() == Some("parked"),
            s => item.stage == s,
        });
        if !hit {
            return false;
        }
    }
    if !f.epics.is_empty() {
        let hit = f.epics.iter().any(|want| match (want.as_str(), item.epic) {
            ("none", None) => true,
            ("none", Some(_)) | (_, None) => false,
            (w, Some(p)) => {
                if let Some((ef, en)) = w.split_once('#') {
                    en.parse::<u64>().ok() == Some(p) && (ef.is_empty() || ef == item.fleet)
                } else {
                    w.parse::<u64>().ok() == Some(p)
                }
            }
        });
        if !hit {
            return false;
        }
    }
    match f.blocked.as_str() {
        "yes" if item.blockers.is_empty() => return false,
        "no" if !item.blockers.is_empty() => return false,
        _ => {}
    }
    true
}

pub(in crate::serve) fn options_of(cfg: &Config, items: &[DeskItem], f: &Filter) -> FilterOptions {
    let fleets: Vec<String> = cfg.fleet.keys().cloned().collect();
    let mut labels = BTreeSet::new();
    let mut epics: BTreeMap<(String, u64), String> = BTreeMap::new();
    let mut multi_fleet = BTreeSet::new();
    for i in items {
        for l in &i.labels {
            labels.insert(l.name.clone());
        }
        if let Some(p) = i.epic {
            multi_fleet.insert(i.fleet.clone());
            epics
                .entry((i.fleet.clone(), p))
                .or_insert_with(|| i.epic_title.clone().unwrap_or_default());
        }
    }
    for l in &f.labels {
        labels.insert(l.clone());
    }
    let show_fleet = fleets.len() > 1 && multi_fleet.len() > 1;
    let mut epic_opts: Vec<String> = epics
        .into_iter()
        .map(|((fl, p), title)| {
            let prefix = if show_fleet {
                format!("{fl}#{p}")
            } else {
                format!("#{p}")
            };
            if title.is_empty() {
                prefix
            } else {
                format!("{prefix} {title}")
            }
        })
        .collect();
    epic_opts.push("No epic".into());
    FilterOptions {
        fleets,
        labels: labels.into_iter().collect(),
        epics: epic_opts,
    }
}

pub(in crate::serve) fn backlog_items(items: &[DeskItem], f: &Filter) -> Vec<DeskItem> {
    let wants_merged = f.stages.iter().any(|s| s == "merged");
    items
        .iter()
        .filter(|i| wants_merged || i.pos.is_some())
        .filter(|i| matches(i, f))
        .cloned()
        .collect()
}

pub(in crate::serve) fn group_items(items: &[DeskItem], group: &str) -> Vec<BacklogGroup> {
    match group {
        "epic" => by_epic(items),
        "stage" => by_stage(items),
        "fleet" => by_fleet(items),
        _ => vec![BacklogGroup {
            id: "g-all".into(),
            label: "Backlog".into(),
            count: items.len(),
            items: items.to_vec(),
        }],
    }
}

fn by_epic(items: &[DeskItem]) -> Vec<BacklogGroup> {
    type EpicBucket = (Option<(String, u64)>, String, Vec<DeskItem>);
    let mut order: Vec<EpicBucket> = vec![];
    let mut none = vec![];
    for it in items {
        if let Some(p) = it.epic {
            let key = Some((it.fleet.clone(), p));
            if let Some(g) = order.iter_mut().find(|g| g.0 == key) {
                g.2.push(it.clone());
            } else {
                let title = it.epic_title.as_deref().unwrap_or_default().trim();
                let label = if title.is_empty() {
                    format!("#{p}")
                } else {
                    format!("#{p} {title}")
                };
                order.push((key, label, vec![it.clone()]));
            }
        } else {
            none.push(it.clone());
        }
    }
    let mut groups: Vec<BacklogGroup> = order
        .into_iter()
        .map(|(k, label, list)| {
            let id = match k {
                Some((fl, p)) => format!("g-epic-{fl}-{p}"),
                None => "g-epic-none".into(),
            };
            let count = list.len();
            BacklogGroup {
                id,
                label,
                count,
                items: list,
            }
        })
        .collect();
    if !none.is_empty() {
        let count = none.len();
        groups.push(BacklogGroup {
            id: "g-epic-none".into(),
            label: "No epic".into(),
            count,
            items: none,
        });
    }
    groups
}

fn by_stage(items: &[DeskItem]) -> Vec<BacklogGroup> {
    STAGES
        .iter()
        .filter_map(|&st| {
            let list: Vec<DeskItem> = items.iter().filter(|i| i.stage == st).cloned().collect();
            (!list.is_empty()).then(|| {
                let count = list.len();
                BacklogGroup {
                    id: format!("g-stage-{st}"),
                    label: st.to_string(),
                    count,
                    items: list,
                }
            })
        })
        .collect()
}

fn by_fleet(items: &[DeskItem]) -> Vec<BacklogGroup> {
    let mut order: Vec<(String, Vec<DeskItem>)> = vec![];
    for it in items {
        if let Some(g) = order.iter_mut().find(|g| g.0 == it.fleet) {
            g.1.push(it.clone());
        } else {
            order.push((it.fleet.clone(), vec![it.clone()]));
        }
    }
    order
        .into_iter()
        .map(|(fl, list)| {
            let count = list.len();
            BacklogGroup {
                id: format!("g-fleet-{fl}"),
                label: fl,
                count,
                items: list,
            }
        })
        .collect()
}

pub(in crate::serve) fn backlog_api(items: &[DeskItem], f: &Filter) -> BacklogApi {
    let matched = backlog_items(items, f);
    let groups = group_items(&matched, &f.group);
    BacklogApi {
        group: f.group.clone(),
        total: matched.len(),
        items: matched,
        groups,
    }
}

pub(in crate::serve) fn board_api(items: &[DeskItem], f: &Filter) -> BoardApi {
    let matched: Vec<&DeskItem> = items.iter().filter(|i| matches(i, f)).collect();
    let columns = STAGES
        .iter()
        .map(|&st| {
            let mut col: Vec<DeskItem> = matched.iter().filter(|i| i.stage == st).copied().cloned().collect();
            let count = col.len();
            let mut more = false;
            if st == "merged" {
                col.sort_by(|a, b| b.t.cmp(&a.t).then(a.issue.cmp(&b.issue)));
                let limit = (f.page + 1).saturating_mul(MERGED_PAGE);
                if col.len() > limit {
                    more = true;
                    col.truncate(limit);
                }
            }
            BoardColumn {
                stage: st.to_string(),
                count,
                items: col,
                more,
            }
        })
        .collect();
    BoardApi {
        days: MERGED_DAYS,
        page: f.page,
        columns,
    }
}

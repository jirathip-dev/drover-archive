use super::facts::{Ask, Cond, Fact, Fast, Host, Lane, Pr, Turn, Verdict};
use crate::config::LIMIT_DOCS;
use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::OnceLock;

include!(concat!(env!("OUT_DIR"), "/flow_files.rs"));

macro_rules! names {
    ($(#[$m:meta])* $name:ident { $($(#[$vm:meta])* $v:ident = $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
        pub enum $name {
            $($(#[$vm])* #[serde(rename = $s)] $v),+
        }
        impl $name {
            pub fn name(self) -> &'static str {
                match self {
                    $($name::$v => $s),+
                }
            }
        }
    };
}

names!(Owner { Drive = "drive", Ci = "ci", Lane = "lane", Orchestrator = "orchestrator", Owner = "owner" });
names!(#[derive(Default)] Since { #[default] Entered = "entered", Heard = "heard", HostHeard = "host-heard", Reset = "reset" });
names!(#[derive(Default)] Escalate { #[default] Ladder = "ladder", Orchestrator = "orchestrator", Owner = "owner" });
names!(Action {
    Wait = "wait", Start = "start", SpawnBuild = "spawn-build", SpawnCheck = "spawn-check", Respawn = "respawn",
    RespawnCheck = "respawn-check", Move = "move", Update = "update", Nudge = "nudge",
    ContinueAtReset = "continue-at-reset", TellCheck = "tell-check", Deliver = "deliver", HandOff = "hand-off",
    Record = "record", NoChange = "no-change", CiFail = "ci-fail", UnstickCi = "unstick-ci", Merge = "merge",
    RecordMerge = "record-merge", ApplyDecision = "apply-decision", RaiseCard = "raise-card", Remind = "remind",
    TakeDefault = "take-default", ToOwner = "to-owner", Expire = "expire", CloseSuperseded = "close-superseded",
    RunCard = "run-card", KillRun = "kill-run", DeliverHandoff = "deliver-handoff",
    TellOrchestrator = "tell-orchestrator", Release = "release", EndPass = "end-pass", DropMarker = "drop-marker",
    Clean = "clean", Reconcile = "reconcile", AwaitTarget = "await-target", Repair = "repair",
});

/// A row's clock: a `[limits]` key, the subject's own timeout, or the owner's stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timeout {
    Limit(&'static str),
    Subject,
    OwnerHeld,
}

impl TryFrom<String> for Timeout {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        match s.as_str() {
            "subject" => Ok(Timeout::Subject),
            "owner-held" => Ok(Timeout::OwnerHeld),
            k => LIMIT_DOCS
                .iter()
                .find(|d| d.0 == k)
                .map(|d| Timeout::Limit(d.0))
                .ok_or_else(|| format!("timeout `{k}` is no [limits] key, `subject` or `owner-held`")),
        }
    }
}

impl<'de> Deserialize<'de> for Timeout {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Timeout::try_from(String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

impl Timeout {
    pub fn name(self) -> &'static str {
        match self {
            Timeout::Limit(k) => k,
            Timeout::Subject => "subject",
            Timeout::OwnerHeld => "owner-held",
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Pick<T> {
    Any(Star),
    Of(Vec<T>),
}

#[derive(Deserialize)]
enum Star {
    #[serde(rename = "*")]
    Any,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WhenFile {
    lane: Option<Pick<Lane>>,
    host: Option<Pick<Host>>,
    pr: Option<Pick<Pr>>,
    verdict: Option<Pick<Verdict>>,
    ask: Option<Pick<Ask>>,
    turn: Option<Pick<Turn>>,
    fast: Option<Pick<Fast>>,
}

fn view<T: Copy>(p: Option<Pick<T>>, name: fn(T) -> &'static str) -> Option<Vec<&'static str>> {
    p.map(|p| match p {
        Pick::Any(Star::Any) => vec!["*"],
        Pick::Of(v) => v.into_iter().map(name).collect(),
    })
}

/// Per fact a row names, the values it matches (`*`: any).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct When(pub BTreeMap<Fact, Vec<&'static str>>);

impl From<WhenFile> for When {
    fn from(w: WhenFile) -> Self {
        let all = [
            (Fact::Lane, view(w.lane, Lane::name)),
            (Fact::Host, view(w.host, Host::name)),
            (Fact::Pr, view(w.pr, Pr::name)),
            (Fact::Verdict, view(w.verdict, Verdict::name)),
            (Fact::Ask, view(w.ask, Ask::name)),
            (Fact::Turn, view(w.turn, Turn::name)),
            (Fact::Fast, view(w.fast, Fast::name)),
        ];
        When(all.into_iter().filter_map(|(f, v)| Some((f, v?))).collect())
    }
}

impl When {
    pub fn matches(&self, c: &Cond) -> bool {
        self.0.iter().all(|(f, v)| v.contains(&"*") || v.contains(&c.value(*f)))
    }
    /// The row names `value` of `fact` itself, not through `*`.
    pub fn names(&self, fact: Fact, value: &str) -> bool {
        self.0.get(&fact).is_some_and(|v| v.contains(&value))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RowFile {
    id: String,
    when: WhenFile,
    #[serde(rename = "do")]
    act: Action,
    #[serde(default)]
    then: Vec<Action>,
    owner: Owner,
    timeout: Timeout,
    #[serde(default)]
    since: Since,
    #[serde(default)]
    escalate: Escalate,
    #[serde(default)]
    to: Vec<String>,
    say: String,
}

/// One row: when its condition holds, what happens, who owns it, by when, and how it escalates.
#[derive(Debug, Clone)]
pub struct Row {
    pub id: String,
    pub when: When,
    pub act: Action,
    pub then: Vec<Action>,
    pub owner: Owner,
    pub timeout: Timeout,
    pub since: Since,
    pub escalate: Escalate,
    pub to: Vec<String>,
    pub say: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StateFileSpec {
    flow: String,
    states: Vec<String>,
    reads: Vec<Fact>,
    ignores: Vec<Fact>,
    #[serde(default)]
    in_flight: bool,
    row: Vec<RowFile>,
}

/// One file of a flow: the states it covers, the facts they read and their rows, first match wins.
#[derive(Debug, Clone)]
pub struct StateFile {
    pub name: String,
    pub states: Vec<String>,
    pub reads: Vec<Fact>,
    pub in_flight: bool,
    pub rows: Vec<Row>,
}

impl StateFile {
    pub fn row(&self, c: &Cond) -> Option<&Row> {
        self.rows.iter().find(|r| r.when.matches(c))
    }
}

/// One flow (`issue`, `ask`, `card`, …) and its state files.
#[derive(Debug, Clone)]
pub struct Flow {
    pub name: String,
    pub files: Vec<StateFile>,
}

/// Every flow's rows, as `crates/core/flow/` holds them.
#[derive(Debug, Clone)]
pub struct Table {
    pub flows: Vec<Flow>,
}

impl Table {
    pub fn flow(&self, name: &str) -> Option<&Flow> {
        self.flows.iter().find(|f| f.name == name)
    }
}

fn file(path: &str, text: &str) -> Result<(String, StateFile)> {
    let (flow, name) = path
        .strip_suffix(".toml")
        .and_then(|p| p.split_once('/'))
        .ok_or_else(|| anyhow!("not <flow>/<state>.toml"))?;
    let spec: StateFileSpec = toml::from_str(text)?;
    if spec.flow != flow {
        bail!("flow `{}` in folder `{flow}`", spec.flow);
    }
    if Fact::ALL
        .iter()
        .any(|f| spec.reads.contains(f) == spec.ignores.contains(f))
    {
        bail!("reads and ignores must hold every fact once");
    }
    let mut rows: Vec<Row> = vec![];
    for r in spec.row {
        let id = format!("{flow}/{name}/{}", r.id);
        let when = When::from(r.when);
        if !when
            .0
            .keys()
            .eq(spec.reads.iter().collect::<std::collections::BTreeSet<_>>())
        {
            bail!("{id}: `when` must name exactly the facts in `reads`");
        }
        if when.0.values().any(Vec::is_empty) || r.then.len() > 2 || rows.iter().any(|x| x.id == id) {
            bail!("{id}: an empty value list, over two `then`, or a second row of this id");
        }
        rows.push(Row {
            id,
            when,
            act: r.act,
            then: r.then,
            owner: r.owner,
            timeout: r.timeout,
            since: r.since,
            escalate: r.escalate,
            to: r.to,
            say: r.say,
        });
    }
    let name = name.to_string();
    let (states, reads, in_flight) = (spec.states, spec.reads, spec.in_flight);
    Ok((
        flow.to_string(),
        StateFile {
            name,
            states,
            reads,
            in_flight,
            rows,
        },
    ))
}

/// Load a table from `(path, text)` pairs, `path` being `<flow>/<state>.toml`.
pub fn parse(files: &[(&str, &str)]) -> Result<Table> {
    let mut flows: Vec<Flow> = vec![];
    for (path, text) in files {
        let (flow, f) = file(path, text).with_context(|| format!("crates/core/flow/{path}"))?;
        match flows.iter_mut().find(|x| x.name == flow) {
            Some(x) => x.files.push(f),
            None => flows.push(Flow {
                name: flow,
                files: vec![f],
            }),
        }
    }
    Ok(Table { flows })
}

/// The embedded table, loaded once.
pub fn table() -> Result<&'static Table> {
    static T: OnceLock<Result<Table, String>> = OnceLock::new();
    let rows: Vec<(&str, &str)> = (FILES.iter().copied())
        .filter(|f| f.0.contains('/') && !f.0.starts_with("code/"))
        .collect();
    T.get_or_init(|| parse(&rows).map_err(|e| format!("{e:#}")))
        .as_ref()
        .map_err(|e| anyhow!("{e}"))
}

names!(
    Releases { Slot = "slot", Host = "host", Lands = "lands", Owner = "owner", Target = "target", At = "at", Sweep = "sweep", Repair = "repair" }
);
names!(
    Then { Retry = "retry", Ladder = "ladder", Owner = "owner" }
);

impl Releases {
    pub(crate) fn held_by_holder(self) -> bool {
        matches!(
            self,
            Releases::Slot | Releases::Host | Releases::Lands | Releases::Owner
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CodeFile {
    code: String,
    #[serde(rename = "final", default)]
    ends: bool,
    release: Option<Releases>,
    limit: Option<String>,
    then: Option<Then>,
    owner: Option<String>,
    say: String,
}

/// A refusal code's limit: its holder's, or a `[limits]` key and what happens at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    Holder,
    Own(&'static str, Then),
}

/// What a refusal code means for a step: it ends the row, or holds it until a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Final,
    Hold {
        release: Releases,
        limit: Limit,
        owner: Option<String>,
    },
}

/// One `crates/core/flow/code/<code>.toml`: a hold with its release and limit, or a final refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Code {
    pub code: String,
    pub kind: Kind,
    pub say: String,
}

const LISTS: [&str; 9] = [
    "soft",
    "skip",
    "disk",
    "room",
    "stops",
    "host-wide",
    "host-wait",
    "repeat",
    "owner",
];

fn limit_key(k: &str) -> Result<&'static str> {
    LIMIT_DOCS
        .iter()
        .find(|d| d.0 == k)
        .map(|d| d.0)
        .ok_or_else(|| anyhow!("limit `{k}` is no [limits] key or `holder`"))
}

fn code_file(path: &str, text: &str) -> Result<Code> {
    let f: CodeFile = toml::from_str(text)?;
    let name = f.code.to_lowercase().replace('_', "-");
    if path != format!("code/{name}.toml") {
        bail!("code `{}` belongs in code/{name}.toml", f.code);
    }
    let kind = match (f.ends, f.release, f.limit.as_deref(), f.then) {
        (true, None, None, None) => Kind::Final,
        (false, Some(r), Some("holder"), None) if r.held_by_holder() => Kind::Hold {
            release: r,
            limit: Limit::Holder,
            owner: f.owner,
        },
        (false, Some(r), Some("holder"), _) if !r.held_by_holder() => {
            bail!("`holder` on release `{}`: it has no holder", r.name())
        }
        (false, Some(r), Some(k), Some(t)) => Kind::Hold {
            release: r,
            limit: Limit::Own(limit_key(k)?, t),
            owner: f.owner,
        },
        _ => bail!("neither `final = true` nor a hold with a release, a limit and (unless `holder`) a `then`"),
    };
    Ok(Code {
        code: f.code,
        kind,
        say: f.say,
    })
}

/// Load the code files from `(path, text)` pairs, `path` being `code/<code>.toml`.
pub fn parse_codes(files: &[(&str, &str)]) -> Result<Vec<Code>> {
    let codes = files
        .iter()
        .map(|(p, t)| code_file(p, t).with_context(|| format!("crates/core/flow/{p}")));
    codes.collect()
}

/// The embedded code files, loaded once.
pub fn codes() -> Result<&'static [Code]> {
    static C: OnceLock<Result<Vec<Code>, String>> = OnceLock::new();
    let files: Vec<(&str, &str)> = FILES.iter().copied().filter(|f| f.0.starts_with("code/")).collect();
    C.get_or_init(|| parse_codes(&files).map_err(|e| format!("{e:#}")))
        .as_ref()
        .map(Vec::as_slice)
        .map_err(|e| anyhow!("{e}"))
}

/// `code`'s file, if it has one: a code with none is a failed try.
pub fn code(code: &str) -> Option<&'static Code> {
    codes().ok()?.iter().find(|c| c.code == code)
}

pub(crate) fn parse_outcomes(text: &str) -> Result<BTreeMap<String, Vec<String>>> {
    let lists: BTreeMap<String, Vec<String>> = toml::from_str(text).context("crates/core/flow/outcomes.toml")?;
    if !lists
        .keys()
        .map(String::as_str)
        .eq(LISTS.iter().copied().collect::<std::collections::BTreeSet<_>>())
    {
        bail!("outcomes.toml: the lists are exactly {LISTS:?}");
    }
    Ok(lists)
}

pub(crate) fn outcomes() -> Result<&'static BTreeMap<String, Vec<String>>> {
    static O: OnceLock<Result<BTreeMap<String, Vec<String>>, String>> = OnceLock::new();
    let text = FILES.iter().find(|f| f.0 == "outcomes.toml").map_or("", |f| f.1);
    O.get_or_init(|| parse_outcomes(text).map_err(|e| format!("{e:#}")))
        .as_ref()
        .map_err(|e| anyhow!("{e}"))
}

/// `code` is in `outcomes.toml`'s list `list` (`soft`, `skip`, `disk`, `room`, `stops`, `host-wide`, `host-wait`, `repeat`, `owner`).
pub fn listed(list: &str, code: &str) -> bool {
    outcomes().is_ok_and(|o| o.get(list).is_some_and(|l| l.iter().any(|c| c == code)))
}

/// The codes in `outcomes.toml`'s list `list`.
pub fn list(list: &str) -> Vec<&'static str> {
    let o = outcomes().ok().and_then(|o| o.get(list));
    o.map(|l| l.iter().map(String::as_str).collect()).unwrap_or_default()
}

impl Code {
    /// Today's drive's class of the code until #2085: `queued`, `held`, `final` or `failed`.
    pub fn class(&self) -> &'static str {
        match &self.kind {
            Kind::Final
            | Kind::Hold {
                release: Releases::Sweep,
                ..
            } => "final",
            Kind::Hold {
                release: Releases::Slot | Releases::Host,
                ..
            } => "held",
            Kind::Hold {
                release: Releases::Repair,
                ..
            } => "failed",
            Kind::Hold { .. } => "queued",
        }
    }
}

/// `code`'s class for today's drive: its file's, else `failed`.
pub fn class(code: &str) -> &'static str {
    self::code(code).map_or("failed", Code::class)
}

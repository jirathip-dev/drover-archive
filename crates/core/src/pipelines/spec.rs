use crate::config::{Fleet, Platform};
use crate::forge::git;
use crate::runner::Runner;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// Where a repo keeps its pipelines.
pub const DIR: &str = ".drover/pipelines";
/// The pipeline whose runs are a local forge's CI (a head's rollup).
pub const CHECK: &str = "check";
/// The built-in `check`'s one step: the name its rollup shows and a local fleet's `required_checks` names.
pub const GATES: &str = "gates";

/// What queues a pipeline's run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum On {
    Head,
    Merge,
    Tag,
    Schedule,
    Card,
}

impl On {
    /// Its word in a file, a run row and a line.
    pub fn word(self) -> &'static str {
        match self {
            On::Head => "head",
            On::Merge => "merge",
            On::Tag => "tag",
            On::Schedule => "schedule",
            On::Card => "card",
        }
    }
}

/// Which older runs of its line a newer head supersedes: the queued ones, or the running one too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Coalesce {
    Queued,
    Running,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    on: Vec<On>,
    every: Option<String>,
    branch: Option<Branches>,
    coalesce: Option<Coalesce>,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    paths_ignore: Vec<String>,
    #[serde(default)]
    step: Vec<StepFile>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Branches {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StepFile {
    name: String,
    run: String,
    needs: Option<Vec<String>>,
    heavy: Option<bool>,
    #[serde(default)]
    secrets: Vec<String>,
    #[serde(default)]
    keep: Vec<String>,
    timeout: Option<String>,
    #[serde(default)]
    approve: bool,
    #[serde(default)]
    optional: bool,
    #[serde(default)]
    fast: bool,
    reuse: Option<bool>,
    on: Option<Platform>,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    paths_ignore: Vec<String>,
}

/// Which files concern a pipeline or step: those `paths` match (empty: any) and no `paths_ignore` glob does.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paths {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths_ignore: Vec<String>,
}

impl Paths {
    /// No filter: every file concerns it.
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty() && self.paths_ignore.is_empty()
    }
    /// File `path` concerns it.
    pub fn wants(&self, path: &str) -> bool {
        let hit = |g: &String| crate::config::glob(g.as_bytes(), path.as_bytes());
        (self.paths.is_empty() || self.paths.iter().any(hit)) && !self.paths_ignore.iter().any(hit)
    }
}

fn yes() -> bool {
    true
}

/// One step as a run keeps it: command, needs, heavy, secrets, kept globs, timeout (seconds) and approve.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub name: String,
    pub run: String,
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default = "yes")]
    pub heavy: bool,
    #[serde(default)]
    pub secrets: Vec<String>,
    #[serde(default)]
    pub keep: Vec<String>,
    #[serde(default)]
    pub timeout: Option<u64>,
    #[serde(default)]
    pub approve: bool,
    /// No host with its `needs`: skipped, not waited for; failed: the run goes on (a release ships without it).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
    /// Fast: in the tier a review waits for; else the full tier.
    #[serde(default)]
    pub tier: Tier,
    /// False: never answered from a result row (a step with secrets or approve never is).
    #[serde(default = "yes")]
    pub reuse: bool,
    /// A gatekeeper gate: drover passes it the merge base, and the base is in its result's key.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scoped: bool,
    /// The runners tag it runs on; None: the main host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<Platform>,
    /// The tags tried after `on`'s, in order, when it has no free machine or cannot meet the tree's needs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub then_on: Vec<Platform>,
    /// Its `paths` filter: none of a trigger's changed files concerns it, it is skipped; its result is keyed by the files it concerns.
    #[serde(flatten)]
    pub filter: Paths,
}

/// Which tier a part is in: the fast one a review waits for, the PR one CI runs, or the daily sweep of the integration head.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Fast,
    #[default]
    #[serde(alias = "full")]
    Pr,
    Daily,
}

impl Step {
    /// Its part id: sha256 of its name and command.
    pub fn part(&self) -> String {
        crate::devices::sha256(format!("{}\n{}", self.name, self.run).as_bytes())
    }
    /// Every runners tag it may run on, in order; empty: the main host.
    pub fn tags(&self) -> Vec<Platform> {
        self.on.into_iter().chain(self.then_on.iter().copied()).collect()
    }
    /// Its tags as one place name (`macos, linux`); None: the main host.
    pub fn place(&self) -> Option<String> {
        let words: Vec<&str> = self.tags().into_iter().map(Platform::word).collect();
        (!words.is_empty()).then(|| words.join(", "))
    }
    pub(crate) fn reusable(&self) -> bool {
        self.reuse && self.secrets.is_empty() && !self.approve
    }
}

/// A pipeline: its triggers, `every` (seconds, with `schedule`), the `branch` filter (merge, tag; empty: any) and its steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub name: String,
    pub on: Vec<On>,
    pub every: Option<u64>,
    pub branch: Vec<String>,
    pub steps: Vec<Step>,
    /// Its file in the repo; None: the built-in `check`.
    pub file: Option<String>,
    /// None: every head runs.
    pub coalesce: Option<Coalesce>,
    /// A head, merge or tag none of whose changed files it concerns runs nothing (`skipped (paths)`).
    pub filter: Paths,
}

impl Spec {
    pub(crate) fn on_branch(&self, b: &str) -> bool {
        self.branch.is_empty() || self.branch.iter().any(|x| x == b)
    }
    /// It runs on `on`.
    pub fn has(&self, on: On) -> bool {
        self.on.contains(&on)
    }
    /// Its steps' id (sha256 of them as a run keeps them): equal ids run the same commands the same way.
    pub fn id(&self) -> String {
        let steps = serde_json::to_string(&self.steps).unwrap_or_default();
        crate::devices::sha256(format!("{}\n{steps}", self.name).as_bytes())
    }
}

/// A file that did not load: where, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invalid {
    pub file: String,
    pub line: usize,
    pub error: String,
}

/// A fleet's pipelines at its integration head (`at`), and the files that did not load.
#[derive(Debug, Clone, Default)]
pub struct Loaded {
    pub specs: BTreeMap<String, Spec>,
    pub invalid: Vec<Invalid>,
    pub at: String,
}

pub(crate) fn name_ok(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn secs(s: &str) -> Option<u64> {
    let (n, unit) = [('s', 1), ('m', 60), ('h', 3600)]
        .iter()
        .find_map(|(c, u)| s.strip_suffix(*c).map(|n| (n, *u)))?;
    n.parse::<u64>().ok().filter(|n| *n > 0)?.checked_mul(unit)
}

fn line_of(text: &str, needle: &str, nth: usize) -> usize {
    let hits = text.lines().enumerate().filter(|(_, l)| l.contains(needle));
    hits.map(|(i, _)| i + 1).nth(nth).unwrap_or(1)
}

fn every(file: &File, text: &str, bad: &impl Fn(usize, String) -> Invalid) -> Result<Option<u64>, Invalid> {
    let schedule = file.on.contains(&On::Schedule);
    match (&file.every, schedule) {
        (Some(e), true) => Ok(Some(crate::jobs::every_secs(e).ok_or_else(|| {
            bad(
                line_of(text, "every", 0),
                format!("every = {e:?}: a duration like \"12h\" or \"1d\""),
            )
        })?)),
        (None, true) => Err(bad(
            line_of(text, "on", 0),
            "a `schedule` pipeline needs `every`".into(),
        )),
        (Some(_), false) => Err(bad(line_of(text, "every", 0), "`every` is only for `schedule`".into())),
        (None, false) => Ok(None),
    }
}

fn branches(
    branch: Option<Branches>,
    on: &[On],
    text: &str,
    bad: &impl Fn(usize, String) -> Invalid,
) -> Result<Vec<String>, Invalid> {
    if branch.is_some() && !on.iter().any(|o| matches!(o, On::Merge | On::Tag)) {
        return Err(bad(
            line_of(text, "branch", 0),
            "`branch` filters only `merge` and `tag`".into(),
        ));
    }
    let branch = match branch {
        None => vec![],
        Some(Branches::One(b)) => vec![b],
        Some(Branches::Many(bs)) => bs,
    };
    if branch.iter().any(|b| b.trim().is_empty()) {
        return Err(bad(line_of(text, "branch", 0), "`branch` names an empty branch".into()));
    }
    Ok(branch)
}

fn valid(s: &StepFile, steps: &[Step], text: &str, bad: &impl Fn(usize, String) -> Invalid) -> Result<(), Invalid> {
    let at = |nth| line_of(text, &format!("\"{}\"", s.name), nth);
    if !name_ok(&s.name) {
        return Err(bad(
            at(0),
            format!("step `{}`: a step's name is a-z, 0-9 and -", s.name),
        ));
    }
    if steps.iter().any(|x| x.name == s.name) {
        return Err(bad(at(1), format!("step `{}` twice: a step's name is unique", s.name)));
    }
    if s.run.trim().is_empty() {
        return Err(bad(at(0), format!("step `{}`: `run` is empty", s.name)));
    }
    if let Some(n) = s.secrets.iter().find(|n| !crate::secret::name_ok(n)) {
        return Err(bad(
            line_of(text, n, 0),
            format!("secret `{n}`: a secret's name is A-Z, 0-9 and _"),
        ));
    }
    if s.keep
        .iter()
        .chain(s.needs.iter().flatten())
        .any(|x| x.trim().is_empty())
    {
        return Err(bad(
            at(0),
            format!("step `{}`: an empty `needs` or `keep` entry", s.name),
        ));
    }
    let mini = !s.secrets.is_empty() || s.approve;
    if mini && s.on.is_some() {
        return Err(bad(
            at(0),
            format!(
                "step `{}`: `on` sends it through runners, and a step with `secrets` or `approve` runs on the main host",
                s.name
            ),
        ));
    }
    if s.reuse == Some(true) && mini {
        return Err(bad(
            line_of(text, "reuse", 0),
            format!(
                "step `{}`: `reuse = true` beside `secrets` or `approve`: such a step is never reused",
                s.name
            ),
        ));
    }
    Ok(())
}

fn step(
    s: StepFile,
    steps: &[Step],
    text: &str,
    f: &Fleet,
    bad: &impl Fn(usize, String) -> Invalid,
) -> Result<Step, Invalid> {
    valid(&s, steps, text, bad)?;
    let mini = !s.secrets.is_empty() || s.approve;
    let (on, then_on) = match s.on {
        _ if mini => (None, vec![]),
        Some(t) => (Some(t), vec![]),
        None => match s.needs.as_deref() {
            Some(needs) => {
                let tags: Vec<Platform> = f.check_on.iter().copied().filter(|p| p.meets(needs)).collect();
                split(&tags)
            }
            None => split(&f.check_on),
        },
    };
    let timeout = match &s.timeout {
        Some(t) => Some(secs(t).ok_or_else(|| {
            bad(
                line_of(text, t, 0),
                format!("timeout = {t:?}: a duration like \"90s\", \"60m\" or \"2h\""),
            )
        })?),
        None => None,
    };
    Ok(Step {
        needs: s.needs.unwrap_or_else(|| f.needs.clone()),
        heavy: s.heavy.unwrap_or(true),
        name: s.name,
        run: s.run,
        secrets: s.secrets,
        keep: s.keep,
        timeout,
        approve: s.approve,
        optional: s.optional,
        tier: if s.fast { Tier::Fast } else { Tier::Pr },
        reuse: s.reuse.unwrap_or(true),
        scoped: false,
        on,
        then_on,
        filter: paths(s.paths, s.paths_ignore, text, bad)?,
    })
}

fn bad_glob(g: &str) -> Option<&'static str> {
    if g.trim().is_empty() {
        return Some("is empty");
    }
    if g.starts_with('/') || g.starts_with("./") || g.split('/').any(|s| s == "..") {
        return Some("is not relative to the repo's root");
    }
    g.contains(['[', ']', '{', '}', '\\', '!'])
        .then_some("uses a pattern only `*`, `**` and `?` stand for")
}

fn paths(
    paths: Vec<String>,
    paths_ignore: Vec<String>,
    text: &str,
    bad: &impl Fn(usize, String) -> Invalid,
) -> Result<Paths, Invalid> {
    for g in paths.iter().chain(&paths_ignore) {
        if let Some(why) = bad_glob(g) {
            return Err(bad(
                line_of(text, &format!("\"{g}\""), 0),
                format!("path glob {g:?} {why}"),
            ));
        }
    }
    Ok(Paths { paths, paths_ignore })
}

/// A tag list as a step's `on` and `then_on`.
pub fn split(tags: &[Platform]) -> (Option<Platform>, Vec<Platform>) {
    match tags.split_first() {
        Some((first, rest)) => (Some(*first), rest.to_vec()),
        None => (None, vec![]),
    }
}

/// Pipeline `name`'s file `path` (`text`) for fleet `f` (a step's `needs` default to the fleet's).
pub fn parse(name: &str, path: &str, text: &str, f: &Fleet) -> Result<Spec, Invalid> {
    let bad = |line: usize, error: String| Invalid {
        file: path.into(),
        line,
        error,
    };
    if !name_ok(name) {
        return Err(bad(1, format!("`{name}`: a pipeline's name is a-z, 0-9 and -")));
    }
    let file: File = toml::from_str(text).map_err(|e| {
        let at = e
            .span()
            .map_or(1, |s| text.get(..s.start).unwrap_or_default().matches('\n').count() + 1);
        bad(at, e.message().to_string())
    })?;
    if file.on.is_empty() {
        return Err(bad(line_of(text, "on", 0), "`on` names no trigger".into()));
    }
    let every = every(&file, text, &bad)?;
    let branch = branches(file.branch, &file.on, text, &bad)?;
    let filter = paths(file.paths, file.paths_ignore, text, &bad)?;
    if name == CHECK && !filter.is_empty() {
        return Err(bad(
            line_of(text, "paths", 0),
            "`check` is a PR's CI and runs at every head: put `paths` on its steps".into(),
        ));
    }
    if file.step.is_empty() {
        return Err(bad(1, "no [[step]]".into()));
    }
    let mut steps: Vec<Step> = vec![];
    for s in file.step {
        let step = step(s, &steps, text, f, &bad)?;
        steps.push(step);
    }
    if let crate::config::RunsOn::Runners(tag) = f.runs_on(name) {
        for s in steps.iter_mut().filter(|s| s.secrets.is_empty() && !s.approve) {
            (s.on, s.then_on) = (Some(tag), vec![]);
        }
    }
    if file.on.contains(&On::Head) {
        if let Some(s) = steps.iter().find(|s| !s.secrets.is_empty()) {
            return Err(bad(
                line_of(text, "secrets", 0),
                format!(
                    "step `{}`: no `secrets` on a pipeline `on` head: a head run runs the PR's own code",
                    s.name
                ),
            ));
        }
    }
    Ok(Spec {
        name: name.into(),
        on: file.on,
        every,
        branch,
        steps,
        file: Some(path.into()),
        coalesce: file.coalesce,
        filter,
    })
}

/// Fleet `f`'s pipelines at its integration head in `home`, the built-in `check` when it has none, and invalid files.
pub fn load(r: &dyn Runner, f: &Fleet, home: &Path) -> Loaded {
    let branch = format!("refs/heads/{}", f.integration);
    let at = git::resolve(r, home, &branch).ok().map(git::Oid::into_string);
    let mut l = Loaded {
        at: at.clone().unwrap_or_default(),
        ..Loaded::default()
    };
    let listed = at
        .as_deref()
        .and_then(|at| git::list_files(r, home, at, &format!("{DIR}/")).ok());
    let mut seen_check = false;
    for path in listed
        .unwrap_or_default()
        .iter()
        .filter(|p| Path::new(p).extension().is_some_and(|x| x == "toml"))
    {
        let name = path.trim_start_matches(&format!("{DIR}/")).trim_end_matches(".toml");
        seen_check |= name == CHECK;
        if !super::release::loads(f, name) {
            continue;
        }
        let text = git::show_file(r, home, &l.at, path).unwrap_or_default();
        match parse(name, path, &text, f) {
            Ok(s) => {
                l.specs.insert(name.into(), s);
            }
            Err(e) => l.invalid.push(e),
        }
    }
    if !seen_check {
        l.specs.insert(CHECK.into(), super::plan::check(f));
    }
    l
}

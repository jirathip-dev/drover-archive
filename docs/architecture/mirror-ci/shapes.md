# Shapes

## The host, from the mirror's URL

```rust
pub enum Host { Gitlab, Azure, Github }

pub struct Project { pub host: Host, pub path: String }

pub fn project(url: &str) -> Option<Project>;
```

| URL | `path` |
|---|---|
| `git@gitlab.com:group/sub/repo.git`, `https://gitlab.com/group/sub/repo` | `group/sub/repo` |
| `git@ssh.dev.azure.com:v3/org/project/repo`, `https://dev.azure.com/org/project/_git/repo`, `https://org.visualstudio.com/project/_git/repo` | `org/project/repo` |
| `git@github.com:owner/repo.git`, `https://github.com/owner/repo` | `owner/repo` |
| anything else | `None`: not watched |

## What an adapter answers

```rust
pub enum Trigger { Push, Schedule }

pub enum RunEnd { Running, Green, Red, Cancelled }

pub struct Run {
    pub id: String,
    pub branch: String,
    pub sha: Oid,
    pub trigger: Trigger,
    pub end: RunEnd,
    pub url: String,
}

pub enum JobEnd { Running, Green, Skipped, Red, Cancelled }

pub struct Job {
    pub id: String,
    pub run: String,
    pub name: String,
    pub attempt: u32,
    pub end: JobEnd,
    pub url: String,
    pub rerun_id: String,
}

pub enum Cause {
    Code { step: Option<String>, first_error: String, tail: String },
    Infra(String),
}

pub trait Adapter {
    fn runs(&self, c: &Call, branch: &str, t: Trigger, limit: u32) -> Result<Vec<Run>>;
    fn jobs(&self, c: &Call, run: &Run) -> Result<Vec<Job>>;
    fn cause(&self, c: &Call, job: &Job) -> Result<Cause>;
    fn rerun(&self, c: &Call, job: &Job) -> Result<()>;
}
```

- `Trigger::Push` is every run that no schedule started (a push, a tag, a manual or API start).
- `Job::name` is the name the issue title carries. `rerun_id` is what the host retries: the job on GitLab and
  GitHub, the job's stage on Azure DevOps, which retries by stage.
- `cause` reads the job's log once. An adapter answers `Infra` from the host's own facts (table below); when the
  host says only "failed", `ci::cause::classify(log)` decides: the shared pattern table, one for all hosts.
- `tail` is the last 60 lines; `first_error` is the first line `classify` marks as an error, else the tail's
  last line.

| Host | Runs | Jobs | Infra, by the host's own word |
|---|---|---|---|
| GitLab | project pipelines by `ref`, `source` | pipeline jobs | `failure_reason` other than `script_failure`: runner system failure, stuck or timeout before start, scheduler or API failure |
| Azure DevOps | builds by `branchName`, `reason` | the build's timeline records of type `Job` (their `Stage`, their failed `Task` is the step) | result `canceled` or `abandoned`; an agent-lost or no-agent issue on the record |
| GitHub Actions | `forge::for_repo(<owner/repo>)`'s run list | the run's jobs and steps | conclusion `cancelled`, `timed_out` with no step started, `startup_failure` |

The shared table in `ci::cause` names what any host's log can show: a registry or network error before the first
build line (`503`, `TLS handshake timeout`, `connection reset`, `toomanyrequests`), a lost runner, a job that
ended with no step run.

## The call

```rust
pub struct Call<'a> { r: &'a dyn Runner, host: Host, project: Project, token: Option<String>, wait: Duration }

impl Call<'_> {
    pub fn get(&self, path: &str) -> Result<Value>;
    pub fn text(&self, path: &str) -> Result<String>;
    pub fn send(&self, method: &str, path: &str, body: &Value) -> Result<Value>;
}
```

| Host | Program | Token, when the mirror has an https `key` |
|---|---|---|
| GitLab | `glab api <path>` | `GITLAB_TOKEN` |
| Azure DevOps | `az rest --resource <devops> --url <url>` | `AZURE_DEVOPS_EXT_PAT` |
| GitHub | the existing `forge::gh` calls | `GH_TOKEN` |

With no `key`, or an ssh `key`, the program's own login on the main host is used: the rule a mirror push follows
today. The token reaches the program through the runner's environment the way `forge::git` passes its
credentials; never in argv, never logged. `wait` is `[limits] mirror_call_secs`.

## A watch: settings, not code

```rust
pub struct Watch {
    pub name: &'static str,
    pub trigger: Trigger,
    pub branches: fn(&Fleet) -> Vec<String>,
    pub key: Key,
    pub rerun_first: bool,
    pub file_at: u32,
    pub holds_starts: bool,
}

pub enum Key { Job, Watch }
```

| | `release` (#2850) | `nightly` (#2785) |
|---|---|---|
| `trigger` | `Push` | `Schedule` |
| `branches` | `staging`, `main` (those the mirror has) | the integration branch |
| `key` | `Job`: one issue per fleet, mirror and job | `Watch`: one issue per fleet and mirror |
| `rerun_first` | yes | no (the next night is the second strike) |
| `file_at` | 1 confirmed red | 2 reds in a row of the same job; the first is a desk line only |
| `holds_starts` | no | yes: feeds `sweep-red` after the first green baseline |
| title | `release: <fleet> <job> red at <sha7>` | `nightly: <fleet> red at <sha7>` |
| applies to | every fleet with a watched mirror | those with `local_nightly = false` |

## The episode

```rust
pub struct EpisodeKey { pub fleet: String, pub watch: String, pub mirror: String, pub job: String }

pub enum Episode {
    Green { at: BTreeMap<String, Oid> },
    Rerun { branch: String, run: String, attempt: u32, infra_tries: u32 },
    Red { issue: Option<u64>, reds: BTreeMap<String, Oid>, since: u64, strikes: u32, refixes: u32 },
    Landed { issue: u64, fix: Oid, reds: BTreeMap<String, Oid>, since: u64, refixes: u32 },
}
```

`Episodes::read(events, …)` folds the events below; nothing else is stored. `at` is the last green sha per branch
(the base of "PRs since the last green run"). `reds` is the branches still red; the episode ends when it is empty.
`Red { issue: None }` is the nightly watch's first strike.

## Effects

```rust
pub enum Effect {
    Seen(Run, BTreeMap<String, JobEnd>),
    Rerun(Job, Cause),
    Flake(Job),
    File(EpisodeKey, Job, Cause),
    Add(u64, Job, Cause),
    Refix(u64, Job, Cause),
    Close(u64, Run),
    Say(String),
    Down(Job, String),
    Up(Job),
    Long(EpisodeKey, u64),
}
```

Each is applied, then logged; one whose event is in the log is not applied again.

## Events

Every one carries `watch`, `mirror`, `branch`, `run`, `sha`, `url`; all but `watch-run` carry `job`.

| Kind | When | Extra | Flags |
|---|---|---|---|
| `watch-run` | a run ended, once per run | `jobs: {name: "green" \| "red" \| "infra" \| "skipped"}` | passive |
| `watch-rerun` | a job was rerun | `attempt`, `cause: "code" \| "infra"`, `why` | passive |
| `watch-flake` | red, then green on the rerun | `attempt` | passive |
| `watch-red` | a confirmed red | `issue` (filed or added to), `first: bool`, `step`, `error`, `since_green` | on the issue |
| `watch-refix` | red at a sha that holds the merged fix | `issue`, `fix` | on the issue; a `back` kind in `events::fold`, like `land-fix` |
| `watch-green` | the episode ended; the issue is closed | `issue`, `after_secs` | on the issue |
| `watch-down` / `watch-up` | infra reruns used up; the job ran again | `tries`, `why` | alert, once per episode |
| `watch-red-long` | red past `base_red_hours` | `issue`, `since`, `branches` | push, owner card, once per episode |

`watch-run` is the only event a quiet poll writes, and only when a run ended since the last poll.

## Limits

| Key | Default | What |
|---|---|---|
| `mirror_ci_poll_secs` (new) | 300 | how often a fleet's mirrors' CI is read; `0`: off |
| `mirror_call_secs` | 120 | one CI call |
| `check_infra_tries` | 3 | infra reruns of one run before `watch-down` |
| `base_red_hours` | 4 | a confirmed red this long is the `watch-red-long` card; `0`: off |
| `sweep_red_max` | 3 | nightly only: red nights before `sweep-red` holds starts |

No new `[fleet]` or `[[mirror]]` key.

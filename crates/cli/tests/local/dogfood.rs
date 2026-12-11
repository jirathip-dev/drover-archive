use crate::common::*;
use drover::events::{read, Event};
use drover::runner::{Out, Runner};
use serde_json::{json, Value};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

fn exec(p: &Path) {
    let mut m = std::fs::metadata(p).unwrap().permissions();
    m.set_mode(0o755);
    std::fs::set_permissions(p, m).unwrap();
}

const FLEET: &str = "drover-local";
const ISSUE: &str = "2300";

const TOOLS: [&str; 53] = [
    "sh", "bash", "env", "cat", "mkdir", "rm", "rmdir", "ls", "cp", "mv", "ln", "sed", "grep", "tail", "head", "kill",
    "sleep", "dirname", "basename", "mktemp", "tr", "cut", "wc", "date", "uname", "test", "ps", "nohup", "shasum",
    "chmod", "touch", "find", "xargs", "sort", "uniq", "awk", "true", "false", "printf", "echo", "id", "hostname",
    "tar", "gzip", "sysctl", "vm_stat", "df", "pwd", "readlink", "stat", "expr", "tee", "base64",
];

fn which(prog: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .chain(["/usr/sbin".into(), "/sbin".into(), "/bin".into(), "/usr/bin".into()])
        .map(|d| d.join(prog))
        .find(|p| p.is_file())
}

fn bin(d: &Path) -> PathBuf {
    let b = d.join("bin");
    std::fs::create_dir_all(&b).unwrap();
    let git = which("git").unwrap();
    std::os::unix::fs::symlink(&git, b.join("git")).unwrap();
    for t in TOOLS {
        if let Some(p) = which(t) {
            std::os::unix::fs::symlink(p, b.join(t)).unwrap();
        }
    }
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_drover"), b.join("drover")).unwrap();
    assert!(!b.join("gh").exists());
    b
}

struct World {
    d: PathBuf,
    c: drover::Ctx,
    path: String,
    forge: PathBuf,
    gitlab: PathBuf,
    trip: PathBuf,
}

impl World {
    fn env(&self, cmd: &mut Command) {
        cmd.env_clear()
            .env("PATH", &self.path)
            .env("HOME", self.d.join("home"))
            .env("TMPDIR", std::env::temp_dir())
            .env("FLEET_CONFIG", &self.c.config)
            .env("FLEET_STATE", &self.c.state)
            .env("FLEET_WORKTREES", &self.c.worktrees)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t");
        if let Some(cfg) = std::env::var_os("GIT_CONFIG_GLOBAL") {
            cmd.env("GIT_CONFIG_GLOBAL", cfg);
        }
        if let Some(profile) = std::env::var_os("LLVM_PROFILE_FILE") {
            cmd.env("LLVM_PROFILE_FILE", profile);
        }
    }
    fn trip(&self, what: &str) {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.trip)
            .unwrap();
        writeln!(f, "{what}").unwrap();
    }
    fn tripped(&self) -> String {
        std::fs::read_to_string(&self.trip).unwrap_or_default()
    }
    fn now(&self) -> drover::Ctx {
        let mut c = self.c.clone();
        c.now = drover::clock::wall();
        c
    }
}

struct Dog<'a> {
    w: &'a World,
    fake: &'a Fake,
    kids: Mutex<Vec<(Vec<String>, Child)>>,
    detached: Mutex<Vec<Vec<String>>>,
    logs: Mutex<Vec<PathBuf>>,
}

impl<'a> Dog<'a> {
    fn new(w: &'a World, fake: &'a Fake) -> Self {
        Dog {
            w,
            fake,
            kids: Mutex::default(),
            detached: Mutex::default(),
            logs: Mutex::default(),
        }
    }
    fn settle(&self) -> Vec<(Vec<String>, i32)> {
        let kids: Vec<_> = self.kids.lock().unwrap().drain(..).collect();
        kids.into_iter()
            .map(|(a, mut k)| (a, k.wait().unwrap().code().unwrap_or(-1)))
            .collect()
    }
    fn starts(&self) -> Vec<Vec<String>> {
        let d = self.detached.lock().unwrap();
        d.iter().filter(|a| a[..2] != ["mirror", "step"]).cloned().collect()
    }
    fn gh(&self, prog: &str, args: &[String]) {
        let line = format!("{prog} {}", args.join(" "));
        let word = |a: &String| a == "gh" || a.contains("'gh'") || a.starts_with("gh ");
        if prog == "gh" || args.iter().any(word) {
            self.w.trip(&format!("runner: {line}"));
            panic!("a gh call on a local fleet: {line}");
        }
    }
}

impl Runner for Dog<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.run_in(prog, args, "")
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        self.gh(prog, args);
        let git = prog == "git" || prog == "env" && args.iter().any(|a| a == "git");
        if !git {
            return self.fake.run_in(prog, args, input);
        }
        self.fake.calls.borrow_mut().push(format!("{prog} {}", args.join(" ")));
        let mut c = Command::new(self.w.d.join("bin").join(prog));
        self.w.env(&mut c);
        piped(c.args(args), input)
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, _limit: Duration) -> anyhow::Result<Out> {
        self.run_in(prog, args, input)
    }
    fn detach(&self, exe: &str, args: &[String], log: &Path) -> anyhow::Result<u32> {
        self.gh(exe, args);
        assert_eq!(exe, self.w.c.exe, "drive detaches the drover under test");
        self.fake
            .calls
            .borrow_mut()
            .push(format!("detach {exe} {}", args.join(" ")));
        self.detached.lock().unwrap().push(args.to_vec());
        self.logs.lock().unwrap().push(log.to_path_buf());
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        let out = std::fs::OpenOptions::new().create(true).append(true).open(log)?;
        let mut c = Command::new(exe);
        self.w.env(&mut c);
        let k = c
            .args(args)
            .current_dir(&self.w.d)
            .stdin(Stdio::null())
            .stdout(out.try_clone()?)
            .stderr(out)
            .spawn()?;
        let pid = k.id();
        self.kids.lock().unwrap().push((args.to_vec(), k));
        Ok(pid)
    }
    fn sleep(&self, secs: u64) {
        self.fake.sleep(secs);
    }
}

fn config(local: &Path, forge: &Path, gitlab: &Path) -> String {
    let limits = &CONFIG[CONFIG.find("[limits]").unwrap()..];
    format!(
        "# fleet config (dogfood)\n[fleet.{FLEET}]\nrepo = \"guyjrt/drover\"\nlocal = \"{local}\"\nmerge_label = \"off\"\n\
         integration = \"staging\"\ntracker = \"local\"\nforge = \"local\"\nforge_path = \"{forge}\"\n\
         issue_start = 2300\nrequired_checks = [\"gates\"]\n\n\
         [[fleet.{FLEET}.mirror]]\nname = \"gitlab\"\nurl = \"file://{gitlab}\"\n\n\
         [fleet.{FLEET}.role.impl]\nharness = \"claude\"\nprofile = \"fleet-impl\"\nmodel = \"opus\"\n\n\
         [fleet.{FLEET}.role.rev]\nharness = \"claude\"\nprofile = \"fleet-rev\"\n\n{limits}",
        local = local.display(),
        forge = forge.display(),
        gitlab = gitlab.display(),
    )
}

fn gate(trip: &Path) -> String {
    format!(
        "#!/bin/sh\nif command -v gh >/dev/null 2>&1; then echo \"gate: gh on PATH\" >> '{}'; fi\n\
         if [ \"$1\" = list ]; then echo '{{\"jobs\": [{{\"gates\": [{{\"gate\": {{\"id\": \"dog/red\", \"budget\": 60}}, \"decision\": \"run\"}}]}}]}}'; exit 0; fi\necho \"gate $* in $(pwd)\"\nif [ -e RED ]; then echo 'RED is here'; exit 1; fi\necho green\nexit 0\n",
        trip.display()
    )
}

fn world() -> World {
    let d = tmpdir("dogfood");
    let bin = bin(&d);
    let trip = d.join("trip.log");
    let (seed, local, forge, gitlab) = (
        d.join("seed"),
        d.join("drover"),
        d.join("forge/drover.git"),
        d.join("gitlab.git"),
    );
    std::fs::create_dir_all(seed.join(".gatekeeper")).unwrap();
    g(&seed, &["init", "-q"]);
    std::fs::write(seed.join("README.md"), "drover\n").unwrap();
    std::fs::write(seed.join(".gitignore"), "target*/\n").unwrap();
    std::fs::write(seed.join("meter.txt"), "one\n").unwrap();
    std::fs::write(seed.join(".gatekeeper/run"), gate(&trip)).unwrap();
    exec(&seed.join(".gatekeeper/run"));
    g(&seed, &["add", "."]);
    g(&seed, &["commit", "-qm", "init"]);
    g(&seed, &["branch", "main"]);
    g(&d, &["clone", "-q", &seed.to_string_lossy(), &local.to_string_lossy()]);
    g(&local, &["branch", "main", "origin/main"]);
    std::fs::create_dir_all(&gitlab).unwrap();
    g(&gitlab, &["init", "-q", "--bare"]);
    std::fs::create_dir_all(d.join("home")).unwrap();
    let mut c = ctx(&d.join("drover"), &config(&local, &forge, &gitlab));
    c.exe = bin.join("drover").to_string_lossy().into_owned();
    World {
        path: bin.to_string_lossy().into_owned(),
        d,
        c,
        forge,
        gitlab,
        trip,
    }
}

fn file(w: &World, name: &str, text: &str) -> String {
    std::fs::create_dir_all(&w.c.worktrees).unwrap();
    let p = w.c.worktrees.join(name);
    std::fs::write(&p, text).unwrap();
    p.to_string_lossy().into_owned()
}

fn events(w: &World) -> Vec<Event> {
    read(&w.c.state)
        .unwrap()
        .iter()
        .filter(|e| e.fleet == FLEET)
        .cloned()
        .collect()
}

fn kinds(w: &World, kind: &str) -> Vec<Event> {
    events(w).into_iter().filter(|e| e.kind == kind).collect()
}

fn spawns(w: &World, role: &str) -> Vec<Event> {
    kinds(w, "spawn")
        .into_iter()
        .filter(|e| e.str("role") == Some(role))
        .collect()
}

fn pass(w: &World, r: &Dog) -> String {
    let (code, out) = passes(&w.now(), r);
    let ran = r.settle();
    eprintln!("--- pass (exit {code}) ---\n{out}--- runs: {ran:?}");
    for (a, _) in &ran {
        assert!(
            a[..2] == ["forge", "check"] || a[..2] == ["pipeline", "run"] || a[..2] == ["mirror", "step"],
            "drive detaches only pipeline runs and the mirror step: {a:?}"
        );
    }
    out
}

fn lane(w: &World, lane: &str, wt: &Path, script: &str) -> String {
    let mut c = Command::new(w.d.join("bin/sh"));
    w.env(&mut c);
    let pre = format!(
        "if command -v gh >/dev/null 2>&1; then echo \"lane: gh on PATH\" >> '{}'; fi\nset -e\n",
        w.trip.display()
    );
    let o = c
        .args(["-c", &format!("{pre}{script}")])
        .current_dir(wt)
        .env("DROVER_LANE", lane)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(w.d.join("lanes.log"))
        .unwrap();
    writeln!(f, "--- lane {lane}\n{text}").unwrap();
    eprintln!("--- lane {lane} ---\n{text}");
    assert!(o.status.success(), "lane {lane}: {script}\n{text}");
    text
}

fn gh_word(l: &str) -> bool {
    l.match_indices("gh").any(|(i, _)| {
        let before = l[..i].chars().next_back();
        let word = before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' || c == '/');
        !word && matches!(l[i + 2..].chars().next(), Some(' ' | ':'))
    })
}

fn worktree(e: &Event) -> PathBuf {
    PathBuf::from(e.str("worktree").unwrap())
}

fn round(w: &World, wt: &Path, change: (&str, &str), open: bool) -> String {
    rounds(w, wt, change, open, true).0
}

fn rounds(w: &World, wt: &Path, (change, msg): (&str, &str), open: bool, done: bool) -> (String, String) {
    let verb = if open {
        "open drover-local 2300 --title 'Meter it'"
    } else {
        "edit drover-local 2300"
    };
    let end = if done {
        "drover turn done"
    } else {
        "if drover turn done; then echo 'turn done passed'; exit 9; fi"
    };
    let script = format!(
        "{change}\ngit add -A\ngit commit -qm '{msg}'\ngit push -q origin HEAD\nh=$(git rev-parse HEAD)\n\
         printf 'Closes #2300\\n\\n## For humans\\n\\n- the meter counts two\\n\\n## AC check\\n\\n- meter.txt counts two: meter.txt:2\\n\\n## Evidence (head %s)\\n' \"$h\" > ../pr-2300.md\n\
         drover pr {verb} --body-file ../pr-2300.md\n{end}\n"
    );
    let out = lane(w, &format!("{FLEET}:{ISSUE}:impl"), wt, &script);
    (g(wt, &["rev-parse", "HEAD"]), out)
}

fn review(w: &World, sp: &Event, verdict: &str) {
    let wt = worktree(sp);
    let body = match verdict {
        "FAIL" => {
            "FAIL\\n\\n- blocking [ac] meter.txt:2: the total line the AC asks for is missing\\n  Proof: spec\\n  \
             > - meter.txt counts two\\n"
        }
        _ => "PASS\\n\\nCould not verify: nothing beyond the AC.\\n",
    };
    let script = format!(
        "h=$(git rev-parse HEAD)\nprintf '{body}\\nReviewed head: %s\\nTests checked against anti-patterns: yes\\n' \"$h\" > verdict.md\n"
    );
    lane(w, &format!("{FLEET}:{ISSUE}:rev"), &wt, &script);
}

fn until(w: &World, r: &Dog, what: &str, done: impl Fn(&World) -> bool) -> String {
    let mut out = String::new();
    for _ in 0..6 {
        out += &pass(w, r);
        if done(w) {
            return out;
        }
    }
    let ev: Vec<String> = events(w)
        .iter()
        .filter(|e| !e.kind.starts_with("drive-pass"))
        .map(|e| format!("{} {:?}", e.kind, e.data))
        .collect();
    panic!("no {what} after 6 passes:\n{out}\n{ev:#?}");
}

fn idle(sh: &FakeShed, name: &str) {
    sh.set(name, |t| t["reported"] = json!({"state": "idle"}));
}

fn check_of(w: &World, head: &str) -> Option<String> {
    drover::forge::checks::get(&w.c, FLEET, head).unwrap().map(|c| c.state)
}

fn verdicts(w: &World) -> Vec<(String, String)> {
    let v = kinds(w, "verdict");
    v.iter()
        .map(|e| (e.str("verdict").unwrap().into(), e.str("sha").unwrap().into()))
        .collect()
}

fn says(w: &World, r: &Dog, args: &[&str]) -> String {
    let (code, out) = run(&w.now(), r, args);
    assert_eq!(code, 0, "{args:?}: {out}");
    out
}

#[test]
fn a_local_fleet_takes_one_issue_from_queued_to_merged_with_no_gh() {
    assert!(gh_word("gh pr view 12") && gh_word("sh: gh: not found") && !gh_word("never run `gh`") && !gh_word("high"));
    let w = world();
    let fake = Fake::default().reply("which shed", "/opt/shed/bin/shed\n");
    let r = Dog::new(&w, &fake);
    let sh = FakeShed::attached(&w.c);
    says(&w, &r, &["profiles", "sync"]);
    says(&w, &r, &["forge", "init", FLEET]);
    assert_eq!(g(&w.forge, &["rev-parse", "--is-bare-repository"]), "true");
    let base = g(&w.forge, &["rev-parse", "staging"]);

    let spec = file(
        &w,
        "spec.md",
        "Meter every send.\n\n## Acceptance criteria\n- meter.txt counts two\n",
    );
    let out = says(
        &w,
        &r,
        &["issue", "new", FLEET, "--title", "Meter it", "--body-file", &spec],
    );
    assert_eq!(out, "drover-local#2300 drover://drover-local/issues/2300\n");
    says(&w, &r, &["queue", FLEET, "add", ISSUE]);

    until(&w, &r, "impl spawn", |w| spawns(w, "impl").len() == 1);
    let imp = spawns(&w, "impl");
    let (name, wt) = (imp[0].str("agent").unwrap().to_string(), worktree(&imp[0]));
    let brief = std::fs::read_to_string(wt.join(".brief.md")).unwrap();
    assert!(
        brief.contains("`drover pr open drover-local 2300 --title <title> --body-file <file>`"),
        "{brief}"
    );
    assert!(!brief.contains("gh pr") && !brief.contains("gh issue"), "{brief}");

    let change = ("printf 'one\\ntwo\\n' > meter.txt", "meter: count two");
    let (leaked, said) = rounds(&w, &wt, change, true, false);
    assert!(said.contains("REFUSED DONE_CHECK: "), "{said}");
    assert!(said.contains(&format!("`.brief.md` (commit {leaked:.7})")), "{said}");
    let fix = said
        .split("`git rm --cached ")
        .nth(1)
        .and_then(|t| t.split('`').next())
        .unwrap();
    let paths: Vec<&str> = fix.split_whitespace().collect();
    assert!(paths == [".brief.md"], "{said}");
    let refused = kinds(&w, "done-refused");
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].str("sha"), Some(leaked.as_str()));
    assert!(kinds(&w, "turn-end").is_empty(), "a refused done ends no turn");

    let excludes: String = paths
        .iter()
        .map(|p| format!("echo '{p}' >> \"$(git rev-parse --git-path info/exclude)\"\n"))
        .collect();
    let drop = format!("git rm -q --cached {fix}\n{excludes}");
    let first = round(&w, &wt, (&drop, "drop the lane files"), false);
    assert_eq!(g(&w.forge, &["rev-parse", "refs/heads/issue-2300"]), first);
    let pr_tree = g(&w.forge, &["ls-tree", "-r", "--name-only", &first]);
    assert!(!paths.iter().any(|p| pr_tree.lines().any(|l| l == *p)), "{pr_tree}");
    assert!(wt.join(".brief.md").exists(), "the lane keeps its own copy");
    idle(&sh, &name);

    until(&w, &r, "gates at the first head", |w| {
        check_of(w, &first).as_deref() == Some("success")
    });
    let pr = says(&w, &r, &["pr", FLEET, ISSUE]);
    assert!(
        pr.contains(&format!("head {first:.7}")) && pr.contains("ci green (1 checks)"),
        "{pr}"
    );
    assert!(pr.contains(&format!("check gates success at {first:.7}")), "{pr}");

    until(&w, &r, "rev spawn", |w| spawns(w, "rev").len() == 1);
    let rev = spawns(&w, "rev");
    review(&w, &rev[0], "FAIL");
    idle(&sh, rev[0].str("agent").unwrap());
    let sent = sh.sent(&name).len();
    until(&w, &r, "a fix round", |_| sh.sent(&name).len() > sent);
    assert_eq!(verdicts(&w), [("FAIL".to_string(), first.clone())]);
    let fix = sh.sent(&name).last().cloned().unwrap();
    assert!(!fix.contains("gh pr") && !fix.contains("gh issue"), "{fix}");

    let red = round(
        &w,
        &wt,
        ("echo 'total 2' >> meter.txt\necho red > RED", "meter: add a total line"),
        false,
    );
    idle(&sh, &name);
    let sent = sh.sent(&name).len();
    until(&w, &r, "a red gate and its fix round", |w| {
        check_of(w, &red).as_deref() == Some("failure") && sh.sent(&name).len() > sent
    });
    let ci_fix = sh.sent(&name).last().cloned().unwrap();
    assert!(ci_fix.contains("CI is red"), "{ci_fix}");
    assert!(!ci_fix.contains("gh run") && !ci_fix.contains("gh pr"), "{ci_fix}");

    let last = round(&w, &wt, ("rm RED", "meter: drop RED"), false);
    idle(&sh, &name);
    until(&w, &r, "the second rev", |w| spawns(w, "rev").len() == 2);
    assert_eq!(check_of(&w, &last).as_deref(), Some("success"));
    let rev = spawns(&w, "rev");
    review(&w, &rev[1], "PASS");
    idle(&sh, rev[1].str("agent").unwrap());
    until(&w, &r, "the merge", |w| !kinds(w, "merged").is_empty());
    let v = |a: &str, b: &str| (a.to_string(), b.to_string());
    assert_eq!(
        verdicts(&w),
        [v("FAIL", &first), v("FAIL", &red), v("PASS", &last)],
        "rev FAIL, the red gate's FAIL (ci-red), rev PASS"
    );

    let tip = g(&w.forge, &["rev-parse", "staging"]);
    assert_eq!(g(&w.forge, &["rev-parse", "staging^"]), base, "one squash commit");
    assert_eq!(g(&w.forge, &["show", "staging:meter.txt"]), "one\ntwo\ntotal 2");
    let tree = g(&w.forge, &["ls-tree", "-r", "--name-only", "staging"]);
    assert_eq!(
        tree.lines().collect::<Vec<_>>(),
        [".gatekeeper/run", ".gitignore", "README.md", "meter.txt"],
        "the work and nothing of the lane's own"
    );
    let merged = kinds(&w, "merged");
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].str("merge_sha"), Some(tip.as_str()));

    let tracker = drover::tracker::local::LocalTracker::new(&w.c, FLEET, 2300);
    assert_eq!(tracker.get(2300).unwrap().unwrap().state, "CLOSED");
    let comments = tracker.comments(2300).unwrap();
    assert_eq!(
        comments.len(),
        1,
        "{:?}",
        comments.iter().map(|c| &c.body).collect::<Vec<_>>()
    );
    assert!(comments[0].body.contains(&tip[..7]), "{}", comments[0].body);
    let q = says(&w, &r, &["queue", FLEET, "ls"]);
    assert!(!q.contains("2300"), "{q}");

    let cfg = drover::config::Config::load(&w.c.config).unwrap();
    let forge = drover::forge::local::LocalForge::new(&w.c, &r, cfg.fleet(FLEET).unwrap());
    let review_at = |sha: &str| -> Vec<String> {
        let all = forge.statuses(sha).unwrap();
        let rev = all.iter().filter(|s| s["context"] == "drover/review");
        rev.map(|s| s["state"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(review_at(&first), ["FAILURE"]);
    assert_eq!(review_at(&last), ["SUCCESS"]);

    assert_eq!(g(&w.gitlab, &["rev-parse", "staging"]), tip);

    for verb in [&["status"][..], &["board", FLEET]] {
        let out = says(&w, &r, verb);
        let line = out.lines().find(|l| l.contains("2300"));
        assert!(line.is_some_and(|l| l.contains("merged")), "{verb:?}: {out}");
    }
    let waits = says(&w, &r, &["waiting", FLEET]);
    assert!(!waits.contains("2300"), "{waits}");
    let waits: Value = serde_json::from_str(&says(&w, &r, &["waiting", FLEET, "--json"])).unwrap();
    assert!(!waits.to_string().contains("2300"), "{waits}");

    let ev = events(&w);
    let at = |pred: &dyn Fn(&Event) -> bool| ev.iter().position(pred).unwrap();
    let spawn_impl = at(&|e| e.kind == "spawn" && e.str("role") == Some("impl"));
    let turn = at(&|e| e.kind == "turn-end" && e.str("sha") == Some(first.as_str()));
    let fail = at(&|e| e.kind == "verdict" && e.str("verdict") == Some("FAIL"));
    let pass_v = at(&|e| e.kind == "verdict" && e.str("verdict") == Some("PASS"));
    let merge = at(&|e| e.kind == "merged");
    assert!(spawn_impl < turn && turn < fail && fail < pass_v && pass_v < merge);
    let done_at = |sha: &str| {
        drover::forge::checks::get(&w.c, FLEET, sha)
            .unwrap()
            .unwrap()
            .finished_at
            .unwrap()
    };
    assert!(ev[turn].ts <= done_at(&first) && done_at(&first) <= ev[fail].ts);
    assert!(done_at(&last) <= ev[pass_v].ts, "the last gate ran before the PASS");
    let runs = r.starts();
    let heads: Vec<&str> = runs.iter().map(|a| a.last().unwrap().as_str()).collect();
    assert_eq!(heads, [first.as_str(), red.as_str(), last.as_str()], "one run per head");

    let trees = g(&w.forge, &["worktree", "list", "--porcelain"]);
    let slots = trees.matches("/pipelines/cache/drover-local/slot-").count();
    assert_eq!(trees.matches("worktree ").count() - slots, 1, "{trees}");
    let (spawn_n, merge_n) = (kinds(&w, "spawn").len(), kinds(&w, "merged").len());
    pass(&w, &r);
    assert_eq!(kinds(&w, "spawn").len(), spawn_n);
    assert_eq!(kinds(&w, "merged").len(), merge_n);
    assert_eq!(r.starts().len(), runs.len());
    assert!(!fake.called("gh "), "{:?}", fake.calls.borrow());
    for p in sh.all("send") {
        let text = p["text"].as_str().unwrap_or_default();
        let gh: Vec<&str> = text.lines().filter(|l| gh_word(l)).collect();
        assert!(gh.is_empty(), "sent to {}: {gh:?}", p["name"]);
    }
    for sp in kinds(&w, "spawn") {
        let brief = std::fs::read_to_string(worktree(&sp).join(".brief.md")).unwrap_or_default();
        let gh: Vec<&str> = brief.lines().filter(|l| gh_word(l)).collect();
        assert!(gh.is_empty(), "{}'s brief: {gh:?}", sp.str("agent").unwrap());
    }
    let st = w.c.state.parent().unwrap();
    let scratch: Vec<_> = std::fs::read_dir(st)
        .unwrap()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("check-") || n.starts_with("pipeline-"))
        .collect();
    assert!(scratch.is_empty(), "a pipeline run's checkout left: {scratch:?}");
    let mut logs = vec![w.d.join("lanes.log")];
    logs.extend(r.logs.lock().unwrap().iter().cloned());
    logs.extend(
        std::fs::read_dir(st.join("checks"))
            .unwrap()
            .flatten()
            .map(|e| e.path()),
    );
    for log in logs.iter().filter(|p| p.is_file()) {
        let text = std::fs::read_to_string(log).unwrap();
        let gh: Vec<&str> = text.lines().filter(|l| gh_word(l)).collect();
        assert!(gh.is_empty(), "{}: {gh:?}", log.display());
    }
    assert!(w.tripped().is_empty(), "{}", w.tripped());
}

fn begin(w: &World, r: &Dog) {
    says(w, r, &["profiles", "sync"]);
    says(w, r, &["forge", "init", FLEET]);
    let spec = file(
        w,
        "spec.md",
        "Meter every send.\n\n## Acceptance criteria\n- meter.txt counts two\n",
    );
    says(
        w,
        r,
        &["issue", "new", FLEET, "--title", "Meter it", "--body-file", &spec],
    );
}

fn hand_pr(w: &World, r: &Dog, (branch, base): (&str, &str), body: &str) -> (u64, String) {
    let hand = w.d.join(format!("hand-{}", branch.replace('/', "-")));
    g(
        &w.d,
        &["clone", "-q", &w.forge.to_string_lossy(), &hand.to_string_lossy()],
    );
    g(&hand, &["checkout", "-qb", branch, &format!("origin/{base}")]);
    std::fs::write(hand.join("meter.txt"), "one\ntwo\n").unwrap();
    g(&hand, &["commit", "-qam", "meter: count two, by hand"]);
    g(&hand, &["push", "-q", "origin", branch]);
    let cfg = drover::config::Config::load(&w.c.config).unwrap();
    let forge = drover::forge::local::LocalForge::new(&w.c, r, cfg.fleet(FLEET).unwrap());
    let pr = forge.open(None, (base, branch), ("Meter by hand", body)).unwrap();
    (pr.number, g(&hand, &["rev-parse", "HEAD"]))
}

const EXCLUDE: &str = "echo .brief.md >> \"$(git rev-parse --git-path info/exclude)\"\n";

fn on_top(w: &World, branch: &str, (head, parent): (&str, &str)) {
    assert_eq!(g(&w.forge, &["rev-parse", &format!("refs/heads/{branch}")]), head);
    assert_eq!(
        g(&w.forge, &["rev-parse", &format!("{head}^")]),
        parent,
        "a fast-forward on the PR's branch"
    );
}

#[test]
fn a_hand_made_pr_that_closes_the_issue_is_adopted_reviewed_and_fixed_on_its_branch() {
    let w = world();
    let fake = Fake::default().reply("which shed", "/opt/shed/bin/shed\n");
    let r = Dog::new(&w, &fake);
    let sh = FakeShed::attached(&w.c);
    begin(&w, &r);
    let (pr, hand) = hand_pr(&w, &r, ("hand/meter", "staging"), "Meter by hand.\n\nCloses #2300\n");
    says(&w, &r, &["queue", FLEET, "add", ISSUE]);

    until(&w, &r, "impl spawn", |w| spawns(w, "impl").len() == 1);
    let a = kinds(&w, "pr-adopted");
    assert_eq!(
        (a[0].str("branch"), a[0].str("how")),
        (Some("hand/meter"), Some("closes in body"))
    );
    assert_eq!(a[0].data["pr"], pr);
    let imp = spawns(&w, "impl");
    let (name, wt) = (imp[0].str("agent").unwrap().to_string(), worktree(&imp[0]));
    assert_eq!(imp[0].str("branch"), Some("hand/meter"));
    assert_eq!(g(&wt, &["rev-parse", "HEAD"]), hand, "the lane starts at the PR's head");

    let change = format!("{EXCLUDE}printf 'one\\ntwo\\ntotal\\n' > meter.txt");
    let first = round(&w, &wt, (&change, "meter: a total"), false);
    on_top(&w, "hand/meter", (&first, &hand));
    idle(&sh, &name);
    until(&w, &r, "rev spawn", |w| spawns(w, "rev").len() == 1);
    let rev = spawns(&w, "rev");
    assert_eq!(
        g(&worktree(&rev[0]), &["rev-parse", "HEAD"]),
        first,
        "the review reads the PR's head"
    );
    review(&w, &rev[0], "FAIL");
    idle(&sh, rev[0].str("agent").unwrap());

    sh.remove(&name);
    let local = w.d.join("drover");
    g(&local, &["worktree", "remove", "--force", &wt.to_string_lossy()]);
    g(&local, &["branch", "-D", "hand/meter"]);
    until(&w, &r, "a fix lane", |w| spawns(w, "impl").len() == 2);
    assert_eq!(verdicts(&w), [("FAIL".to_string(), first.clone())]);
    let fix = &spawns(&w, "impl")[1];
    assert_eq!(fix.str("branch"), Some("hand/meter"));
    let wt = worktree(fix);
    assert_eq!(
        g(&wt, &["rev-parse", "HEAD"]),
        first,
        "the fix lane starts at the PR's head"
    );
    lane(
        &w,
        &format!("{FLEET}:{ISSUE}:impl"),
        &wt,
        "echo 'total 2' >> meter.txt\ngit commit -qam 'meter: total 2'\ngit push -q\n",
    );
    on_top(&w, "hand/meter", (&g(&wt, &["rev-parse", "HEAD"]), &first));
    assert!(w.tripped().is_empty(), "{}", w.tripped());
}

#[test]
fn an_unlinked_pr_queued_from_pr_is_reviewed_on_its_branch() {
    let w = world();
    let fake = Fake::default().reply("which shed", "/opt/shed/bin/shed\n");
    let r = Dog::new(&w, &fake);
    let sh = FakeShed::attached(&w.c);
    begin(&w, &r);
    let (pr, hand) = hand_pr(&w, &r, ("hand/unlinked", "staging"), "Meter by hand.\n");
    let (to_main, _) = hand_pr(&w, &r, ("hand/main", "main"), "Meter on main.\n");
    let (code, out) = run(
        &w.now(),
        &r,
        &["queue", FLEET, "add", ISSUE, "--from-pr", &to_main.to_string()],
    );
    assert!(code == 3 && out.contains("REFUSED BASE_MISMATCH"), "{out}");
    assert!(
        !says(&w, &r, &["queue", FLEET, "ls"]).contains(ISSUE),
        "a refused adopt queues nothing"
    );

    says(&w, &r, &["queue", FLEET, "add", ISSUE, "--from-pr", &pr.to_string()]);
    let a = kinds(&w, "pr-adopted");
    assert_eq!(
        (a[0].str("branch"), a[0].str("how")),
        (Some("hand/unlinked"), Some("from-pr"))
    );
    let view = says(&w, &r, &["pr", FLEET, ISSUE]);
    assert!(
        view.contains(&format!("head {hand:.7}")),
        "drover pr reads the adopted PR: {view}"
    );

    until(&w, &r, "impl spawn", |w| spawns(w, "impl").len() == 1);
    let imp = spawns(&w, "impl");
    let wt = worktree(&imp[0]);
    assert_eq!(imp[0].str("branch"), Some("hand/unlinked"));
    assert_eq!(g(&wt, &["rev-parse", "HEAD"]), hand);
    let change = format!("{EXCLUDE}printf 'one\\ntwo\\ntotal\\n' > meter.txt");
    let first = round(&w, &wt, (&change, "meter: a total"), false);
    on_top(&w, "hand/unlinked", (&first, &hand));
    idle(&sh, imp[0].str("agent").unwrap());
    until(&w, &r, "rev spawn", |w| spawns(w, "rev").len() == 1);
    assert_eq!(g(&worktree(&spawns(&w, "rev")[0]), &["rev-parse", "HEAD"]), first);
    assert!(w.tripped().is_empty(), "{}", w.tripped());
}

use super::{exec, g, seed};
use crate::common::*;
use drover::config::Config;
use drover::events::{read, Event};
use drover::pipelines::runs;
use drover::runner::{Out, Runner};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

const FLEET: &str = "herdsman";
const ASSET: &str = "drover-aarch64-apple-darwin";
const SECRETS: [(&str, &str); 5] = [
    ("MACOS_CERT_P12", "cDEyLWNlcnQtYnl0ZXMtZmFrZQ=="),
    ("MACOS_CERT_PASSWORD", "hunter2-cert-pass"),
    ("ASC_API_KEY_P8", "cDgta2V5LWJ5dGVzLWZha2U="),
    ("ASC_API_KEY_ID", "KEYID12345"),
    ("ASC_API_ISSUER_ID", "issuer-0000-1111-2222"),
];

const TOOLS: [&str; 30] = [
    "sh", "bash", "env", "cat", "mkdir", "rm", "ls", "cp", "mv", "ln", "sed", "grep", "tail", "head", "dirname",
    "basename", "mktemp", "tr", "chmod", "touch", "find", "true", "false", "printf", "echo", "shasum", "tar", "date",
    "pwd", "test",
];

fn which(prog: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .chain(["/bin".into(), "/usr/bin".into()])
        .map(|d| d.join(prog))
        .find(|p| p.is_file())
}

const SSH: &str =
    "#!/bin/sh\necho \"ssh $*\" >> \"$MINI_HOME/ssh.log\"\nwhile [ \"$1\" != -- ]; do shift; done\nshift\n\
    cd \"$MINI_HOME\" || exit 255\nexec sh -c \"$*\"\n";

const HOLD: &str = "#!/bin/sh\n[ \"$1\" = hold ] || exit 99\nwhile [ \"$1\" != -- ]; do shift; done\nshift\n\
    echo \"held: $1 $2\"\nexec \"$@\"\n";

fn bin(d: &Path) -> PathBuf {
    let b = d.join("bin");
    std::fs::create_dir_all(&b).unwrap();
    std::os::unix::fs::symlink(which("git").unwrap(), b.join("git")).unwrap();
    for t in TOOLS {
        if let Some(p) = which(t) {
            std::os::unix::fs::symlink(p, b.join(t)).unwrap();
        }
    }
    std::fs::write(b.join("ssh"), SSH).unwrap();
    exec(&b.join("ssh"));
    assert!(!b.join("gh").exists());
    b
}

struct Rel<'a> {
    fake: &'a Fake,
    bin: PathBuf,
    host_a: PathBuf,
    argvs: Mutex<Vec<String>>,
    detached: Mutex<Vec<Vec<String>>>,
}

impl<'a> Rel<'a> {
    fn new(fake: &'a Fake, d: &Path) -> Self {
        Rel {
            fake,
            bin: d.join("bin"),
            host_a: d.to_path_buf(),
            argvs: Mutex::default(),
            detached: Mutex::default(),
        }
    }
    fn real(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        let at = if prog.contains('/') {
            PathBuf::from(prog)
        } else {
            self.bin.join(prog)
        };
        let mut c = Command::new(at);
        if prog == "git" {
            c.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
        }
        piped(
            c.args(args)
                .env("PATH", &self.bin)
                .env("MINI_HOME", &self.host_a)
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_CONFIG_NOSYSTEM", "1"),
            input,
        )
    }
    fn calls(&self) -> Vec<String> {
        self.argvs.lock().unwrap().clone()
    }
}

impl Runner for Rel<'_> {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.run_in(prog, args, "")
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        let line = format!("{prog} {}", args.join(" "));
        let word = |a: &String| a == "gh" || a.contains("'gh'") || a.starts_with("gh ");
        assert!(prog != "gh" && !args.iter().any(word), "a gh call: {line}");
        self.argvs.lock().unwrap().push(line);
        let git_env = prog == "env" && args.iter().any(|a| a == "git");
        if matches!(prog, "git" | "sh" | "tar" | "ssh") || git_env {
            return self.real(prog, args, input);
        }
        self.fake.run_in(prog, args, input)
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, _limit: Duration) -> anyhow::Result<Out> {
        self.run_in(prog, args, input)
    }
    fn detach(&self, _exe: &str, args: &[String], _log: &Path) -> anyhow::Result<u32> {
        self.detached.lock().unwrap().push(args.to_vec());
        Ok(4242)
    }
    fn sleep(&self, secs: u64) {
        self.fake.sleep(secs);
    }
}

struct World {
    d: PathBuf,
    c: drover::Ctx,
    forge: PathBuf,
    adm: PathBuf,
}

fn config(local: &Path, forge: &Path, keys: &str, tail: &str) -> String {
    let board = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = board.local_addr().unwrap();
    std::mem::forget(board);
    format!(
        "[fleet.{FLEET}]\nrepo = \"jirathip-dev/herdsman\"\nlocal = \"{}\"\nmerge_label = \"off\"\nintegration = \"staging\"\n\
         tracker = \"local\"\nissue_start = 2300\nforge = \"local\"\nforge_path = \"{}\"\nlocal_check = \"true\"\n\
         done_checks = []\n{keys}\n\n[fleet.{FLEET}.role.impl]\nharness = \"claude\"\nprofile = \"fleet-impl\"\n\n\
         [fleet.{FLEET}.role.rev]\nharness = \"claude\"\nprofile = \"fleet-rev\"\n\n[self_update]\nbranch = \"staging\"\n\n\
         [serve]\naddr = \"{addr}\"\n\n[limits]\nmax_parallel_spawns = 0\nstray_roots = []\n{tail}",
        local.display(),
        forge.display()
    )
}

fn world(name: &str, keys: &str, tail: &str) -> World {
    let d = tmpdir(name);
    bin(&d);
    let (origin, local, forge, adm) = (
        d.join("origin"),
        d.join("local"),
        d.join("forge/herdsman.git"),
        d.join("adm"),
    );
    seed(&d, (&origin, &local), &[("README", "drover\n")], true);
    let tail = format!("{tail}\n[hosts.host_a]\ntags = [\"mac\"]\n");
    let mut c = ctx(&d.join("drover"), &config(&local, &forge, keys, &tail));
    c.now = drover::clock::wall();
    let stub = d.join("hold/drover");
    std::fs::create_dir_all(stub.parent().unwrap()).unwrap();
    std::fs::write(&stub, HOLD).unwrap();
    exec(&stub);
    c.exe = stub.to_string_lossy().into_owned();
    let fake = Fake::default();
    let (code, out) = run(&c, &Rel::new(&fake, &d), &["forge", "init", FLEET]);
    assert_eq!(code, 0, "{out}");
    g(&local, &["remote", "set-url", "origin", &forge.to_string_lossy()]);
    g(&d, &["clone", "-q", &forge.to_string_lossy(), &adm.to_string_lossy()]);
    g(&adm, &["push", "-q", "origin", "origin/main:refs/heads/main"]);
    for (n, v) in SECRETS {
        secret_file(&c, n, v, 0o600);
    }
    World { d, c, forge, adm }
}

fn commit_on(w: &World, branch: &str, files: &[(&str, &str)]) -> String {
    g(&w.adm, &["fetch", "-q", "origin"]);
    g(&w.adm, &["checkout", "-q", "-B", branch, &format!("origin/{branch}")]);
    for (p, text) in files {
        let at = w.adm.join(p);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, text).unwrap();
    }
    g(&w.adm, &["add", "-A"]);
    g(&w.adm, &["commit", "-qm", &format!("{branch}: {}", files.len())]);
    g(&w.adm, &["push", "-q", "origin", &format!("HEAD:{branch}")]);
    g(&w.adm, &["rev-parse", "HEAD"])
}

const BUILD: &str = "mkdir -p dist && printf '#!/bin/sh\\necho \"drover 0.1.0 (%s)\"\\n' \"$(git rev-parse HEAD)\" \
    > dist/drover-aarch64-apple-darwin && chmod 755 dist/drover-aarch64-apple-darwin && echo built";
const SIGN: &str = "echo \"signing with $MACOS_CERT_PASSWORD and $ASC_API_KEY_ID\"; \
    [ -n \"$MACOS_CERT_P12\" ] && [ -n \"$ASC_API_KEY_P8\" ] && [ -n \"$ASC_API_ISSUER_ID\" ] || exit 7; \
    echo '# signed' >> dist/drover-aarch64-apple-darwin";

fn release_toml(sign: &str) -> String {
    let secrets = SECRETS.map(|(n, _)| format!("\"{n}\"")).join(", ");
    format!(
        "on = [\"merge\"]\nbranch = [\"staging\", \"main\"]\n\n[[step]]\nname = \"build-macos\"\nneeds = [\"mac\"]\n\
         run = {BUILD:?}\n\n[[step]]\nname = \"sign-macos\"\nneeds = [\"mac\"]\nheavy = false\nsecrets = [{secrets}]\n\
         run = {sign:?}\nkeep = [\"dist/drover-aarch64-apple-darwin\"]\n\n[[step]]\nname = \"build-linux\"\n\
         needs = [\"linux\"]\noptional = true\nrun = \"false\"\nkeep = [\"dist/drover-x86_64-unknown-linux-gnu\"]\n"
    )
}

fn pass(w: &World, r: &dyn Runner) -> String {
    let cfg = Config::load(&w.c.config).unwrap();
    let mut out = Vec::new();
    drover::pipelines::trigger::pass(&w.c, &cfg, r, &mut out, FLEET).unwrap();
    String::from_utf8(out).unwrap()
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap()
        .iter()
        .filter(|e| e.kind == kind)
        .cloned()
        .collect()
}

fn armed(w: &World, r: &Rel, sign: &str) {
    commit_on(w, "staging", &[(".drover/pipelines/release.toml", &release_toml(sign))]);
    pass(w, r);
}

fn merged(w: &World, r: &Rel, file: &str) -> (String, u64, i32, String) {
    let sha = commit_on(w, "staging", &[(file, file)]);
    let out = pass(w, r);
    assert!(out.contains("(merge into staging)"), "{out}");
    let rel = runs::list(&w.c, FLEET, Some("release")).unwrap();
    let id = rel.iter().find(|x| x.sha == sha).unwrap().id;
    assert_eq!(
        r.detached.lock().unwrap().last().unwrap(),
        &["pipeline", "run", FLEET, &id.to_string()]
    );
    let (code, out) = run(&w.c, r, &["pipeline", "run", FLEET, &id.to_string()]);
    (sha, id, code, out)
}

fn releases(w: &World) -> PathBuf {
    w.d.join("forge/releases").join(FLEET)
}

fn sha256(p: &Path) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(std::fs::read(p).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn every_file(d: &Path, all: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            every_file(&p, all);
        } else {
            all.push(p);
        }
    }
}

fn no_secret_anywhere(w: &World, r: &Rel) {
    let mut all = vec![];
    every_file(&w.c.state.parent().unwrap().parent().unwrap().join("state"), &mut all);
    every_file(&w.d.join("forge/releases"), &mut all);
    let secrets_dir = w.c.config.with_file_name("secrets");
    for p in all.iter().filter(|p| !p.starts_with(&secrets_dir)) {
        let text = String::from_utf8_lossy(&std::fs::read(p).unwrap()).into_owned();
        for (n, v) in SECRETS {
            assert!(!text.contains(v), "{n}'s value in {}", p.display());
        }
    }
    let argvs = r.calls();
    for (n, v) in SECRETS {
        assert!(!argvs.iter().any(|a| a.contains(v)), "{n}'s value in an argv");
    }
}

fn live_host(w: &World, name: &str) -> (drover::Ctx, PathBuf) {
    let live = w.d.join(name).join("bin/drover");
    version_bin(&live, "drover 0.1.0 (0000000000000000000000000000000000000000)");
    let c = drover::Ctx {
        exe: live.to_string_lossy().into_owned(),
        ..w.c.clone()
    };
    std::fs::create_dir_all(&c.home).unwrap();
    (c, std::fs::canonicalize(&live).unwrap())
}

fn host_fake(live: &Path) -> Fake {
    Fake::default()
        .reply(&format!("{}.new doctor --config-only", live.display()), "")
        .reply(&format!("{} profiles sync", live.display()), "")
        .reply("codesign", "")
        .reply("launchctl print gui/", "pid = 42\n")
        .reply("launchctl", "")
        .reply("systemctl --user show -p MainPID", "LoadState=loaded\nMainPID=42\n")
        .reply("systemctl", "")
}

fn says(p: &Path) -> String {
    let o = Command::new(p).output().unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

const MAC: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));

#[test]
fn a_merge_into_staging_publishes_its_release_and_both_hosts_self_update_from_it() {
    let w = world("rel-local", "", "");
    let fake = Fake::default();
    let r = Rel::new(&fake, &w.d);
    armed(&w, &r, SIGN);
    let (sha, id, code, out) = merged(&w, &r, "a.txt");
    assert_eq!(code, 0, "{out}");
    let tag = format!("build-staging-{}", &sha[..7]);
    let states: Vec<(String, String)> = runs::steps(&w.c, id)
        .unwrap()
        .into_iter()
        .map(|s| (s.name, s.state))
        .collect();
    let want = [
        ("build-macos", "success"),
        ("sign-macos", "success"),
        ("build-linux", "skipped"),
    ];
    assert_eq!(states, want.map(|(a, b)| (a.to_string(), b.to_string())), "{out}");
    assert!(out.contains(&format!("released {tag}: {ASSET}")), "{out}");

    let dir = releases(&w).join(&tag);
    let sums = std::fs::read_to_string(dir.join("SHA256SUMS")).unwrap();
    assert_eq!(sums, format!("{}  {ASSET}\n", sha256(&dir.join(ASSET))), "macOS only");
    assert_eq!(says(&dir.join(ASSET)), format!("drover 0.1.0 ({sha})"));
    let signed = std::fs::read_to_string(dir.join(ASSET)).unwrap();
    assert!(signed.ends_with("# signed\n"), "only the signed binary: {signed}");
    assert_eq!(g(&w.forge, &["rev-parse", &format!("refs/tags/{tag}^{{commit}}")]), sha);
    let partial = kinds(&w.c, "release-partial");
    assert_eq!(partial.len(), 1);
    assert_eq!(partial[0].str("step"), Some("build-linux"));
    assert!(
        partial[0].str("reason").unwrap().contains("no host has linux"),
        "{partial:?}"
    );
    assert_eq!(kinds(&w.c, "release-published")[0].str("tag"), Some(tag.as_str()));
    assert!(kinds(&w.c, "release-failed").is_empty() && kinds(&w.c, "pipeline-failed").is_empty());
    let sign_log = std::fs::read_to_string(&runs::steps(&w.c, id).unwrap()[1].log_path).unwrap();
    assert!(sign_log.contains("signing with *** and ***"), "{sign_log}");
    no_secret_anywhere(&w, &r);
    if !MAC {
        return;
    }

    let (c, live) = live_host(&w, "host_a");
    let hf = host_fake(&live);
    let hr = Rel::new(&hf, &w.d);
    let (code, out) = run(&c, &hr, &["self-update"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.starts_with(&format!("✓ installed {} at ", &sha[..7])), "{out}");
    assert_eq!(says(&live), format!("drover 0.1.0 ({sha})"));
    assert!(hr
        .calls()
        .iter()
        .any(|a| a.contains(&format!("cp '{}'", dir.join(ASSET).display()))));
    assert!(
        !hr.calls().iter().any(|a| a.starts_with("ssh ") || a.contains("curl")),
        "{:?}",
        hr.calls()
    );

    let air = w.d.join("air");
    let air_local = air.join("local");
    g(
        &w.d,
        &["clone", "-q", &w.forge.to_string_lossy(), &air_local.to_string_lossy()],
    );
    let keys = "forge_url = \"ssh://host_a/~/forge/herdsman.git\"";
    let text = config(&air_local, &air.join("forge/herdsman.git"), keys, "");
    let mut ac = ctx(&air.join("drover"), &text);
    ac.now = w.c.now;
    let alive = air.join("bin/drover");
    version_bin(&alive, "drover 0.1.0 (0000000000000000000000000000000000000000)");
    ac.exe = alive.to_string_lossy().into_owned();
    std::fs::create_dir_all(&ac.home).unwrap();
    let alive = std::fs::canonicalize(&alive).unwrap();
    let af = host_fake(&alive);
    let ar = Rel::new(&af, &w.d);
    let (code, out) = run(&ac, &ar, &["self-update"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.starts_with(&format!("✓ installed {} at ", &sha[..7])), "{out}");
    assert_eq!(says(&alive), format!("drover 0.1.0 ({sha})"));
    let ssh = std::fs::read_to_string(w.d.join("ssh.log")).unwrap();
    let at = format!("forge/releases/{FLEET}/{tag}");
    assert!(ssh.contains(&format!("host_a -- 'cat' '{at}/SHA256SUMS'")), "{ssh}");
    assert!(ssh.contains(&format!("host_a -- 'cat' '{at}/{ASSET}'")), "{ssh}");
    assert!(!air.join("forge").exists(), "nothing of the forge on the Air");
}

#[test]
fn a_failing_sign_step_publishes_nothing_and_self_update_waiting_names_it() {
    let w = world("rel-fail", "", "");
    let fake = Fake::default();
    let r = Rel::new(&fake, &w.d);
    let sign = "echo \"notarytool: submission rejected for $ASC_API_KEY_ID\" >&2; exit 1";
    armed(&w, &r, sign);
    let (sha, id, code, out) = merged(&w, &r, "a.txt");
    assert_eq!(code, 1, "{out}");
    let states: Vec<String> = runs::steps(&w.c, id).unwrap().into_iter().map(|s| s.state).collect();
    assert_eq!(states, ["success", "failure", "skipped"], "{out}");
    assert!(!releases(&w).join(format!("build-staging-{}", &sha[..7])).exists());
    assert!(
        std::fs::read_dir(releases(&w)).map_or(true, |mut d| d.next().is_none()),
        "nothing published"
    );
    assert_eq!(g(&w.forge, &["tag", "--list"]), "", "no tag");
    let failed = kinds(&w.c, "release-failed");
    assert_eq!(failed.len(), 1, "{out}");
    assert_eq!(failed[0].str("step"), Some("sign-macos"));
    let tail = failed[0].str("tail").unwrap();
    assert!(tail.contains("notarytool: submission rejected for ***"), "{tail}");
    assert!(kinds(&w.c, "pipeline-failed").is_empty(), "one alert, the release's");
    assert!(kinds(&w.c, "release-published").is_empty());
    no_secret_anywhere(&w, &r);

    let (c, live) = live_host(&w, "host_a");
    let hf = host_fake(&live);
    let hr = Rel::new(&hf, &w.d);
    let (code, out) = run(&c, &hr, &["self-update"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("waiting for its release (no release build-staging-"),
        "{out}"
    );
    let later = drover::Ctx {
        now: c.now + 46 * 60,
        ..c.clone()
    };
    let hf = host_fake(&live);
    let hr = Rel::new(&hf, &w.d);
    run(&later, &hr, &["self-update"]);
    let waiting = kinds(&c, "self-update-waiting");
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].str("job"), Some("sign-macos"));
    let reason = waiting[0].str("reason").unwrap();
    assert!(
        reason.contains("the sign-macos job: notarytool: submission rejected for ***"),
        "{reason}"
    );
    assert!(says(&live).contains("(0000000"), "the live binary is kept");
}

#[test]
fn a_kept_file_holding_a_secret_value_is_dropped_and_nothing_is_published() {
    let w = world("rel-leak", "", "");
    let fake = Fake::default();
    let r = Rel::new(&fake, &w.d);
    armed(
        &w,
        &r,
        "echo \"$MACOS_CERT_PASSWORD\" >> dist/drover-aarch64-apple-darwin",
    );
    let (_, id, code, out) = merged(&w, &r, "a.txt");
    assert_eq!(code, 1, "{out}");
    let sign = &runs::steps(&w.c, id).unwrap()[1];
    assert_eq!(sign.state, "error");
    assert_eq!(runs::kept(sign), Vec::<PathBuf>::new());
    let failed = kinds(&w.c, "release-failed");
    let why = failed[0].str("why").unwrap();
    assert!(
        why.contains("kept file dist/drover-aarch64-apple-darwin holds a secret value"),
        "{why}"
    );
    no_secret_anywhere(&w, &r);
}

#[test]
fn a_staging_release_older_than_14_days_is_pruned_with_its_tag_and_main_ones_are_kept() {
    let w = world("rel-prune", "", "");
    let fake = Fake::default();
    let r = Rel::new(&fake, &w.d);
    armed(&w, &r, SIGN);
    let (old, _, code, out) = merged(&w, &r, "a.txt");
    assert_eq!(code, 0, "{out}");
    let old_tag = format!("build-staging-{}", &old[..7]);
    let main_tag = "build-1234567";
    std::fs::create_dir_all(releases(&w).join(main_tag)).unwrap();
    std::fs::write(releases(&w).join(main_tag).join("SHA256SUMS"), "x  y\n").unwrap();
    let long_ago = std::time::UNIX_EPOCH + Duration::from_secs(w.c.now - 15 * 86_400);
    for t in [&old_tag, &main_tag.to_string()] {
        let f = std::fs::File::options()
            .write(true)
            .open(releases(&w).join(t).join("SHA256SUMS"))
            .unwrap();
        f.set_modified(long_ago).unwrap();
    }
    let (new, _, code, out) = merged(&w, &r, "b.txt");
    assert_eq!(code, 0, "{out}");
    let new_tag = format!("build-staging-{}", &new[..7]);
    assert!(out.contains(&format!("pruned {old_tag}")), "{out}");
    assert!(!releases(&w).join(&old_tag).exists());
    assert!(releases(&w).join(&new_tag).join(ASSET).exists());
    assert!(releases(&w).join(main_tag).exists(), "main releases are kept");
    assert_eq!(g(&w.forge, &["tag", "--list"]), new_tag, "its tag gone too");
    assert_eq!(kinds(&w.c, "release-pruned")[0].str("tag"), Some(old_tag.as_str()));
}

#[test]
fn mirror_mode_builds_nothing_and_main_s_tag_reaches_the_mirror() {
    let d0 = tmpdir("rel-mirror-gl");
    let gitlab = d0.join("gitlab.git");
    g(&d0, &["init", "-q", "--bare", &gitlab.to_string_lossy()]);
    let keys = format!(
        "release = \"mirror\"\n\n[[fleet.{FLEET}.mirror]]\nname = \"gitlab\"\nurl = \"file://{}\"\n",
        gitlab.display()
    );
    let w = world("rel-mirror", &keys, "");
    let fake = Fake::default();
    let r = Rel::new(&fake, &w.d);
    armed(&w, &r, SIGN);
    commit_on(&w, "staging", &[("a.txt", "a")]);
    let main = commit_on(&w, "main", &[("b.txt", "b")]);
    pass(&w, &r);
    assert!(
        runs::list(&w.c, FLEET, Some("release")).unwrap().is_empty(),
        "no release pipeline in mirror mode"
    );
    let (code, out) = run(&w.c, &r, &["mirror", "push", FLEET]);
    assert_eq!(code, 0, "{out}");
    let tag = format!("build-{}", &main[..7]);
    assert!(out.contains(&format!("tagged main {tag}")), "{out}");
    assert_eq!(g(&gitlab, &["rev-parse", &format!("refs/tags/{tag}^{{commit}}")]), main);
    assert_eq!(g(&gitlab, &["rev-parse", "refs/heads/main"]), main);
    assert_eq!(kinds(&w.c, "release-tagged").len(), 1);
    let (_, out) = run(&w.c, &r, &["mirror", "push", FLEET]);
    assert!(!out.contains("tagged main"), "once: {out}");
    assert!(!w.d.join("forge/releases").exists(), "nothing published here");
    assert!(!r.calls().iter().any(|a| a.contains("dist/")), "nothing built");

    let (c, live) = live_host(&w, "host_a");
    let hf = host_fake(&live);
    let hr = Rel::new(&hf, &w.d);
    let (code, out) = run(&c, &hr, &["self-update"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("release = \"mirror\""), "{out}");
    assert!(
        hr.calls().is_empty(),
        "self-update never reads a mirror-mode fleet: {:?}",
        hr.calls()
    );
}

#[test]
fn release_mode_must_fit_the_forge() {
    let d = tmpdir("rel-config");
    let (local, forge) = (d.join("local"), d.join("forge/x.git"));
    let load = |keys: &str| {
        let p = d.join("fleet.toml");
        std::fs::write(&p, config(&local, &forge, keys, "")).unwrap();
        Config::load(&p)
            .map(|c| c.fleet[FLEET].release_mode().word())
            .map_err(|e| format!("{e:#}"))
    };
    assert_eq!(load(""), Ok("local"), "a local forge's default");
    let e = load("release = \"github\"").unwrap_err();
    assert!(e.contains("release = \"github\" with forge = \"local\""), "{e}");
    let e = load("release = \"mirror\"").unwrap_err();
    assert!(
        e.contains("release = \"mirror\" needs a [[fleet.herdsman.mirror]]"),
        "{e}"
    );
    let gh = std::fs::read_to_string(d.join("fleet.toml"))
        .unwrap()
        .replace("forge = \"local\"\n", "")
        .replace("tracker = \"local\"\nissue_start = 2300\n", "")
        .replace("local_check = \"true\"\ndone_checks = []\n", "")
        .replace("release = \"mirror\"", "");
    std::fs::write(d.join("gh.toml"), &gh).unwrap();
    let c = Config::load(&d.join("gh.toml"));
    assert_eq!(
        c.map(|c| c.fleet[FLEET].release_mode().word())
            .map_err(|e| format!("{e:#}")),
        Ok("github")
    );
    std::fs::write(
        d.join("gh.toml"),
        gh.replace(
            "[fleet.herdsman.role.impl]",
            "release = \"local\"\n\n[fleet.herdsman.role.impl]",
        ),
    )
    .unwrap();
    let e = format!("{:#}", Config::load(&d.join("gh.toml")).err().unwrap());
    assert!(e.contains("release = \"local\" needs forge = \"local\""), "{e}");
}

const TAG_BUILD: &str = "mkdir -p dist && printf 'shed bin\\n' > dist/shed-aarch64-apple-darwin && \
    printf 'abc  made-by-the-run\\n' > dist/SHA256SUMS && printf 'signed-by-the-run\\n' > dist/SHA256SUMS.sig";

fn tag_run(w: &World, r: &Rel, tag: &str, build: &str) -> (u64, i32, String) {
    let toml = format!(
        "on = [\"tag\"]\n\n[[step]]\nname = \"build\"\nneeds = [\"mac\"]\nrun = {build:?}\n\
         keep = [\"dist/shed-aarch64-apple-darwin\", \"dist/SHA256SUMS\", \"dist/SHA256SUMS.sig\"]\n"
    );
    let sha = commit_on(w, "staging", &[(".drover/pipelines/release-tag.toml", &toml)]);
    pass(w, r);
    g(&w.adm, &["tag", tag, &sha]);
    g(&w.adm, &["push", "-q", "origin", tag]);
    let out = pass(w, r);
    assert!(out.contains(&format!("(tag {tag})")), "{out}");
    let id = runs::list(&w.c, FLEET, Some("release-tag")).unwrap()[0].id;
    let (code, out) = run(&w.c, r, &["pipeline", "run", FLEET, &id.to_string()]);
    (id, code, out)
}

#[test]
fn a_green_release_tag_run_on_a_version_tag_publishes_its_dist_under_that_tag() {
    let d0 = tmpdir("rel-tag-gl");
    let gitlab = d0.join("gitlab.git");
    g(&d0, &["init", "-q", "--bare", &gitlab.to_string_lossy()]);
    let keys = format!(
        "\n[[fleet.{FLEET}.mirror]]\nname = \"gitlab\"\nurl = \"file://{}\"\n\
         release_api = \"https://gitlab.example/api/v4/projects/7\"\nrelease_token = \"secret:GITLAB_TOKEN\"\n",
        gitlab.display()
    );
    let w = world("rel-tag", &keys, "");
    secret_file(&w.c, "GITLAB_TOKEN", "glpat-x", 0o600);
    let fake = Fake::default()
        .reply("curl -sS -X GET", "{}\n404")
        .reply("curl", "{}\n201");
    let r = Rel::new(&fake, &w.d);
    let (id, code, out) = tag_run(&w, &r, "v0.1.0", TAG_BUILD);
    assert_eq!(code, 0, "{out}");
    let dir = releases(&w).join("v0.1.0");
    let step = &runs::steps(&w.c, id).unwrap()[0];
    let kept = Path::new(&step.kept_dir).join("dist");
    for f in ["shed-aarch64-apple-darwin", "SHA256SUMS", "SHA256SUMS.sig"] {
        assert_eq!(
            std::fs::read(dir.join(f)).ok(),
            Some(std::fs::read(kept.join(f)).unwrap()),
            "{f}: {out}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(dir.join("SHA256SUMS")).unwrap(),
        "abc  made-by-the-run\n"
    );
    assert_eq!(kinds(&w.c, "release-published")[0].str("tag"), Some("v0.1.0"));
    let (code, out) = run(&w.c, &r, &["mirror", "push", FLEET]);
    assert_eq!(code, 0, "{out}");
    let calls = r.calls();
    let sig = "packages/generic/herdsman/v0.1.0/SHA256SUMS.sig";
    assert!(
        calls
            .iter()
            .any(|c| c.starts_with("curl -sS -X PUT") && c.contains(sig)),
        "the mirror publishes the tag's folder: {calls:?}"
    );
}

#[test]
fn a_release_tag_run_off_a_version_tag_or_red_publishes_nothing() {
    let w = world("rel-tag-other", "", "");
    let fake = Fake::default();
    let r = Rel::new(&fake, &w.d);
    let (_, code, out) = tag_run(&w, &r, "nightly-1", TAG_BUILD);
    assert_eq!(code, 0, "{out}");
    assert!(!releases(&w).join("nightly-1").exists(), "{out}");
    assert!(kinds(&w.c, "release-published").is_empty());

    let w = world("rel-tag-red", "", "");
    let r = Rel::new(&fake, &w.d);
    let (_, code, out) = tag_run(&w, &r, "v0.2.0", &format!("{TAG_BUILD} && exit 3"));
    assert_eq!(code, 1, "{out}");
    assert!(!releases(&w).join("v0.2.0").exists(), "{out}");
    assert!(kinds(&w.c, "release-published").is_empty());
    let failed = kinds(&w.c, "release-failed");
    assert_eq!(failed.len(), 1, "{out}");
    assert_eq!(failed[0].str("step"), Some("build"));
}

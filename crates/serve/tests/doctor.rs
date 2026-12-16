use crate::common;
use common::*;
use drover::runner::{Out, Real, Runner};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

const TOKEN: &str = concat!("sk", "-ant-oat01-FAKEtokenFAKEtokenFAKEtoken0123456789");
const PLIST: &str = "<plist><dict><key>ProgramArguments</key><array><string>/x/drover</string>\
<string>serve</string><string>--addr</string><string>127.0.0.1:7777</string></array></dict></plist>";
const SUB: &str = r#"[{"endpoint":"https://push.example/x","p256dh":"k","auth":"a","label":"phone","created":1}]"#;

fn config(d: &Path, harness: &str) -> String {
    format!(
        r#"[fleet.demo]
repo = "o/demo"
private_names = ["Initrode"]
local = "{local}"
integration = "staging"
merge_label = "off"

[fleet.demo.role.impl]
harness = "{harness}"
profile = "fleet-impl"

[serve]
allowed_hosts = ["mac.tail.ts.net"]
webhook_secret_file = "{hook}"

[[notify]]
type = "webpush"
sub = "mailto:a@b.c"
"#,
        local = d.join("local").display(),
        hook = d.join("config/secrets/GITHUB_WEBHOOK_SECRET").display(),
    )
}

fn write(p: &Path, text: &str, mode: u32) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn setup(name: &str, harness: &str) -> (drover::Ctx, PathBuf) {
    let d = tmpdir(name.get(..8).unwrap_or(name));
    let c = ctx(&d, &config(&d, harness));
    std::fs::create_dir_all(d.join("local")).unwrap();
    std::fs::create_dir_all(&c.worktrees).unwrap();
    write(&d.join("config/secrets/GITHUB_WEBHOOK_SECRET"), "hook", 0o600);
    write(
        &c.home.join("Library/LaunchAgents/dev.drover.serve.plist"),
        PLIST,
        0o644,
    );
    let st = c.state.parent().unwrap().to_path_buf();
    write(
        &st.join("serve/devices.json"),
        r#"[{"hash":"h","label":"phone"}]"#,
        0o600,
    );
    write(
        &st.join("webpush/vapid.key"),
        "S3CRETvapidKEYvalue0123456789abcdefABCDEF",
        0o600,
    );
    write(&st.join("webpush/subs.json"), SUB, 0o600);
    for w in ["tick", "drive-fast"] {
        write(&st.join(format!("{w}.at")), &(c.now - 60).to_string(), 0o644);
    }
    let last = format!(r#"{{"at":{},"secs":4,"late":[]}}"#, c.now - 60);
    write(&st.join("housekeep.last"), &last, 0o644);
    assert_eq!(run(&c, &good(), &["timer", "install", "--no-load"]).0, 0);
    fake_service(&c, 4242);
    (c, d)
}

fn good() -> Fake {
    good_after(Fake::default())
}

fn good_after(f: Fake) -> Fake {
    f.reply("gh auth status", "")
        .reply("gh repo view o/demo", "{}")
        .reply("git -C ", "abc\n")
        .reply("which ", "/bin/x\n")
        .reply("lsof ", "drover 1 u LISTEN\n")
        .reply("tailscale serve status", "|-- / proxy http://127.0.0.1:7777\n")
        .reply("launchctl print gui/", "state = running\n")
        .reply(
            "systemctl --user show",
            "ActiveState=active\nMainPID=0\nResult=success\n\nActiveState=active\n",
        )
        .reply("codesign -v -R", "")
}

fn line<'a>(out: &'a str, check: &str) -> &'a str {
    let pre = format!(" {check} — ");
    out.lines()
        .find(|l| l[l.find(' ').unwrap()..].starts_with(&pre))
        .unwrap_or_else(|| panic!("{check}: {out}"))
}

#[test]
fn all_good_exits_zero_and_never_writes() {
    let (c, _) = setup("doc-good", "claude");
    let r = good();
    let (code, out) = run(&c, &r, &["doctor"]);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains('✗') && !out.contains('!'), "{out}");
    for check in ["gh", "config", "worktrees", "gh demo", "local demo"] {
        assert!(line(&out, check).starts_with('✓'), "{out}");
    }
    for check in [
        "harness",
        "serve hosts",
        "serve",
        "tailscale",
        "launchd",
        "phone",
        "webhook",
        "signature",
    ] {
        if ["launchd", "signature"].contains(&check) && !cfg!(target_os = "macos") {
            assert!(!out.contains(&format!(" {check} — ")), "{out}");
            continue;
        }
        assert!(line(&out, check).starts_with('✓'), "{out}");
    }
    for check in [
        "vapid.key",
        "push",
        "watchdog tick",
        "watchdog drive",
        "housekeep",
        "timer",
    ] {
        assert!(line(&out, check).starts_with('✓'), "{out}");
    }
    assert!(
        !out.contains(" accounts — ") && !out.contains(" account main — "),
        "#923: no account rows: {out}"
    );
    assert!(
        !r.calls.borrow().iter().any(|c| c.starts_with("security ")),
        "{:?}",
        r.calls.borrow()
    );
    if cfg!(target_os = "macos") {
        assert!(
            line(&out, "signature") == format!("✓ signature — {} is Developer ID signed", c.exe),
            "{out}"
        );
        assert!(r.called(&format!(
            "codesign -v -R =anchor apple generic and identifier \"drover\" and certificate leaf[field.1.2.840.113635.100.6.1.13] exists {}",
            c.exe
        )));
    }
    let writes = [
        "gh pr",
        "gh issue",
        "gh api",
        "git push",
        "launchctl bootstrap",
        "tailscale serve --bg",
    ];
    assert!(
        r.calls
            .borrow()
            .iter()
            .all(|c| !writes.iter().any(|w| c.starts_with(w))),
        "{:?}",
        r.calls.borrow()
    );

    let (code, json) = run(&c, &r, &["doctor", "--json"]);
    assert_eq!(code, 0, "{json}");
    let rows: Vec<String> = serde_json::from_str(&json).unwrap();
    assert_eq!(rows.join("\n") + "\n", out);

    let text = std::fs::read_to_string(&c.config).unwrap();
    std::fs::write(
        &c.config,
        text.replace(
            "integration = \"staging\"",
            "integration = \"staging\"\ndriver = \"drover\"",
        ),
    )
    .unwrap();
    let (code, out) = run(&c, &r, &["doctor"]);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("driver"), "{out}");
}

#[test]
fn a_missing_merge_label_is_red_with_its_create_command_then_green() {
    let (c, _) = setup("doc-label", "claude");
    let text = std::fs::read_to_string(&c.config).unwrap();
    let text = text.replace("merge_label = \"off\"", "merge_label = \"merge-ready\"");
    std::fs::write(&c.config, text).unwrap();
    let list = "gh label list --repo o/demo --search merge-ready";
    let r = good().once(list, 0, "[]");
    let (code, out) = run(&c, &r, &["doctor"]);
    assert_eq!(code, 1, "{out}");
    assert_eq!(
        line(&out, "label demo"),
        "✗ label demo — merge-ready in o/demo → gh label create merge-ready --repo o/demo --force"
    );
    assert!(!r.called("gh label create"));
    let r = good().reply(list, r#"[{"name":"merge-ready"}]"#);
    let (code, out) = run(&c, &r, &["doctor"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(line(&out, "label demo"), "✓ label demo — merge-ready in o/demo");
}

#[test]
fn secrets_never_echo() {
    let (c, _) = setup("doc-secret", "claude");
    for args in [&["doctor"][..], &["doctor", "--json"]] {
        let (code, out) = run(&c, &good(), args);
        assert_eq!(code, 0, "{out}");
        assert!(
            !out.contains(TOKEN) && !out.contains("FAKEtoken") && !out.contains("S3CRET"),
            "{out}"
        );
    }
    let (_, out) = run(&c, &good(), &["doctor"]);
    assert!(
        line(&out, "webhook").starts_with('✓') && !out.contains("— hook"),
        "{out}"
    );
}

#[test]
fn each_check_fails_with_its_fix_and_exit_one() {
    type Break = fn(&drover::Ctx, &Path, Fake) -> Fake;
    let cases: Vec<(Break, &str, &str)> = vec![
        (|_, _, r| r.once("gh auth status", 1, ""), "gh", "→ gh auth login"),
        (|_, _, r| r.once("gh repo view", 1, ""), "gh demo", "→ gh auth refresh"),
        (
            |_, _, r| r.once("git -C ", 1, ""),
            "local demo",
            "fetch origin +refs/heads/staging:refs/remotes/origin/staging",
        ),
        (
            |_, d, r| {
                std::fs::remove_dir_all(d.join("local")).unwrap();
                r.once("git -C ", 128, "")
            },
            "local demo",
            "|| git clone https://github.com/o/demo.git",
        ),
        (
            |c, _, r| {
                std::fs::remove_dir_all(&c.worktrees).unwrap();
                r
            },
            "worktrees",
            "→ mkdir -p",
        ),
        (|_, _, r| r.once("which claude", 1, ""), "harness", "→ install claude"),
        (
            |_, _, r| r.once("lsof ", 1, ""),
            "serve",
            "→ drover serve --addr 127.0.0.1:7777",
        ),
        (
            |_, _, r| r.once("tailscale serve status", 0, "No serve config\n"),
            "tailscale",
            "→ tailscale serve --bg",
        ),
        (
            |_, _, r| r.once("launchctl print", 0, "").once("launchctl print", 113, ""),
            "launchd",
            "dev.drover.serve loaded → launchctl bootstrap gui/",
        ),
        (
            |c, _, r| {
                std::fs::remove_file(c.home.join("Library/LaunchAgents/dev.drover.serve.plist")).unwrap();
                r
            },
            "launchd",
            "no plist runs drover serve",
        ),
        (
            |_, _, r| r.once("codesign -v -R", 3, ""),
            "signature",
            "is not Developer ID signed → drover self-update installs CI's signed build (docs/releases.md)",
        ),
        (
            |c, _, r| {
                let k = c.state.with_file_name("webpush/vapid.key");
                std::fs::set_permissions(k, std::fs::Permissions::from_mode(0o644)).unwrap();
                r
            },
            "vapid.key",
            "&& chmod 600",
        ),
        (
            |c, _, r| {
                std::fs::remove_file(c.state.with_file_name("webpush/vapid.key")).unwrap();
                r
            },
            "vapid.key",
            "missing → drover push test",
        ),
        (
            |c, _, r| {
                std::fs::remove_file(c.state.with_file_name("tick.at")).unwrap();
                r
            },
            "watchdog tick",
            "ran never",
        ),
        (
            |c, _, r| {
                let last = format!(r#"{{"at":{},"secs":30,"late":["clean"]}}"#, c.now - 3600);
                write(&c.state.with_file_name("housekeep.last"), &last, 0o644);
                r
            },
            "housekeep",
            "ran 60m ago, took 30 s · past budget: clean → clean is past its budget",
        ),
        (
            |c, _, r| {
                write(
                    &c.state.with_file_name("drive-fast.at"),
                    &(c.now - 3600).to_string(),
                    0o644,
                );
                r
            },
            "watchdog drive",
            "→ drover timer install",
        ),
        (
            |_, _, r| {
                if cfg!(target_os = "macos") {
                    r.once("launchctl print", 0, "")
                        .once("launchctl print", 0, "")
                        .once("launchctl print", 1, "")
                } else {
                    r.once("systemctl --user show", 0, "ActiveState=inactive\n")
                }
            },
            "timer",
            "dev.drover.tick missing → drover timer install",
        ),
    ];
    for (i, (brk, check, fix)) in cases.into_iter().enumerate() {
        if ["launchd", "signature"].contains(&check) && !cfg!(target_os = "macos") {
            continue;
        }
        let (c, d) = setup(&format!("doc-fail-{i}"), "claude");
        let r = brk(&c, &d, good());
        let (code, out) = run(&c, &r, &["doctor"]);
        assert_eq!(code, 1, "{check}: {out}");
        let l = line(&out, check);
        assert!(l.starts_with('✗') && l.contains(fix), "{check}: {l}");
        assert_eq!(out.matches('✗').count(), 1, "{check}: {out}");
    }
}

#[test]
fn warnings_do_not_fail() {
    let (c, _) = setup("doc-warn", "claude");
    for t in ["devices", "push"] {
        drover::db::store::<serde_json::Value>(&c.state, t, &[]).unwrap();
    }
    let (code, out) = run(&c, &good(), &["doctor"]);
    assert_eq!(code, 0, "{out}");
    for check in ["phone", "push"] {
        assert!(line(&out, check).starts_with('!'), "{out}");
    }
}

#[test]
fn tailscale_missing_is_a_warning() {
    struct NoTailscale(Fake);
    impl drover::runner::Runner for NoTailscale {
        fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<drover::runner::Out> {
            anyhow::ensure!(prog != "tailscale", "cannot run tailscale");
            self.0.run(prog, args)
        }
        fn sleep(&self, _: u64) {}
    }
    let (c, _) = setup("doc-nots", "claude");
    let (code, out) = run(&c, &NoTailscale(good()), &["doctor"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        line(&out, "tailscale").starts_with("! tailscale — serve maps to 127.0.0.1:7777 →"),
        "{out}"
    );
}

#[test]
fn bad_config() {
    let (c, _) = setup("doc-badcfg", "claude");
    std::fs::write(&c.config, "[fleet.x]\nrepo = 1\n").unwrap();
    let (code, out) = run(&c, &good(), &["doctor"]);
    assert_eq!(code, 1, "{out}");
    assert!(line(&out, "config").starts_with('✗'), "{out}");
    assert!(line(&out, "gh").starts_with('✓'), "{out}");
}

#[test]
fn load_per_cpu_warns_naming_min_cpu_idle_and_each_host_shows_its_own_floor() {
    let (c, _) = setup("doc-load", "claude");
    let text = std::fs::read_to_string(&c.config).unwrap();
    let old = format!("{text}\n[limits]\nload_per_cpu = 5.0\n\n[hosts.host_a]\nmin_cpu_idle = 50.0\n");
    std::fs::write(&c.config, &old).unwrap();
    let sh = common::fake_shed::FakeShed::new();
    sh.lock().stats = common::fake_shed::load(43.0);
    let (code, out) = run(&c, &sh.on(&good()), &["doctor"]);
    assert_eq!(code, 0, "a warning never fails: {out}");
    let warn = "! config — [limits] load_per_cpu is replaced (#1780): load average is no gate now; set `min_cpu_idle`";
    assert!(out.lines().any(|l| l.starts_with(warn)), "{out}");
    assert!(
        out.lines()
            .any(|l| l.starts_with("! limits host_a — cpu idle 43% (min 50%) · mem")),
        "the host's own floor, not [limits]' 15: {out}"
    );
    std::fs::write(&c.config, format!("{text}\n[hosts.host_a]\n")).unwrap();
    let (code, out) = run(&c, &sh.on(&good()), &["doctor"]);
    assert_eq!(code, 0, "{out}");
    assert!(!out.contains("load_per_cpu"), "{out}");
    assert!(
        out.lines()
            .any(|l| l.starts_with("✓ limits host_a — cpu idle 43% (min 15%) · mem")),
        "{out}"
    );
}

#[test]
fn a_hook_naming_another_binary_is_named() {
    let (mut c, d) = setup("doc-stray-hook", "claude");
    let other = d.join("other/drover");
    write(&other, "", 0o755);
    let real = c.exe.clone();
    c.exe = other.display().to_string();
    assert_eq!(run(&c, &good(), &["profiles", "sync"]).0, 0);
    c.exe = real;
    let (code, out) = run(&c, &good(), &["doctor"]);
    let row = line(&out, "profile hooks");
    assert!(
        code == 1 && row.starts_with('✗') && row.contains(&*other.to_string_lossy()),
        "{out}"
    );
    let (code, out) = run(&c, &good(), &["profiles", "sync", "--check"]);
    assert!(code == 1 && out.contains(&*other.to_string_lossy()), "{out}");
    assert_eq!(run(&c, &good(), &["profiles", "sync"]).0, 0);
    let (code, out) = run(&c, &good(), &["doctor"]);
    assert!(code == 0 && line(&out, "profile hooks").starts_with('✓'), "{out}");
}

#[test]
fn launchd_row_follows_the_configured_label() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let (c, _) = setup("doc-launchd", "claude");
    let agents = c.home.join("Library/LaunchAgents");
    for old in ["com.a.drover.plist", "local.drover.plist", "zz.drover.old.plist"] {
        write(&agents.join(old), PLIST, 0o644);
    }
    let (code, out) = run(&c, &good(), &["doctor"]);
    assert_eq!(code, 0, "{out}");
    let l = line(&out, "launchd");
    assert!(l.starts_with('✓') && l.ends_with("/dev.drover.serve loaded"), "{l}");

    let text = std::fs::read_to_string(&c.config).unwrap();
    let mine = text.replace("[serve]\n", "[serve]\nlaunchd_label = \"dev.mine.serve\"\n");
    std::fs::write(&c.config, mine).unwrap();
    let (code, out) = run(&c, &good(), &["doctor"]);
    assert_eq!(code, 1, "{out}");
    let l = line(&out, "launchd");
    assert!(l.starts_with('✗') && l.contains("dev.mine.serve.plist missing"), "{l}");
    assert!(l.contains("found") && l.contains("dev.drover.serve.plist"), "{l}");
    write(&agents.join("dev.mine.serve.plist"), PLIST, 0o644);
    let (code, out) = run(&c, &good(), &["doctor"]);
    assert_eq!(code, 0, "{out}");
    assert!(line(&out, "launchd").ends_with("/dev.mine.serve loaded"), "{out}");
}

#[test]
fn spawns_row_dedupes_stale_names() {
    let (c, _) = setup("doc-spawns", "claude");
    let mut names: Vec<String> = (1..=8).map(|n| format!("spawn-demo-{n}.pending")).collect();
    names.extend(std::iter::repeat_n("spawn-demo-1.pending".to_string(), 299));
    for (i, f) in names.iter().enumerate() {
        let ev = drover::events::Event::new(
            c.now - 600 + u64::try_from(i).unwrap(),
            "demo",
            Some(1),
            "stale-marker",
            serde_json::json!({ "file": f }),
        );
        drover::events::append(&c.state, &ev).unwrap();
    }
    let (code, out) = run(&c, &good(), &["doctor"]);
    assert_eq!(code, 0, "{out}");
    let l = out.lines().find(|l| l.contains("spawns starting")).unwrap();
    assert!(l.starts_with("! spawns starting 0/"), "{l}");
    assert_eq!(l.matches("spawn-demo-1.pending").count(), 1, "{l}");
    assert!(l.contains("spawn-demo-1.pending ×300"), "{l}");
    assert!(l.contains("+3 more"), "{l}");
    assert!(l.len() < 300, "{} chars: {l}", l.len());
}

#[test]
fn a_paused_self_update_shows_in_doctor_and_the_board() {
    let (c, _) = setup("doc-paused", "claude");
    let r = good();
    assert_eq!(run(&c, &r, &["self-update", "--pause"]).0, 0);
    let (code, out) = run(&c, &r, &["doctor"]);
    assert_eq!(code, 0, "{out}");
    let row = out
        .lines()
        .find(|l| l.contains(" self-update — "))
        .unwrap_or_else(|| panic!("{out}"));
    assert!(row.starts_with("! self-update — paused since "), "{row}");
    assert!(row.ends_with(" → drover self-update --resume"), "{row}");
    let (_, board) = run(&c, &r, &["board"]);
    assert!(board.lines().any(|l| l == row), "{board}");

    assert_eq!(run(&c, &r, &["self-update", "--resume"]).0, 0);
    let (_, out) = run(&c, &r, &["doctor"]);
    assert!(!out.contains("self-update"), "{out}");
    let (_, board) = run(&c, &r, &["board"]);
    assert!(!board.contains("self-update"), "{board}");
}

#[test]
fn a_login_shell_exporting_the_token_warns() {
    let (c, _) = setup("doc-login", "claude");
    let warn = "! a login shell exports CLAUDE_CODE_OAUTH_TOKEN (it overrides the host's own login in every lane) → remove it from";
    let (_, out) = run(&c, &good(), &["doctor"]);
    assert!(!out.contains("login shell"), "{out}");
    let shell = format!("Welcome {TOKEN}\ntoken:set\nfile:.zshrc\nfile:{TOKEN}\n");
    let r = good().reply("sh -c t=$(env -i HOME=", &shell);
    let (code, out) = run(&c, &r, &["doctor"]);
    assert_eq!(code, 0, "{out}");
    let l = out
        .lines()
        .find(|l| l.starts_with(warn))
        .unwrap_or_else(|| panic!("{out}"));
    assert_eq!(l, format!("{warn} ~/.zshrc"), "{out}");
    assert!(!out.contains("FAKEtoken") && !out.contains("Welcome"), "{out}");
}

#[test]
fn a_long_tick_with_a_fresh_heartbeat_is_running_not_stuck() {
    let (c, _) = setup("doc-beat", "claude");
    let st = c.state.parent().unwrap().to_path_buf();
    write(&st.join("tick.at"), &(c.now - 1080).to_string(), 0o644);
    write(&st.join("tick.beat"), &format!("{} {}", c.now - 360, c.now - 30), 0o644);
    let (code, out) = run(&c, &good(), &["doctor"]);
    assert_eq!(code, 0, "{out}");
    let l = line(&out, "watchdog tick");
    assert!(l.starts_with('✓') && l.contains("running for 6m"), "{l}");
    write(
        &st.join("tick.beat"),
        &format!("{} {}", c.now - 1080, c.now - 660),
        0o644,
    );
    let (code, out) = run(&c, &good(), &["doctor"]);
    assert_eq!(code, 1, "{out}");
    let l = line(&out, "watchdog tick");
    assert!(l.starts_with('✗') && l.contains("ran 18m"), "{l}");
}

#[test]
fn an_archived_fleet_repo_is_named_with_its_fix() {
    let (c, _) = setup("doc-archived", "claude");
    let r = good().once("gh repo view", 0, r#"{"isArchived":true,"name":"demo"}"#);
    let (code, out) = run(&c, &r, &["doctor"]);
    assert_eq!(code, 0, "{out}");
    assert!(line(&out, "gh demo").starts_with('✓'), "{out}");
    let fix = "! gh demo — o/demo is archived → remove [fleet.demo] from fleet.toml";
    assert!(out.contains(fix), "{out}");
}

#[test]
fn hygiene_is_on_by_default_and_drift_is_flagged() {
    let (c, d) = setup("doc-hygiene", "claude");
    let (code, out) = run(&c, &good(), &["doctor"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        line(&out, "hygiene demo"),
        "✓ hygiene demo — merge squash · comments strict · baseline setup · triage weekly · docs_trust deny docs/archive/ · issue_spec triage · docs on"
    );
    assert!(!out.contains("! hygiene"), "{out}");
    let show = format!(
        "git -C {} show origin/staging:.drover/arch.toml",
        d.join("local").display()
    );
    let drift = || {
        good()
            .once(
                "gh repo view o/demo",
                0,
                r#"{"squashMergeAllowed":false,"mergeCommitAllowed":true}"#,
            )
            .once(&show, 0, "[comments]\npolicy = \"off\"\n")
    };
    let (_, out) = run(&c, &drift(), &["doctor"]);
    let rows: Vec<_> = out.lines().filter(|l| l.starts_with("! hygiene demo — ")).collect();
    assert_eq!(
        rows,
        [
            "! hygiene demo — merge: o/demo does not allow squash, hygiene says squash → gh repo edit o/demo --enable-squash-merge",
            "! hygiene demo — comments is off, hygiene says strict → set [comments] policy = \"strict\" in .drover/arch.toml",
            "! hygiene demo — docs: neither .drover/arch.toml nor .gatekeeper/config.toml has [docs], hygiene says on → drover setup writes it",
        ],
        "{out}"
    );
    let gatekeeper = format!(
        "git -C {} show origin/staging:.gatekeeper/config.toml",
        d.join("local").display()
    );
    let (_, out) = run(
        &c,
        &drift().once(&gatekeeper, 0, "[docs]\nwatch = [\"src/cli.rs\"]\n"),
        &["doctor"],
    );
    assert!(!out.contains("! hygiene demo — docs"), "{out}");
    assert!(out.contains("! hygiene demo — comments is off"), "{out}");
    let own = std::fs::read_to_string(&c.config).unwrap()
        + "\n[hygiene]\ncomments = \"off\"\ndocs = \"off\"\n\n[fleet.demo.hygiene]\nmerge = \"merge\"\n";
    std::fs::write(&c.config, own).unwrap();
    let (_, out) = run(&c, &drift(), &["doctor"]);
    assert!(
        line(&out, "hygiene demo").starts_with("✓ hygiene demo — merge merge · comments off · "),
        "{out}"
    );
    let rows: Vec<_> = out.lines().filter(|l| l.starts_with("! hygiene")).collect();
    assert_eq!(
        rows,
        ["! hygiene demo — merge is squash, hygiene says merge → set [fleet.demo] merge = \"merge\""],
        "a fleet's own keys win; drover's own merge mode drifts: {out}"
    );
}

#[test]
fn a_serve_on_the_port_the_job_does_not_own_is_red() {
    let (c, _) = setup("doc-job-pid", "claude");
    for (lsof, ps, stranger) in [
        ("44987\n", "44987 77 77\n123 1 123\n", "pid 44987 (parent 77) listens"),
        (
            "123\n44987\n",
            "123 1 123\n44987 77 77\n",
            "pid 44987 (parent 77) listens",
        ),
        ("123\n44987\n", "123 1 123\n", "pid 44987 (parent ?) listens"),
    ] {
        let (code, out) = run(&c, &serving_job(lsof, ps), &["doctor"]);
        assert_eq!(code, 1, "{out}");
        let l = line(&out, "serve job");
        assert!(
            l.starts_with('✗') && l.contains(stranger) && l.contains("runs pid 123 → "),
            "{l}"
        );
    }
    for (lsof, ps) in [
        ("123\n", "123 1 123\n"),
        ("123\n44987\n", "123 1 123\n44987 123 44987\n"),
    ] {
        let (code, out) = run(&c, &serving_job(lsof, ps), &["doctor"]);
        assert_eq!(code, 0, "{out}");
        assert!(line(&out, "serve job").starts_with('✓'), "{out}");
    }
}

fn serving_job(lsof: &str, ps: &str) -> Fake {
    let job = Fake::default()
        .reply("lsof -nP -t -iTCP:7777", lsof)
        .reply("ps -o pid=,ppid=,pgid= -p ", ps)
        .reply("launchctl print gui/", "state = running\n\tpid = 123\n")
        .reply(
            "systemctl --user show -p ActiveState -p MainPID -p Result dev.drover.serve.service",
            "ActiveState=active\nMainPID=123\nResult=success\n",
        );
    good_after(job)
}

#[test]
fn doctor_run_during_a_config_apply_through_serve_counts_the_job_s_handover_bridge_as_the_job() {
    let (c, _) = setup("doc-apply-bridge", "claude");
    assert_eq!(run(&c, &good(), &["thread", "new", "demo", "Cfg"]).1, "t1\n");
    let file = c.config.with_file_name("proposed.toml");
    let old = std::fs::read_to_string(&c.config).unwrap();
    std::fs::write(&file, format!("{old}\n[limits]\nstall_minutes = 31\n")).unwrap();
    let base = config_sha(&c);
    let proposed = run(
        &c,
        &good(),
        &["config", "propose", "t1", file.to_str().unwrap(), "--base", &base],
    );
    assert_eq!(proposed, (0, "c1\n".into()));
    let r = serving_job("123\n456\n", "123 1 123\n456 1 123\n");
    let s = drover_serve::Server::new(&c, &r, Some("127.0.0.1:7777".into()));
    let cookie = pair(&s, &c, "Mozilla/5.0 (iPhone)", c.now);
    let tap = serde_json::json!({"screen": "thread-t1", "block": "config-c1", "action": "config-card",
        "values": {"id": "c1", "act": "apply"}})
    .to_string();
    let req = format!(
        "POST /action HTTP/1.1\r\nHost: 127.0.0.1:7777\r\n{cookie}Content-Length: {}\r\n\r\n{tap}",
        tap.len()
    );
    let res = String::from_utf8_lossy(&s.respond(&req, c.now)).into_owned();
    assert!(
        res.contains("config c1 applied by owner, backup kept, doctor ✓"),
        "{res}"
    );
    let (_, out) = run(&c, &r, &["doctor"]);
    assert!(line(&out, "serve job").starts_with('✓'), "{out}");
}

#[test]
fn a_missing_tool_or_shed_s_numbers_is_unknown_with_its_reason_and_leaves_the_exit_code() {
    let (c, _) = setup("doc-missing-tool", "claude");
    let sh = common::fake_shed::FakeShed::new();
    sh.lock().stats = serde_json::json!("stats down");
    let r = good().once("lsof -nP -iTCP:7777", 127, "");
    let (code, out) = run(&c, &sh.on(&r), &["doctor"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        line(&out, "host"),
        "? host — shed machine.stats: IO: stats down",
        "{out}"
    );
    assert_eq!(line(&out, "serve"), "? serve — lsof not found", "{out}");
    sh.lock().stats = serde_json::Value::Null;
    let (_, out) = run(&c, &sh.on(&r), &["doctor"]);
    assert_eq!(line(&out, "host"), "✓ host — shed machine.stats", "{out}");
}

#[test]
fn watchdog_drive_shows_never_without_a_record_and_no_huge_age_for_a_stamp_past_its_clock() {
    let (c, _) = setup("doc-watch-age", "claude");
    std::fs::remove_file(c.state.with_file_name("drive-fast.at")).unwrap();
    let (_, out) = run(&c, &good(), &["doctor"]);
    assert!(line(&out, "watchdog drive").contains("ran never"), "{out}");
    write(
        &c.state.with_file_name("drive-fast.at"),
        &(c.now + 5).to_string(),
        0o644,
    );
    let (_, out) = run(&c, &good(), &["doctor"]);
    let row = line(&out, "watchdog drive");
    assert!(row.starts_with('✓') && row.contains("ran 0s"), "{out}");
}

#[test]
fn the_scene_device_line_says_off_by_default_and_on_with_its_address() {
    let (c, d) = setup("doc-device", "claude");
    let (_, out) = run(&c, &good(), &["doctor"]);
    assert_eq!(line(&out, "scene device"), "✓ scene device — off", "{out}");
    let on = config(&d, "claude").replace("[serve]\n", "[serve]\ndevice_addr = \"0.0.0.0:7779\"\n");
    std::fs::write(&c.config, on).unwrap();
    let (_, out) = run(&c, &good(), &["doctor"]);
    assert_eq!(
        line(&out, "scene device"),
        "✓ scene device — on 0.0.0.0:7779, the scene to the LAN",
        "{out}"
    );
}

#[test]
fn the_worktrees_rows_check_each_configured_root_and_name_why_one_fails() {
    let (c, d) = setup("doc-roots", "claude");
    let (a, b) = (d.join("root-a"), d.join("root-b"));
    std::fs::create_dir_all(&a).unwrap();
    let text = std::fs::read_to_string(&c.config).unwrap();
    let hosts = format!("\n[hosts.host_a]\nroots = [\"{}\", \"{}\"]\n", a.display(), b.display());
    std::fs::write(&c.config, text + &hosts).unwrap();
    let (_, out) = run(&c, &good(), &["doctor"]);
    let rows: Vec<&str> = out.lines().filter(|l| l.contains(" worktrees — ")).collect();
    let want = [
        format!("✓ worktrees — {}", a.display()),
        format!("✗ worktrees — {0}: not a folder → mkdir -p {0}", b.display()),
    ];
    assert_eq!(rows, want, "{out}");
}

#[test]
fn a_failed_local_row_names_the_exit_and_stderr() {
    let (c, _) = setup("doc-local-why", "claude");
    let r = good().once_err("git -C ", 128, "fatal: Needed a single revision\n");
    let (code, out) = run(&c, &r, &["doctor"]);
    assert_eq!(code, 1, "{out}");
    let l = line(&out, "local demo");
    assert!(l.starts_with('✗'), "{out}");
    assert!(
        l.contains("has origin/staging (exit 128: fatal: Needed a single revision) → git -C"),
        "{out}"
    );
}

struct RealGit(Fake);

impl Runner for RealGit {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        if prog == "git" {
            Real.run(prog, args)
        } else {
            self.0.run(prog, args)
        }
    }
}

fn git(dir: &Path, args: &[&str]) {
    let st = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-C"])
        .arg(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(st.success(), "git {args:?}");
}

fn checkout(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "staging"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "x"]);
    git(dir, &["update-ref", "refs/remotes/origin/staging", "HEAD"]);
}

#[test]
fn doctor_shows_every_local_checkout_true_after_a_timeout_marked_the_home_disk() {
    let Some(d) = std::env::var_os("DOCTOR_HOME_DISK_DIR").map(PathBuf::from) else {
        let d = tmpdir("home-disk");
        let home = d.join("home");
        let marks = home.join(".cache/drover/sick-disks");
        std::fs::create_dir_all(&marks).unwrap();
        let dev = std::fs::metadata(&home).unwrap().dev();
        std::fs::write(marks.join(dev.to_string()), b"").unwrap();
        let o = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "doctor::doctor_shows_every_local_checkout_true_after_a_timeout_marked_the_home_disk",
            ])
            .env("HOME", &home)
            .env("DOCTOR_HOME_DISK_DIR", &d)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
        return;
    };
    without_lane_env();
    let mut config = String::new();
    for name in ["alpha", "beta"] {
        let local = d.join(name);
        checkout(&local);
        config += &format!(
            "[fleet.{name}]\nrepo = \"o/{name}\"\nlocal = \"{}\"\nintegration = \"staging\"\nmerge_label = \"off\"\n\n",
            local.display()
        );
    }
    let c = ctx(&d, &config);
    std::fs::create_dir_all(&c.worktrees).unwrap();
    let (_, out) = run(&c, &RealGit(Fake::default()), &["doctor"]);
    for name in ["alpha", "beta"] {
        let pre = format!("✓ local {name} — ");
        assert!(out.lines().any(|l| l.starts_with(&pre)), "{out}");
    }
    let pre = format!("✓ worktrees — {}", c.worktrees.display());
    assert!(out.lines().any(|l| l == pre), "{out}");
}

fn local_forge(c: &drover::Ctx, d: &Path, tracker: &str) {
    let text = std::fs::read_to_string(&c.config).unwrap().replacen(
        "merge_label = \"off\"\n",
        &format!(
            "merge_label = \"off\"\ntracker = \"{tracker}\"\nissue_start = 2300\nforge = \"local\"\nforge_path = \"{}\"\nlocal_check = \"./check.sh\"\n",
            d.join("forge/demo.git").display()
        ),
        1,
    );
    std::fs::write(&c.config, text).unwrap();
}

#[test]
fn the_main_host_needs_gh_for_a_gh_tracker_on_a_local_forge() {
    let (c, d) = setup("doc-gh-local", "claude");
    local_forge(&c, &d, "gh");
    let r = good().once("gh auth status", 1, "");
    let (code, out) = run(&c, &r, &["doctor"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.lines().any(|l| l == "✗ gh — auth status → gh auth login"), "{out}");
    assert!(
        line(&out, "gh demo").starts_with('✓'),
        "issues are read from o/demo: {out}"
    );
}

#[test]
fn a_local_tracker_on_a_local_forge_needs_no_gh_on_the_main_host() {
    let (c, d) = setup("doc-no-gh", "claude");
    local_forge(&c, &d, "local");
    let r = good().once("gh auth status", 1, "");
    let (_, out) = run(&c, &r, &["doctor"]);
    assert!(
        !out.lines().any(|l| l[l.find(' ').unwrap()..].starts_with(" gh ")),
        "{out}"
    );
    assert!(!r.called("gh "), "{:?}", r.calls.borrow());
}

#[test]
fn a_running_sccache_on_another_folder_than_cache_size_names_is_one_line_with_its_fix() {
    let (c, d) = setup("doc-sccache", "claude");
    let root = d.join("roots/a");
    let hosts = format!("\n[hosts.a]\nroot = \"{}\"\ncache_size = \"30G\"\n", root.display());
    let text = std::fs::read_to_string(&c.config).unwrap() + &hosts;
    std::fs::write(&c.config, text).unwrap();
    let want = root.join(".cache/sccache");
    let stats = |dir: &Path| {
        format!(
            "Compile requests 0\nCache location                  Local disk: \"{}\"\n",
            dir.display()
        )
    };
    let ask = format!(
        "env SCCACHE_DIR={} SCCACHE_CACHE_SIZE=30G sccache --show-stats",
        want.display()
    );
    let other = Path::new("/var/cache/elsewhere");
    let (_, out) = run(&c, &good().reply(&ask, &stats(other)), &["doctor"]);
    let l = line(&out, "sccache");
    assert!(
        l.starts_with('!') && l.contains("serves /var/cache/elsewhere") && l.contains(&want.display().to_string()),
        "{out}"
    );
    assert!(
        l.ends_with("→ sccache --stop-server (the next build starts it there)"),
        "{out}"
    );
    let (_, out) = run(&c, &good().reply(&ask, &stats(&want)), &["doctor"]);
    assert!(!out.contains(" sccache — "), "{out}");
}

#[test]
fn an_agent_only_role_adds_no_harness_row_and_a_missing_harness_stays_red() {
    let (c, _) = setup("doc-agent", "claude");
    let text = std::fs::read_to_string(&c.config).unwrap().replacen(
        "[serve]",
        "[fleet.demo.role.rev]\nagent = \"antigravity-acp\"\n\n[serve]",
        1,
    );
    std::fs::write(&c.config, text).unwrap();
    let r = good().once("which claude", 1, "");
    let (code, out) = run(&c, &r, &["doctor"]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.lines().any(|l| l == "✗ harness — claude on PATH → install claude"),
        "{out}"
    );
    let rows: Vec<_> = out.lines().filter(|l| l.contains(" harness — ")).collect();
    assert_eq!(rows.len(), 1, "{out}");
}

#[test]
fn an_explore_fleet_shows_its_recipe_row() {
    let (c, d) = setup("doc-explore", "claude");
    assert!(!run(&c, &good(), &["doctor"]).1.contains(" explore demo — "));
    let own = std::fs::read_to_string(&c.config).unwrap()
        + "\n[fleet.demo.job.explore]\nevery = \"1h\"\ntitle = \"explore\"\nbody = \"b\"\nrole = \"impl\"\n";
    std::fs::write(&c.config, own).unwrap();
    let (code, out) = run(&c, &good(), &["doctor"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        line(&out, "explore demo"),
        "! explore demo — no explore recipe at origin/staging → add a ## Explore block to .drover/verify.md (docs/architecture/explore/shapes.md)"
    );
    let show = format!(
        "git -C {} show origin/staging:.drover/verify.md",
        d.join("local").display()
    );
    let block = |start: &str| {
        format!("## Explore\n\n```toml\nkind = \"web\"\nseed = \"true\"\nstart = \"{start}\"\nurl = \"/\"\n```\n")
    };
    let (_, out) = run(
        &c,
        &good().once(&show, 0, &block("app --port $EXPLORE_PORT")),
        &["doctor"],
    );
    assert_eq!(
        line(&out, "explore demo"),
        "✓ explore demo — web recipe at origin/staging"
    );
    let live = c.state.parent().unwrap().display().to_string();
    let (_, out) = run(
        &c,
        &good().once(&show, 0, &block(&format!("app --state {live}"))),
        &["doctor"],
    );
    let l = line(&out, "explore demo");
    assert!(
        l.starts_with(&format!(
            "! explore demo — REFUSED EXPLORE_UNSAFE: the ## Explore recipe names the live folder {live}"
        )),
        "{l}"
    );
}

struct ForgeGit(Fake);

impl Runner for ForgeGit {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        if prog == "git" {
            return Real.run(prog, args);
        }
        self.0.run(prog, args)
    }
}

#[test]
fn doctor_lists_a_fleet_still_legacy_until_its_integration_head_has_agents_instructions() {
    let row = |files: &[(&str, &str)], name: &str| {
        let repo = crate::promote::setup_local_repo(name, files);
        let conf = crate::promote::local_config(&repo.forge, &repo.work, "", "");
        let c = ctx(&repo.dir, &conf);
        let (_, out) = run(&c, &ForgeGit(Fake::default()), &["doctor"]);
        let line = out
            .lines()
            .find(|l| l.contains("instructions sendmeter"))
            .map(String::from);
        (repo, c, line)
    };
    let (repo, c, legacy) = row(&[("AGENTS.md", "a\n"), ("CLAUDE.md", "c\n")], "instr-legacy");
    assert_eq!(
        legacy.as_deref(),
        Some("! instructions sendmeter — legacy (AGENTS.md, CLAUDE.md; no .agents/instructions.md on staging) → its move issue's PR writes .agents/instructions.md; its sessions load its files until its move issue is filed (remove-by: 2027-01-31)")
    );
    let g = |a: &[&str]| {
        assert!(Command::new("git")
            .arg("-C")
            .arg(&repo.work)
            .args(a)
            .status()
            .unwrap()
            .success());
    };
    std::fs::create_dir_all(repo.work.join(".agents")).unwrap();
    std::fs::write(repo.work.join(".agents/instructions.md"), "# sendmeter\n").unwrap();
    g(&["add", "."]);
    g(&["commit", "-qm", "move"]);
    g(&["push", "-q", "origin", "staging"]);
    let (_, out) = run(&c, &ForgeGit(Fake::default()), &["doctor"]);
    assert!(!out.contains("instructions sendmeter"), "{out}");
    let (_, _, none) = row(&[], "instr-none");
    assert_eq!(none, None, "a repo with no agent files is not Legacy");
}

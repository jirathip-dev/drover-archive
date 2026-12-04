mod common;
use common::*;
use drover::events::read;
use drover::runner::{Out, Runner};
use drover::Ctx;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const ENDPOINT: &str = "https://0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com";
const BUCKET: &str = "herd-backup";
const ID: &str = "AKIDTEST0001ABCD";
const SECRET: &str = "SECRETTEST0002abcdefgh";
const SSEC: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";
const RECIPIENT: &str = "age1ql3z7hjy54pw3hyww5ayyfg7zqgvc7w3j2elw8zmrj2kg5sfn9aqmcac8p";
const PAGE: usize = 5;

fn config() -> String {
    format!("{CONFIG}\n[backup]\nbucket = \"{BUCKET}\"\nendpoint = \"{ENDPOINT}\"\nage_recipient = \"{RECIPIENT}\"\n")
}

fn epoch(s: &str) -> u64 {
    drover::usage::epoch(s).unwrap()
}

fn iso(t: u64) -> String {
    let s = t % 86_400;
    let day = drover::lesson::ymd(t / 86_400);
    format!("{day}T{:02}:{:02}:{:02}.000Z", s / 3600, s % 3600 / 60, s % 60)
}

fn sha(b: &[u8]) -> String {
    drover::devices::sha256(b)
}

fn out(code: i32, stdout: &str) -> Out {
    Out {
        code,
        stdout: stdout.into(),
        stderr: String::new(),
    }
}

fn decode(s: &str) -> String {
    let mut v = vec![];
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            v.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            v.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(v).unwrap()
}

#[derive(Default)]
struct Cloud {
    fake: Fake,
    objects: Mutex<BTreeMap<String, (Vec<u8>, u64)>>,
    at: Mutex<u64>,
    calls: Mutex<Vec<String>>,
    stdin: Mutex<Vec<String>>,
    fail: Mutex<Option<String>>,
}

impl Cloud {
    fn new(at: u64) -> Cloud {
        let c = Cloud::default();
        *c.at.lock().unwrap() = at;
        c
    }
    fn put(&self, key: &str, bytes: &[u8], at: u64) {
        self.objects.lock().unwrap().insert(key.into(), (bytes.to_vec(), at));
    }
    fn keys(&self, prefix: &str) -> Vec<String> {
        let o = self.objects.lock().unwrap();
        o.keys().filter(|k| k.starts_with(prefix)).cloned().collect()
    }
    fn object(&self, key: &str) -> Vec<u8> {
        self.objects.lock().unwrap()[key].0.clone()
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
    fn flag<'a>(args: &'a [String], f: &str) -> Option<&'a str> {
        let i = args.iter().position(|a| a == f)?;
        args.get(i + 1).map(String::as_str)
    }
    fn curl(&self, args: &[String], input: &str) -> anyhow::Result<Out> {
        assert_eq!(Self::flag(args, "-K"), Some("-"), "{args:?}");
        assert_eq!(Self::flag(args, "--aws-sigv4"), Some("aws:amz:auto:s3"));
        assert_eq!(input, format!("user = \"{ID}:{SECRET}\"\n"));
        if let Some(body) = self.fail.lock().unwrap().clone() {
            return Ok(out(22, &body));
        }
        let url = args.last().unwrap();
        let rest = url.strip_prefix(&format!("{ENDPOINT}/{BUCKET}")).unwrap();
        if let Some(q) = rest.strip_prefix('?') {
            let p: BTreeMap<_, _> = q.split('&').filter_map(|kv| kv.split_once('=')).collect();
            assert_eq!(p["list-type"], "2");
            let (prefix, after) = (decode(p["prefix"]), p.get("continuation-token").map(|t| decode(t)));
            let o = self.objects.lock().unwrap();
            let all: Vec<_> = o
                .iter()
                .filter(|(k, _)| k.starts_with(&prefix) && after.as_ref().is_none_or(|a| *k > a))
                .collect();
            let page = &all[..all.len().min(PAGE)];
            let mut xml = format!("<ListBucketResult><IsTruncated>{}</IsTruncated>", all.len() > PAGE);
            if all.len() > PAGE {
                xml += &format!(
                    "<NextContinuationToken>{}</NextContinuationToken>",
                    page.last().unwrap().0
                );
            }
            for (k, (b, at)) in page {
                xml += &format!(
                    "<Contents><Key>{k}</Key><LastModified>{}</LastModified><Size>{}</Size></Contents>",
                    iso(*at),
                    b.len()
                );
            }
            return Ok(out(0, &(xml + "</ListBucketResult>")));
        }
        let key = rest.strip_prefix('/').unwrap();
        if Self::flag(args, "-X") == Some("DELETE") {
            self.objects.lock().unwrap().remove(key);
        } else if let Some(f) = Self::flag(args, "-T") {
            let b = std::fs::read(f).unwrap();
            assert_eq!(
                Self::flag(args, "-H"),
                Some(&*format!("x-amz-content-sha256: {}", sha(&b)))
            );
            let at = *self.at.lock().unwrap();
            self.put(key, &b, at);
        } else if let Some(f) = Self::flag(args, "-o") {
            let Some((b, _)) = self.objects.lock().unwrap().get(key).cloned() else {
                return Ok(out(22, "<Error><Code>NoSuchKey</Code></Error>"));
            };
            std::fs::write(f, b).unwrap();
        }
        Ok(out(0, ""))
    }
    fn age(args: &[String]) -> anyhow::Result<Out> {
        let (to, from) = (Self::flag(args, "-o").unwrap(), args.last().unwrap());
        let b = std::fs::read(from).unwrap();
        let b = if args[0] == "-r" {
            assert_eq!(args[1], RECIPIENT);
            [b"AGE[".as_slice(), &b, b"]"].concat()
        } else {
            assert!(Path::new(Self::flag(args, "-i").unwrap()).exists());
            b.strip_prefix(b"AGE[").unwrap().strip_suffix(b"]").unwrap().to_vec()
        };
        std::fs::write(to, b).unwrap();
        Ok(out(0, ""))
    }
    fn litestream(args: &[String], input: &str) -> anyhow::Result<Out> {
        assert!(
            input.contains(&format!("export DROVER_BACKUP_SSE_C_KEY='{SSEC}'")),
            "{input}"
        );
        assert!(
            input.contains(&format!("export LITESTREAM_ACCESS_KEY_ID='{ID}'")),
            "{input}"
        );
        if args.iter().any(|a| a == "replicate") {
            let log = &args[3];
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(log).unwrap();
            std::io::Write::write_all(&mut f, b"litestream: replicating\n").unwrap();
            return Ok(out(1, ""));
        }
        let (to, live) = (Self::flag(args, "-o").unwrap(), args.last().unwrap());
        let c = rusqlite::Connection::open(live).unwrap();
        c.execute("VACUUM INTO ?1", [to]).unwrap();
        Ok(out(0, ""))
    }
}

impl Runner for Cloud {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.run_in(prog, args, "")
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        self.calls.lock().unwrap().push(format!("{prog} {}", args.join(" ")));
        self.stdin.lock().unwrap().push(input.into());
        let lite = prog == "sh" && args.get(1).is_some_and(|s| s.contains("exec litestream"));
        match prog {
            "curl" => self.curl(args, input),
            "age" if args[0] == "--version" => Ok(out(0, "v1.2.1\n")),
            "age" => Self::age(args),
            "litestream" => Ok(out(0, "v0.5.19\n")),
            "pkill" => Ok(out(1, "")),
            _ if lite => Self::litestream(args, input),
            _ => self.fake.run_in(prog, args, input),
        }
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, _: std::time::Duration) -> anyhow::Result<Out> {
        self.run_in(prog, args, input)
    }
    fn sleep(&self, secs: u64) {
        self.calls.lock().unwrap().push(format!("sleep {secs}"));
    }
}

/// Real curl (against a listener that never answers); everything else as `Cloud`.
struct Hang(Cloud);

impl Runner for Hang {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.run_in(prog, args, "")
    }
    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        self.run_for(prog, args, input, std::time::Duration::from_secs(60))
    }
    fn run_for(&self, prog: &str, args: &[String], input: &str, limit: std::time::Duration) -> anyhow::Result<Out> {
        if prog == "curl" {
            self.0.calls.lock().unwrap().push(format!("curl {}", args.join(" ")));
            return drover::runner::Real.run_for(prog, args, input, limit);
        }
        self.0.run_in(prog, args, input)
    }
    fn sleep(&self, secs: u64) {
        self.0.sleep(secs);
    }
}

fn setup(name: &str, now: u64) -> Ctx {
    let c = ctx(&tmpdir(name), &config());
    secret_file(&c, "R2_ACCESS_KEY_ID", ID, 0o600);
    secret_file(&c, "R2_SECRET_ACCESS_KEY", SECRET, 0o600);
    secret_file(&c, "R2_SSEC_KEY", SSEC, 0o600);
    Ctx { now, ..c }
}

fn kinds(c: &Ctx, kind: &str) -> Vec<drover::events::Event> {
    read(&c.state)
        .unwrap()
        .to_vec()
        .into_iter()
        .filter(|e| e.kind == kind)
        .collect()
}

fn files(d: &Path, all: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(d).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            files(&p, all);
        } else {
            all.push(p);
        }
    }
}

fn no_secret_anywhere(c: &Ctx, r: &Cloud) {
    let root = c.config.parent().unwrap().parent().unwrap();
    let secrets = c.config.with_file_name("secrets");
    let mut all = vec![];
    files(root, &mut all);
    for f in all.iter().filter(|f| !f.starts_with(&secrets)) {
        let b = std::fs::read(f).unwrap_or_default();
        for s in [ID, SECRET, SSEC] {
            assert!(!b.windows(s.len()).any(|w| w == s.as_bytes()), "{s} in {}", f.display());
        }
    }
    for call in r.calls() {
        for s in [ID, SECRET, SSEC] {
            assert!(!call.contains(s), "{s} in argv: {call}");
        }
    }
}

#[test]
fn no_backup_table_runs_nothing_and_doctor_says_off() {
    let c = ctx(&tmpdir("backup-off"), CONFIG);
    let r = Cloud::new(c.now);
    let (code, o) = run(&c, &r, &["backup", "status"]);
    assert_eq!(
        (code, o.as_str()),
        (0, "backup is off: no [backup] in fleet.toml (docs/backup.md)\n")
    );
    assert_eq!(run(&c, &r, &["backup", "install"]).0, 1);
    let (_, o) = run(&c, &r, &["housekeep", "--only", "backup"]);
    assert!(!o.contains("backup"), "{o}");
    let (_, doctor) = run(&c, &r, &["doctor"]);
    assert!(
        doctor.lines().any(|l| l == "✓ backup — off: no [backup] in fleet.toml"),
        "{doctor}"
    );
    assert!(!r
        .calls()
        .iter()
        .any(|l| ["curl", "age", "litestream"].iter().any(|p| l.starts_with(p))));
}

#[test]
fn a_key_in_the_backup_table_is_refused_and_the_public_values_pass() {
    let ok = drover::config::Config::parse(&config()).unwrap();
    let b = ok.backup.unwrap();
    assert_eq!((b.keep_daily, b.keep_weekly, b.sync_interval.as_str()), (7, 4, "1m"));
    assert_eq!(b.sse_c_key, "secret:R2_SSEC_KEY");
    let raw = config() + &format!("access_key = \"{ID}\"\n");
    let e = drover::config::Config::parse(&raw).unwrap_err();
    assert!(format!("{e:#}").contains("backup.access_key: `secret:<NAME>`"), "{e:#}");
    let e = drover::config::Config::parse(&config().replace(RECIPIENT, "AGE-SECRET-KEY-1QQQ")).unwrap_err();
    assert!(format!("{e:#}").contains("age_recipient"), "{e:#}");
}

#[test]
fn install_writes_the_litestream_config_and_job_with_no_secret() {
    let c = setup("backup-install", 1_000_000);
    let r = Cloud::new(c.now);
    let (code, o) = run(&c, &r, &["backup", "install", "--no-load"]);
    assert_eq!(code, 0, "{o}");
    let yml = std::fs::read_to_string(drover::backup::yml_path(&c)).unwrap();
    for want in [
        "type: s3",
        &format!("bucket: \"{BUCKET}\""),
        "path: stream",
        &format!("endpoint: \"{ENDPOINT}\""),
        "sync-interval: 1m",
        "sse-customer-algorithm: AES256",
        "sse-customer-key: ${DROVER_BACKUP_SSE_C_KEY}",
    ] {
        assert!(yml.contains(want), "{want}: {yml}");
    }
    let job = c.home.join(if cfg!(target_os = "macos") {
        "Library/LaunchAgents/dev.drover.backup.plist"
    } else {
        ".config/systemd/user/dev.drover.backup.service"
    });
    let job = std::fs::read_to_string(job).unwrap();
    assert!(
        job.contains("backup") && job.contains("stream") && job.contains("backup.log"),
        "{job}"
    );
    let e = &kinds(&c, "backup-install")[0];
    assert_eq!(e.str("by"), Some("owner"));
    assert_eq!(
        run(&c, &r, &["backup", "install", "--no-load"])
            .1
            .matches("= already")
            .count(),
        2
    );
    no_secret_anywhere(&c, &r);
}

#[test]
fn stream_hands_the_keys_to_litestream_only_through_its_environment_and_restarts_with_backoff() {
    let c = setup("backup-stream", 1_000_000);
    let r = Cloud::new(c.now);
    let (code, o) = run(&c, &r, &["backup", "stream", "--runs", "3"]);
    assert_eq!(code, 0, "{o}");
    assert_eq!(o.matches("litestream exited 1").count(), 3, "{o}");
    let calls = r.calls();
    let replicate: Vec<_> = calls
        .iter()
        .filter(|l| l.starts_with("sh -c") && l.contains(" replicate -config "))
        .collect();
    assert_eq!(replicate.len(), 3, "{calls:?}");
    assert_eq!(
        calls
            .iter()
            .filter(|l| l.starts_with("pkill -f litestream replicate"))
            .count(),
        3
    );
    let sleeps: Vec<_> = calls.iter().filter(|l| l.starts_with("sleep ")).collect();
    assert_eq!(sleeps, ["sleep 5", "sleep 10", "sleep 20"]);
    let log = std::fs::read_to_string(drover::backup::log(&c)).unwrap();
    assert_eq!(log.matches("replicating").count(), 3);
    no_secret_anywhere(&c, &r);

    secret_file(&c, "R2_SSEC_KEY", "c2hvcnQ=", 0o600);
    let r = Cloud::new(c.now);
    let (_, o) = run(&c, &r, &["backup", "stream", "--runs", "1"]);
    assert!(o.contains("the SSE-C key is base64 of 32 random bytes"), "{o}");
    assert!(!r.calls().iter().any(|l| l.contains("replicate")), "{:?}", r.calls());
}

#[test]
fn a_snapshot_is_compressed_encrypted_uploaded_and_kept_seven_daily_and_four_weekly() {
    let sun = epoch("2026-12-06T03:00:00Z");
    let c = setup("backup-snap", sun);
    let r = Cloud::new(sun);
    for d in 20..30 {
        r.put(
            &format!("snapshots/daily/state-202611{d}-030000.db.gz.age"),
            b"old",
            sun - 86_400 * 7,
        );
    }
    for d in ["01", "08", "15", "22", "29"] {
        r.put(
            &format!("snapshots/weekly/state-202611{d}-030000.db.gz.age"),
            b"old",
            sun - 86_400 * 7,
        );
    }
    run(&c, &r, &["backup", "install", "--no-load"]);
    let (code, o) = run(&c, &r, &["backup", "snapshot"]);
    assert_eq!(code, 0, "{o}");
    let key = "snapshots/daily/state-20261206-030000.db.gz.age";
    let daily = r.keys("snapshots/daily/");
    assert_eq!(daily.len(), 7, "{daily:?}");
    assert_eq!(daily.last().map(String::as_str), Some(key));
    assert_eq!(
        daily.first().map(String::as_str),
        Some("snapshots/daily/state-20261124-030000.db.gz.age")
    );
    let weekly = r.keys("snapshots/weekly/");
    assert_eq!(
        weekly,
        [
            "snapshots/weekly/state-20261115-030000.db.gz.age",
            "snapshots/weekly/state-20261122-030000.db.gz.age",
            "snapshots/weekly/state-20261129-030000.db.gz.age",
            "snapshots/weekly/state-20261206-030000.db.gz.age",
        ]
    );
    let b = r.object(key);
    let inner = b.strip_prefix(b"AGE[").unwrap().strip_suffix(b"]").unwrap();
    let mut db = vec![];
    std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(inner), &mut db).unwrap();
    assert!(db.starts_with(b"SQLite format 3\0"));
    let e = &kinds(&c, "backup-snapshot")[0];
    assert_eq!(e.str("key"), Some(key));
    assert_eq!(e.str("sha256"), Some(sha(&b).as_str()));
    assert_eq!(e.val("size").as_u64(), Some(b.len() as u64));
    assert_eq!(e.val("deleted").as_array().map(Vec::len), Some(6));
    assert_eq!(
        std::fs::read_dir(c.state.with_file_name("backup-tmp")).unwrap().count(),
        0
    );
    no_secret_anywhere(&c, &r);

    let c = Ctx { now: sun + 3600, ..c };
    run(&c, &r, &["housekeep", "--only", "backup"]);
    assert_eq!(kinds(&c, "backup-snapshot").len(), 1, "not again within 23 h");
    let c = Ctx { now: sun + 86_400, ..c };
    *r.at.lock().unwrap() = c.now;
    run(&c, &r, &["housekeep", "--only", "backup"]);
    assert_eq!(kinds(&c, "backup-snapshot").len(), 2);
    assert_eq!(r.keys("snapshots/weekly/").len(), 4, "a Monday adds no weekly");
}

#[test]
fn status_check_and_doctor_report_a_stale_backup_once_per_state() {
    let t = epoch("2026-11-04T12:00:00Z");
    let c = setup("backup-stale", t);
    let r = Cloud::new(t);
    run(&c, &r, &["backup", "install", "--no-load"]);
    run(&c, &r, &["backup", "snapshot"]);
    r.put("stream/ltx/0/0000000000000001-0000000000000001.ltx", b"ltx", t);
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let (code, o) = run(&c, &r, &["backup", "status"]);
    assert_eq!(code, 0, "{o}");
    assert!(
        o.contains("stream: job dev.drover.backup not loaded · last upload 0s ago · every 1m"),
        "{o}"
    );
    assert!(
        o.contains("snapshot: last 0s ago · 0.0 MB · snapshots/daily/state-20261104-120000.db.gz.age"),
        "{o}"
    );
    assert!(
        o.contains("daily (1 of 7):\n  snapshots/daily/state-20261104-120000.db.gz.age"),
        "{o}"
    );
    assert!(
        o.contains("weekly (0 of 4):") && o.contains("restore test: never"),
        "{o}"
    );
    assert!(
        drover::backup::doctor(&c, &cfg, &r).contains(&"✓ backup — stream fresh · last snapshot 0s ago".to_string())
    );

    let c = Ctx { now: t + 11 * 60, ..c };
    let (code, o) = run(&c, &r, &["backup", "status"]);
    assert_eq!(code, 1);
    assert!(o.contains("stale: stream quiet: last upload 11m ago"), "{o}");
    let rows = drover::backup::doctor(&c, &cfg, &r);
    assert!(
        rows.contains(&"✗ backup — stream quiet: last upload 11m ago → drover backup status".to_string()),
        "{rows:?}"
    );
    assert!(rows.contains(&"✓ litestream — v0.5.19".to_string()) && rows.contains(&"✓ age — on PATH".to_string()));
    run(&c, &r, &["check"]);
    run(
        &Ctx {
            now: c.now + 300,
            ..c.clone()
        },
        &r,
        &["check"],
    );
    let stale = kinds(&c, "backup-stale");
    assert_eq!(stale.len(), 1, "once per state");
    assert_eq!(stale[0].str("reason"), Some("stream quiet: last upload 11m ago"));

    r.put(
        "stream/ltx/0/0000000000000002-0000000000000002.ltx",
        b"ltx",
        c.now + 280,
    );
    let c = Ctx { now: c.now + 300, ..c };
    drover::backup::watch(&c, &cfg, &r, &mut std::io::sink()).unwrap();
    drover::backup::watch(&c, &cfg, &r, &mut std::io::sink()).unwrap();
    assert_eq!(kinds(&c, "backup-fresh").len(), 1);

    let c = Ctx {
        now: t + 27 * 3600,
        ..c
    };
    r.put("stream/ltx/0/0000000000000003-0000000000000003.ltx", b"ltx", c.now);
    let rows = drover::backup::doctor(&c, &cfg, &r);
    assert!(
        rows.iter()
            .any(|l| l.starts_with("✗ backup — no snapshot in 26 h: last 27h ago → drover backup status")),
        "{rows:?}"
    );
    drover::backup::watch(&c, &cfg, &r, &mut std::io::sink()).unwrap();
    assert_eq!(kinds(&c, "backup-stale").len(), 2);

    let lone = setup("backup-tools", t);
    let rows = drover::backup::doctor(&lone, &cfg, &Fake::default());
    assert!(
        rows.iter()
            .any(|l| l.starts_with("✗ litestream — missing → brew install litestream")),
        "{rows:?}"
    );
    assert!(
        rows.contains(&"✗ age — missing → brew install age".to_string()),
        "{rows:?}"
    );
    assert!(
        rows.contains(&"✗ backup — never installed → drover backup install → drover backup status".to_string()),
        "{rows:?}"
    );
    let old = Fake::default().reply("litestream version", "v0.5.3\n");
    let rows = drover::backup::doctor(&lone, &cfg, &old);
    assert!(
        rows.iter()
            .any(|l| l.starts_with("✗ litestream — v0.5.3 is older than v0.5.19")),
        "{rows:?}"
    );
}

#[test]
fn the_restore_test_checks_the_stream_copy_and_the_snapshot_sha256() {
    let t = epoch("2026-11-04T12:00:00Z");
    let c = setup("backup-test", t);
    let r = Cloud::new(t);
    run(&c, &r, &["backup", "install", "--no-load"]);
    run(&c, &r, &["backup", "snapshot"]);
    let (code, o) = run(&c, &r, &["backup", "test"]);
    assert_eq!(code, 0, "{o}");
    let ok = &kinds(&c, "backup-restore-ok")[0];
    assert_eq!(
        ok.str("snapshot"),
        Some("snapshots/daily/state-20261104-120000.db.gz.age")
    );
    assert!(ok.val("stream_rows").as_u64().unwrap() > 0);
    assert!(r.calls().iter().any(|l| l.contains(" restore -config ")));

    r.put("snapshots/daily/state-20261104-120000.db.gz.age", b"tampered", t);
    let (code, o) = run(&c, &r, &["backup", "test"]);
    assert_eq!(code, 1, "{o}");
    let why = kinds(&c, "backup-restore-failed")[0].str("reason").unwrap().to_string();
    assert!(
        why.starts_with("snapshots/daily/state-20261104-120000.db.gz.age: sha256 "),
        "{why}"
    );
    assert_eq!(run(&c, &r, &["backup", "test"]).0, 1);
    let failed = kinds(&c, "backup-restore-failed");
    let pushed: Vec<bool> = failed.iter().map(drover::events::Event::is_push).collect();
    assert_eq!(pushed, [true, false], "both logged, one pushed");
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let rows = drover::backup::doctor(&c, &cfg, &r);
    assert!(
        rows.iter()
            .any(|l| l.starts_with("✗ backup restore test — failed 0s ago: snapshots/daily/")),
        "{rows:?}"
    );

    let c = Ctx {
        now: t + 6 * 86_400,
        ..c
    };
    *r.at.lock().unwrap() = c.now;
    run(&c, &r, &["housekeep", "--only", "backup"]);
    assert_eq!(kinds(&c, "backup-restore-ok").len(), 1, "weekly, not daily");
    let c = Ctx {
        now: t + 7 * 86_400 + 60,
        ..c
    };
    *r.at.lock().unwrap() = c.now;
    run(&c, &r, &["housekeep", "--only", "backup"]);
    assert_eq!(kinds(&c, "backup-restore-ok").len(), 2);
    let ok: Vec<bool> = kinds(&c, "backup-restore-ok")
        .iter()
        .map(drover::events::Event::is_push)
        .collect();
    assert_eq!(ok, [false, true], "the recovery pushes, a plain ok does not");
    assert_eq!(kinds(&c, "backup-snapshot").len(), 3);
    no_secret_anywhere(&c, &r);
}

#[test]
fn restore_refuses_the_live_state_db_and_restores_a_snapshot_copy() {
    let t = epoch("2026-11-04T12:00:00Z");
    let c = setup("backup-restore", t);
    let r = Cloud::new(t);
    run(&c, &r, &["backup", "install", "--no-load"]);
    run(&c, &r, &["backup", "snapshot"]);
    let live = drover::db::file(&c.state);
    for to in [live.clone(), PathBuf::from(format!("{}-wal", live.display()))] {
        let (code, o) = run(
            &c,
            &r,
            &["backup", "restore", "--from", "stream", "--to", to.to_str().unwrap()],
        );
        assert_ne!(code, 0);
        assert!(o.contains("RESTORE_LIVE"), "{o}");
    }
    let dotted = c.state.with_file_name("../state/state.db");
    let (_, o) = run(
        &c,
        &r,
        &[
            "backup",
            "restore",
            "--from",
            "snapshot",
            "--to",
            dotted.to_str().unwrap(),
        ],
    );
    assert!(o.contains("RESTORE_LIVE"), "{o}");
    assert!(!r.calls().iter().any(|l| l.contains(" restore -config ")));

    let dir = c.config.parent().unwrap().parent().unwrap();
    let to = dir.join("copy.db");
    let (code, o) = run(
        &c,
        &r,
        &["backup", "restore", "--from", "snapshot", "--to", to.to_str().unwrap()],
    );
    assert_ne!(code, 0);
    assert!(o.contains("--identity"), "{o}");
    let id = dir.join("off-host.key");
    std::fs::write(&id, "AGE-SECRET-KEY-TEST").unwrap();
    let args = [
        "backup",
        "restore",
        "--from",
        "snapshot",
        "--identity",
        id.to_str().unwrap(),
        "--to",
        to.to_str().unwrap(),
    ];
    let (code, o) = run(&c, &r, &args);
    assert_eq!(code, 0, "{o}");
    assert!(
        o.contains("matches the logged one") && o.contains("integrity ok"),
        "{o}"
    );
    let (code, o) = run(&c, &r, &args);
    assert_ne!(code, 0);
    assert!(o.contains("exists"), "{o}");

    let to = dir.join("stream.db");
    let (code, o) = run(
        &c,
        &r,
        &["backup", "restore", "--from", "stream", "--to", to.to_str().unwrap()],
    );
    assert_eq!(code, 0, "{o}");
    assert!(o.contains("restored stream"), "{o}");
}

#[test]
fn an_r2_error_that_echoes_a_key_reaches_no_event_or_output() {
    let t = epoch("2026-11-04T12:00:00Z");
    let c = setup("backup-scrub", t);
    let r = Cloud::new(t);
    run(&c, &r, &["backup", "install", "--no-load"]);
    let body = format!(
        "<Error><Code>SignatureDoesNotMatch</Code><AWSAccessKeyId>{ID}</AWSAccessKeyId><Key>{SECRET}</Key></Error>"
    );
    *r.fail.lock().unwrap() = Some(body);
    let (code, o) = run(&c, &r, &["backup", "snapshot"]);
    assert_eq!(code, 1, "{o}");
    assert!(
        o.contains("SignatureDoesNotMatch") && o.contains("***") && !o.contains(ID) && !o.contains(SECRET),
        "{o}"
    );
    let failed = &kinds(&c, "backup-snapshot-failed")[0];
    assert!(!failed.str("reason").unwrap().contains(ID));
    let (_, o) = run(&c, &r, &["backup", "status"]);
    assert!(!o.contains(ID) && !o.contains(SECRET), "{o}");
    no_secret_anywhere(&c, &r);
}

#[test]
fn only_an_orchestrator_or_the_owner_runs_backup_other_than_status() {
    let d = tmpdir("backup-hook");
    std::fs::write(d.join("fleet.toml"), config()).unwrap();
    let run = |lane: &str, cmd: &str| hook_in(&d, lane, "Bash", &serde_json::json!({"command": cmd}));
    for cmd in [
        "drover backup install",
        "drover backup restore --from stream --to /tmp/x.db",
        "drover backup snapshot",
    ] {
        assert_eq!(run("sendmeter:-:orchestrator", cmd), "", "{cmd}");
        let out = run("sendmeter:12:impl", cmd);
        assert!(
            out.contains("REFUSED ORCHESTRATOR_ONLY") && out.contains("drover backup"),
            "{cmd}: {out}"
        );
    }
    assert!(!run("sendmeter:12:impl", "drover backup status").contains("REFUSED"));
}

#[test]
fn check_gives_up_on_a_hanging_r2_and_raises_no_stale() {
    let hung = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = hung.local_addr().unwrap().port();
    let t = epoch("2026-11-04T12:00:00Z");
    let c = setup("backup-hang", t);
    let r = Hang(Cloud::new(t));
    let here = config().replace(ENDPOINT, &format!("https://127.0.0.1:{port}"));
    std::fs::write(&c.config, here).unwrap();
    run(&c, &r, &["backup", "install", "--no-load"]);
    let c = Ctx { now: t + 11 * 60, ..c };
    let t0 = std::time::Instant::now();
    run(&c, &r, &["check"]);
    let took = t0.elapsed();
    assert!(took < std::time::Duration::from_secs(20), "check took {took:?}");
    assert!(kinds(&c, "backup-stale").is_empty(), "unreachable is not stale");
    let lists: Vec<_> = r.0.calls().into_iter().filter(|l| l.starts_with("curl ")).collect();
    assert_eq!(lists.len(), 1, "one page: {lists:?}");
    assert!(lists[0].contains("--max-time 15 --connect-timeout 5"), "{lists:?}");
    let (code, o) = run(&c, &r, &["backup", "status"]);
    assert_eq!(code, 1, "{o}");
    assert!(o.contains("· R2 unreachable: curl ") && o.contains("exit 28"), "{o}");
    assert!(o.contains("daily: not listed: R2 unreachable"), "{o}");
    assert!(kinds(&c, "backup-stale").is_empty());
    drop(hung);
}

#[test]
fn r2_unreachable_neither_raises_nor_clears_backup_stale() {
    let t = epoch("2026-11-04T12:00:00Z");
    let c = setup("backup-unknown", t);
    let r = Cloud::new(t);
    run(&c, &r, &["backup", "install", "--no-load"]);
    run(&c, &r, &["backup", "snapshot"]);
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let c = Ctx { now: t + 11 * 60, ..c };
    *r.fail.lock().unwrap() = Some("<Error><Code>InternalError</Code></Error>".into());
    drover::backup::watch(&c, &cfg, &r, &mut std::io::sink()).unwrap();
    assert!(kinds(&c, "backup-stale").is_empty());
    let (code, o) = run(&c, &r, &["backup", "status"]);
    assert_eq!(code, 1, "{o}");
    assert!(o.contains("· R2 unreachable: curl "), "{o}");
    assert!(!o.contains("stale:"), "{o}");
    let rows = drover::backup::doctor(&c, &cfg, &r);
    assert!(
        rows.iter()
            .any(|l| l.starts_with("✗ backup — stream unknown, R2 unreachable: ")),
        "{rows:?}"
    );

    *r.fail.lock().unwrap() = None;
    drover::backup::watch(&c, &cfg, &r, &mut std::io::sink()).unwrap();
    assert_eq!(kinds(&c, "backup-stale").len(), 1, "quiet once R2 answers");
    let c = Ctx { now: c.now + 300, ..c };
    *r.fail.lock().unwrap() = Some("<Error><Code>InternalError</Code></Error>".into());
    drover::backup::watch(&c, &cfg, &r, &mut std::io::sink()).unwrap();
    assert!(kinds(&c, "backup-fresh").is_empty(), "unknown does not clear it");
    *r.fail.lock().unwrap() = None;
    r.put("stream/ltx/0/0000000000000009-0000000000000009.ltx", b"ltx", c.now);
    drover::backup::watch(&c, &cfg, &r, &mut std::io::sink()).unwrap();
    assert_eq!(kinds(&c, "backup-fresh").len(), 1);
}

#[test]
fn a_failing_snapshot_pushes_once_and_its_recovery_once() {
    let t = epoch("2026-11-04T12:00:00Z");
    let c = setup("backup-fail-once", t);
    let r = Cloud::new(t);
    run(&c, &r, &["backup", "install", "--no-load"]);
    *r.fail.lock().unwrap() = Some("<Error><Code>InternalError</Code></Error>".into());
    assert_eq!(run(&c, &r, &["backup", "snapshot"]).0, 1);
    let c = Ctx { now: t + 3600, ..c };
    assert_eq!(run(&c, &r, &["backup", "snapshot"]).0, 1);
    let failed = kinds(&c, "backup-snapshot-failed");
    let pushed: Vec<bool> = failed.iter().map(drover::events::Event::is_push).collect();
    assert_eq!(pushed, [true, false], "both logged, one pushed");

    *r.fail.lock().unwrap() = None;
    let c = Ctx { now: t + 7200, ..c };
    *r.at.lock().unwrap() = c.now;
    assert_eq!(run(&c, &r, &["backup", "snapshot"]).0, 0);
    let c = Ctx { now: t + 86_400, ..c };
    *r.at.lock().unwrap() = c.now;
    assert_eq!(run(&c, &r, &["backup", "snapshot"]).0, 0);
    let ok = kinds(&c, "backup-snapshot-ok");
    assert_eq!(ok.len(), 1, "recovery once");
    assert!(ok[0].is_push());

    *r.fail.lock().unwrap() = Some("<Error><Code>InternalError</Code></Error>".into());
    let c = Ctx { now: t + 90_000, ..c };
    run(&c, &r, &["backup", "snapshot"]);
    assert!(
        kinds(&c, "backup-snapshot-failed").last().unwrap().is_push(),
        "a new failure pushes again"
    );
}

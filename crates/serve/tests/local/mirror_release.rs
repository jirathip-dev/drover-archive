use super::{g, local_cfg, seed};
use crate::common::*;
use drover::events::{read, Event};
use drover::runner::{Out, Runner};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

const FLEET: &str = "sendmeter";

struct Recorded {
    prog: String,
    args: Vec<String>,
    input: String,
}

impl Recorded {
    fn line(&self) -> String {
        format!("{} {}", self.prog, self.args.join(" "))
    }
}

struct MockReply {
    needle: String,
    out: Out,
}

struct ApiMirrorRunner {
    url_map: BTreeMap<String, PathBuf>,
    replies: Mutex<VecDeque<MockReply>>,
    api_calls: Mutex<Vec<Recorded>>,
    detached: Mutex<Vec<String>>,
}

impl ApiMirrorRunner {
    fn new(url_map: BTreeMap<String, PathBuf>) -> Self {
        ApiMirrorRunner {
            url_map,
            replies: Mutex::default(),
            api_calls: Mutex::default(),
            detached: Mutex::default(),
        }
    }

    fn queue(&self, needle: &str, code: i32, stdout: &str, stderr: &str) {
        self.replies.lock().unwrap().push_back(MockReply {
            needle: needle.to_string(),
            out: Out {
                code,
                stdout: stdout.to_string(),
                stderr: stderr.to_string(),
            },
        });
    }

    fn calls(&self) -> Vec<Recorded> {
        let g = self.api_calls.lock().unwrap();
        g.iter()
            .map(|r| Recorded {
                prog: r.prog.clone(),
                args: r.args.clone(),
                input: r.input.clone(),
            })
            .collect()
    }

    fn clear_calls(&self) {
        self.api_calls.lock().unwrap().clear();
    }

    fn rewrite(&self, args: &[String]) -> Vec<String> {
        args.iter()
            .map(|a| {
                self.url_map
                    .get(a)
                    .map_or_else(|| a.clone(), |p| p.to_string_lossy().into_owned())
            })
            .collect()
    }
}

impl Runner for ApiMirrorRunner {
    fn run(&self, prog: &str, args: &[String]) -> anyhow::Result<Out> {
        self.run_in(prog, args, "")
    }

    fn run_in(&self, prog: &str, args: &[String], input: &str) -> anyhow::Result<Out> {
        let is_git = prog == "git" || (prog == "env" && args.iter().any(|a| a == "git"));
        if is_git {
            let rewritten = self.rewrite(args);
            let mut c = Command::new(prog);
            if prog == "git" {
                c.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
            }
            c.args(&rewritten).env("GIT_TERMINAL_PROMPT", "0");
            return piped(&mut c, input);
        }
        let line = format!("{prog} {}", args.join(" "));
        self.api_calls.lock().unwrap().push(Recorded {
            prog: prog.to_string(),
            args: args.to_vec(),
            input: input.to_string(),
        });
        let mut q = self.replies.lock().unwrap();
        if let Some(pos) = q.iter().position(|r| line.contains(&r.needle)) {
            let hit = q.remove(pos).unwrap();
            return Ok(hit.out);
        }
        Ok(Out {
            code: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    }

    fn run_for(&self, prog: &str, args: &[String], input: &str, _limit: Duration) -> anyhow::Result<Out> {
        self.run_in(prog, args, input)
    }

    fn detach(&self, _exe: &str, args: &[String], _log: &Path) -> anyhow::Result<u32> {
        self.detached.lock().unwrap().push(args.join(" "));
        Ok(0)
    }
}

fn kinds(c: &drover::Ctx, kind: &str) -> Vec<Event> {
    read(&c.state)
        .unwrap_or_default()
        .iter()
        .filter(|e| e.kind == kind)
        .cloned()
        .collect()
}

fn setup_local_world(name: &str, extra_fleet: &str, mirrors_toml: &str) -> (PathBuf, drover::Ctx, PathBuf, PathBuf) {
    let d = tmpdir(name);
    let (origin, local, forge) = (d.join("origin"), d.join("local"), d.join("forge/app.git"));
    seed(&d, (&origin, &local), &[("README.md", "hello\n")], true);
    g(&local, &["checkout", "-B", "staging"]);
    g(&local, &["branch", "-f", "main", "HEAD"]);
    g(&d, &["init", "-q", "--bare", &forge.to_string_lossy()]);
    g(&local, &["remote", "set-url", "origin", &forge.to_string_lossy()]);
    g(&local, &["push", "-q", "origin", "staging", "main"]);
    let cfg = format!("{}{mirrors_toml}", local_cfg(&forge, &local, extra_fleet));
    let c = ctx(&d, &cfg);
    (d, c, forge, local)
}

fn write_local_release(d: &Path, tag: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = d.join("forge/releases").join(FLEET).join(tag);
    std::fs::create_dir_all(&dir).unwrap();
    for (name, body) in files {
        std::fs::write(dir.join(name), body).unwrap();
    }
    dir
}

fn write_secret(c: &drover::Ctx, name: &str, val: &str) {
    let sec_path = drover::secret::path(c, name);
    std::fs::create_dir_all(sec_path.parent().unwrap()).unwrap();
    std::fs::write(&sec_path, format!("{val}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&sec_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

#[test]
fn local_release_mirrors_to_github_with_prerelease_and_token() {
    let gh_url = "https://github.com/owner/app";
    let mirrors = format!(
        "\n[[fleet.{FLEET}.mirror]]\nname = \"github\"\nurl = \"{gh_url}\"\n\
         key = \"secret:GH_MIRROR_TOKEN\"\npublish_releases = true\n"
    );
    let (d, c, forge, _local) = setup_local_world("mirror-rel-gh", "\nrelease = \"local\"\n", &mirrors);
    let gh_bare = d.join("gh.git");
    g(&d, &["init", "-q", "--bare", &gh_bare.to_string_lossy()]);
    write_secret(&c, "GH_MIRROR_TOKEN", "ghp_secret_mirror_token");

    let staging_sha = g(&forge, &["rev-parse", "refs/heads/staging"]);
    let staging_tag = format!("build-staging-{}", &staging_sha[..7]);
    g(&forge, &["tag", &staging_tag, &staging_sha]);
    write_local_release(
        &d,
        &staging_tag,
        &[
            ("drover-aarch64-apple-darwin", "signed-bin"),
            ("SHA256SUMS", "deadbeef  drover-aarch64-apple-darwin\n"),
        ],
    );

    let r = ApiMirrorRunner::new(BTreeMap::from([(gh_url.to_string(), gh_bare.clone())]));
    r.queue("release view", 1, "", "release not found");
    r.queue(
        "release create",
        0,
        &format!("https://github.com/owner/app/releases/tag/{staging_tag}\n"),
        "",
    );

    let (code, out) = run(&c, &r, &["mirror", "push", FLEET]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        g(&gh_bare, &["rev-parse", &format!("refs/tags/{staging_tag}^{{commit}}")]),
        staging_sha
    );
    let calls = r.calls();
    assert_eq!(calls.len(), 2, "view then create: {}", calls.len());
    assert!(calls[0].line().contains("GH_TOKEN"), "{}", calls[0].line());
    assert_eq!(calls[0].input, "ghp_secret_mirror_token");
    assert!(calls[1].line().contains("release create"), "{}", calls[1].line());
    assert!(calls[1].line().contains(&staging_tag), "{}", calls[1].line());
    assert!(calls[1].line().contains("--prerelease"), "{}", calls[1].line());
    assert!(calls[1].line().contains("SHA256SUMS"), "{}", calls[1].line());
    assert!(calls[1].line().contains("drover-aarch64-apple-darwin"));
    assert_eq!(calls[1].input, "ghp_secret_mirror_token");

    let mirrored = kinds(&c, "release-mirrored");
    assert_eq!(mirrored.len(), 1, "{out}");
    assert_eq!(mirrored[0].str("mirror"), Some("github"));
    assert_eq!(mirrored[0].str("tag"), Some(staging_tag.as_str()));
    assert_eq!(
        mirrored[0].val("assets"),
        &json!(["SHA256SUMS", "drover-aarch64-apple-darwin"])
    );

    r.clear_calls();
    let (code, out) = run(&c, &r, &["mirror", "push", FLEET]);
    assert_eq!(code, 0, "{out}");
    assert!(r.calls().is_empty(), "already mirrored must skip gh calls");
}

#[test]
fn local_release_mirror_failure_logs_and_retries_idempotently() {
    let gh_url = "https://github.com/owner/app";
    let mirrors =
        format!("\n[[fleet.{FLEET}.mirror]]\nname = \"github\"\nurl = \"{gh_url}\"\npublish_releases = true\n");
    let (d, c, forge, local) = setup_local_world("mirror-rel-retry", "\nrelease = \"local\"\n", &mirrors);
    let gh_bare = d.join("gh.git");
    g(&d, &["init", "-q", "--bare", &gh_bare.to_string_lossy()]);

    let v_sha = g(&local, &["rev-parse", "staging"]);
    g(&local, &["tag", "-a", "v0.1.0", "-m", "Release v0.1.0", &v_sha]);
    g(&local, &["push", "-q", "origin", "v0.1.0"]);
    let v_dir = write_local_release(
        &d,
        "v0.1.0",
        &[
            ("shed-aarch64-apple-darwin", "signed-shed"),
            ("SHA256SUMS", "1111  shed-aarch64-apple-darwin\n"),
            ("SHA256SUMS.sig", "sig-bytes"),
        ],
    );

    let r = ApiMirrorRunner::new(BTreeMap::from([(gh_url.to_string(), gh_bare)]));
    r.queue("release view", 1, "", "release not found");
    r.queue("release create", 1, "", "HTTP 502 Bad Gateway");
    let (code, out) = run(&c, &r, &["mirror", "push", FLEET]);
    assert_eq!(code, 0, "mirror failure must not fail local release: {out}");
    let failed = kinds(&c, "release-mirror-failed");
    assert_eq!(failed.len(), 1, "{out}");
    assert_eq!(failed[0].str("tag"), Some("v0.1.0"));
    assert!(failed[0].str("error").unwrap_or_default().contains("502"));
    assert!(v_dir.join("shed-aarch64-apple-darwin").exists());
    assert!(v_dir.join("SHA256SUMS").exists());
    assert!(v_dir.join("SHA256SUMS.sig").exists());
    assert_eq!(g(&forge, &["rev-parse", "refs/tags/v0.1.0^{commit}"]), v_sha);

    r.clear_calls();
    r.queue(
        "release view",
        0,
        r#"{"url":"https://github.com/owner/app/releases/tag/v0.1.0","assets":[{"name":"SHA256SUMS"}]}"#,
        "",
    );
    r.queue("release upload", 0, "", "");
    let (code, out) = run(&c, &r, &["mirror", "push", FLEET]);
    assert_eq!(code, 0, "{out}");
    let retry_calls = r.calls();
    assert_eq!(retry_calls.len(), 2, "view then upload missing assets");
    let up = retry_calls[1].line();
    assert!(up.contains("release upload v0.1.0"), "{up}");
    assert!(up.contains("SHA256SUMS.sig"), "{up}");
    assert!(up.contains("shed-aarch64-apple-darwin"), "{up}");
    assert!(!up.contains("v0.1.0/SHA256SUMS "), "{up}");
    assert!(up.contains("--clobber") && !up.contains("--prerelease"), "{up}");
    assert_eq!(kinds(&c, "release-mirrored").len(), 1, "{out}");

    r.clear_calls();
    let (code, out) = run(&c, &r, &["mirror", "push", FLEET]);
    assert_eq!(code, 0, "{out}");
    assert!(r.calls().is_empty(), "idempotent after retry");
}

#[test]
fn publish_releases_refuses_public_leak_without_calling_github() {
    let gh_url = "https://github.com/owner/app";
    let mirrors = format!(
        "\n[[fleet.{FLEET}.mirror]]\nname = \"github\"\nurl = \"{gh_url}\"\n\
         public = true\npublish_releases = true\n"
    );
    let extra = "\nrelease = \"local\"\nprivate_names = [\"secretcorp\"]\n";
    let (d, c, _forge, local) = setup_local_world("mirror-rel-leak", extra, &mirrors);
    let gh_bare = d.join("gh.git");
    g(&d, &["init", "-q", "--bare", &gh_bare.to_string_lossy()]);

    let sha = g(&local, &["rev-parse", "staging"]);
    g(
        &local,
        &["tag", "-a", "v0.2.0", "-m", "Built for secretcorp internally", &sha],
    );
    g(&local, &["push", "-q", "origin", "v0.2.0"]);
    let v_dir = write_local_release(&d, "v0.2.0", &[("app-bin", "bin"), ("SHA256SUMS", "aaaa  app-bin\n")]);

    let r = ApiMirrorRunner::new(BTreeMap::from([(gh_url.to_string(), gh_bare)]));
    let (code, out) = run(&c, &r, &["mirror", "push", FLEET]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("PUBLIC_LEAK"), "{out}");
    assert!(r.calls().is_empty(), "PUBLIC_LEAK must block all gh release calls");
    assert!(kinds(&c, "release-mirrored").is_empty());
    let failed = kinds(&c, "release-mirror-failed");
    assert_eq!(failed.len(), 1, "{out}");
    assert_eq!(failed[0].str("code"), Some("PUBLIC_LEAK"));
    assert_eq!(failed[0].str("tag"), Some("v0.2.0"));
    assert!(v_dir.join("app-bin").exists());
}

#[test]
fn release_mirror_named_dispatches_github_only_with_runner() {
    let github_url = "https://github.com/owner/app";
    let gitlab_url = "git@gitlab.com:group/app.git";
    let mirrors = format!(
        "\n[[fleet.{FLEET}.mirror]]\nname = \"github\"\nurl = \"{github_url}\"\nrelease_workflow = \"tag-release.yml\"\n\
         [[fleet.{FLEET}.mirror]]\nname = \"gitlab\"\nurl = \"{gitlab_url}\"\nwatch = []\n"
    );
    let extra = "\nrelease = \"mirror:github\"\nrelease_runner = \"macos-14\"\n";
    let (d, c, _forge, local) = setup_local_world("mirror-rel-disp-gh", extra, &mirrors);
    let (github_repo, gitlab_repo) = (d.join("gh.git"), d.join("gl.git"));
    g(&d, &["init", "-q", "--bare", &github_repo.to_string_lossy()]);
    g(&d, &["init", "-q", "--bare", &gitlab_repo.to_string_lossy()]);

    let sha = g(&local, &["rev-parse", "main"]);
    g(&local, &["tag", "-a", "v1.0.0", "-m", "v1.0.0", &sha]);
    g(&local, &["push", "-q", "origin", "v1.0.0"]);

    let r = ApiMirrorRunner::new(BTreeMap::from([
        (github_url.to_string(), github_repo.clone()),
        (gitlab_url.to_string(), gitlab_repo.clone()),
    ]));
    r.queue("workflows/tag-release.yml/dispatches", 0, "", "");

    let (code, out) = run(&c, &r, &["mirror", "push", FLEET]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(g(&github_repo, &["rev-parse", "refs/tags/v1.0.0^{commit}"]), sha);
    assert_eq!(g(&gitlab_repo, &["rev-parse", "refs/tags/v1.0.0^{commit}"]), sha);
    let calls = r.calls();
    assert_eq!(calls.len(), 1, "only github must be dispatched, never standby gitlab");
    assert!(
        calls[0]
            .line()
            .contains("gh api --method POST repos/owner/app/actions/workflows/tag-release.yml/dispatches"),
        "{}",
        calls[0].line()
    );
    let body: Value = serde_json::from_str(&calls[0].input).unwrap();
    assert_eq!(
        body,
        json!({"ref": "v1.0.0", "inputs": {"tag": "v1.0.0", "runner": "macos-14"}})
    );
    let dispatched = kinds(&c, "release-dispatched");
    assert_eq!(dispatched.len(), 1);
    assert_eq!(dispatched[0].str("mirror"), Some("github"));
    assert_eq!(dispatched[0].str("tag"), Some("v1.0.0"));
    assert_eq!(dispatched[0].str("runner"), Some("macos-14"));

    r.clear_calls();
    let (code, out) = run(&c, &r, &["mirror", "push", FLEET]);
    assert_eq!(code, 0, "{out}");
    assert!(r.calls().is_empty(), "same tag must not dispatch twice");
}

#[test]
fn release_mirror_named_dispatches_gitlab_only_with_retry() {
    let github_url = "https://github.com/owner/app";
    let gitlab_url = "git@gitlab.com:group/app.git";
    let mirrors = format!(
        "\n[[fleet.{FLEET}.mirror]]\nname = \"github\"\nurl = \"{github_url}\"\n\
         [[fleet.{FLEET}.mirror]]\nname = \"gitlab\"\nurl = \"{gitlab_url}\"\nwatch = []\n"
    );
    let extra = "\nrelease = \"mirror:gitlab\"\nrelease_runner = \"saas-linux-large\"\n";
    let (d, c, forge, _local) = setup_local_world("mirror-rel-disp-gl", extra, &mirrors);
    let (standby_gh, primary_gl) = (d.join("gh.git"), d.join("gl.git"));
    g(&d, &["init", "-q", "--bare", &standby_gh.to_string_lossy()]);
    g(&d, &["init", "-q", "--bare", &primary_gl.to_string_lossy()]);
    let main_sha = g(&forge, &["rev-parse", "refs/heads/main"]);
    let build_tag = format!("build-{}", &main_sha[..7]);

    let r = ApiMirrorRunner::new(BTreeMap::from([
        (github_url.to_string(), standby_gh),
        (gitlab_url.to_string(), primary_gl.clone()),
    ]));
    r.queue("projects/group%2Fapp/pipeline", 1, "", "HTTP 503");

    let (code, out) = run(&c, &r, &["mirror", "push", FLEET]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        g(
            &primary_gl,
            &["rev-parse", &format!("refs/tags/{build_tag}^{{commit}}")]
        ),
        main_sha
    );
    assert_eq!(kinds(&c, "release-dispatch-failed").len(), 1);
    assert!(kinds(&c, "release-dispatched").is_empty());

    r.clear_calls();
    r.queue("projects/group%2Fapp/pipeline", 0, "{}", "");
    let (code, out) = run(&c, &r, &["mirror", "push", FLEET]);
    assert_eq!(code, 0, "{out}");
    let calls = r.calls();
    assert_eq!(calls.len(), 1, "only gitlab retried, github never dispatched");
    assert!(
        calls[0]
            .line()
            .contains("glab api --method POST projects/group%2Fapp/pipeline"),
        "{}",
        calls[0].line()
    );
    let gl_body: Value = serde_json::from_str(&calls[0].input).unwrap();
    assert_eq!(
        gl_body,
        json!({
            "ref": build_tag,
            "variables": [
                {"key": "RELEASE_TAG", "value": build_tag},
                {"key": "RELEASE_RUNNER", "value": "saas-linux-large"}
            ]
        })
    );
    assert_eq!(kinds(&c, "release-dispatched").len(), 1);
}

#[test]
fn mirror_status_and_release_status_surface_release_target_and_publish_releases() {
    let gh_url = "https://github.com/owner/app";
    let mirrors =
        format!("\n[[fleet.{FLEET}.mirror]]\nname = \"github\"\nurl = \"{gh_url}\"\npublish_releases = true\n");
    let (d, c, _forge, _local) = setup_local_world("mirror-rel-status", "\nrelease = \"local\"\n", &mirrors);
    let gh_bare = d.join("gh.git");
    g(&d, &["init", "-q", "--bare", &gh_bare.to_string_lossy()]);
    let r = ApiMirrorRunner::new(BTreeMap::from([(gh_url.to_string(), gh_bare)]));

    let (code, ms_text) = run(&c, &r, &["mirror", "status", FLEET]);
    assert_eq!(code, 0, "{ms_text}");
    assert!(ms_text.contains("release local"), "{ms_text}");
    assert!(ms_text.contains("publish_releases"), "{ms_text}");

    let (code, ms_json) = run(&c, &r, &["mirror", "status", FLEET, "--json"]);
    assert_eq!(code, 0, "{ms_json}");
    let rows: Value = serde_json::from_str(&ms_json).unwrap();
    assert_eq!(rows[0]["release"], json!("local"));
    assert_eq!(rows[0]["publish_releases"], json!(true));

    let (code, rs_text) = run(&c, &r, &["release", FLEET, "status"]);
    assert_eq!(code, 0, "{rs_text}");
    assert!(rs_text.contains("release local"), "{rs_text}");
    assert!(rs_text.contains("publish_releases github"), "{rs_text}");

    let (code, rs_json) = run(&c, &r, &["release", FLEET, "status", "--json"]);
    assert_eq!(code, 0, "{rs_json}");
    let v: Value = serde_json::from_str(&rs_json).unwrap();
    assert_eq!(v["release"], json!("local"));
    assert_eq!(v["publish_releases"], json!(["github"]));

    let mirrors_named = format!("\n[[fleet.{FLEET}.mirror]]\nname = \"github\"\nurl = \"{gh_url}\"\n");
    let extra_named = "\nrelease = \"mirror:github\"\nrelease_runner = \"macos-14\"\n";
    let (_d2, c2, _forge2, _local2) = setup_local_world("mirror-rel-status-named", extra_named, &mirrors_named);
    let (code, named_text) = run(&c2, &r, &["release", FLEET, "status"]);
    assert_eq!(code, 0, "{named_text}");
    assert!(
        named_text.contains("release mirror:github (runner macos-14)"),
        "{named_text}"
    );
    let (code, named_json) = run(&c2, &r, &["release", FLEET, "status", "--json"]);
    assert_eq!(code, 0, "{named_json}");
    let v2: Value = serde_json::from_str(&named_json).unwrap();
    assert_eq!(v2["release"], json!("mirror:github"));
    assert_eq!(v2["release_runner"], json!("macos-14"));
    assert_eq!(v2["publish_releases"], json!([]));
}

#[test]
fn a_release_staged_after_its_tag_was_mirrored_is_published_by_the_tick_and_step() {
    let gh_url = "https://github.com/owner/app";
    let mirrors =
        format!("\n[[fleet.{FLEET}.mirror]]\nname = \"github\"\nurl = \"{gh_url}\"\npublish_releases = true\n");
    let (d, c, _forge, local) = setup_local_world("mirror-rel-late", "\nrelease = \"local\"\n", &mirrors);
    let gh_bare = d.join("gh.git");
    g(&d, &["init", "-q", "--bare", &gh_bare.to_string_lossy()]);
    let v_sha = g(&local, &["rev-parse", "staging"]);
    g(&local, &["tag", "-a", "v0.2.0", "-m", "Release v0.2.0", &v_sha]);
    g(&local, &["push", "-q", "origin", "v0.2.0"]);
    let r = ApiMirrorRunner::new(BTreeMap::from([(gh_url.to_string(), gh_bare.clone())]));
    let cfg = drover::config::Config::load(&c.config).unwrap();
    let steps = |r: &ApiMirrorRunner| {
        r.detached
            .lock()
            .unwrap()
            .iter()
            .filter(|a| a.as_str() == format!("mirror step {FLEET}"))
            .count()
    };
    let tick = |r: &ApiMirrorRunner| {
        let mut out = Vec::new();
        drover::forge::mirror::tick(&c, &cfg, r, &mut out);
        String::from_utf8(out).unwrap()
    };

    let (code, out) = run(&c, &r, &["mirror", "push", FLEET]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        g(&gh_bare, &["rev-parse", "refs/tags/v0.2.0^{commit}"]),
        v_sha,
        "the tag is on the mirror"
    );
    tick(&r);
    assert_eq!(steps(&r), 0, "every ref current: no step");
    let pushed = kinds(&c, "mirror-pushed").len();

    write_local_release(
        &d,
        "v0.2.0",
        &[
            ("app-aarch64-apple-darwin", "signed-app"),
            ("SHA256SUMS", "2222  app-aarch64-apple-darwin\n"),
        ],
    );
    let (code, st) = run(&c, &r, &["mirror", "status", FLEET]);
    assert_eq!(code, 0, "{st}");
    let line = st.lines().find(|l| l.contains("release v0.2.0")).unwrap_or_default();
    assert!(
        line.contains("behind"),
        "staged release not on the mirror shows behind: {st}"
    );
    let (_, js) = run(&c, &r, &["mirror", "status", FLEET, "--json"]);
    let rows: Value = serde_json::from_str(&js).unwrap();
    assert!(
        rows[0]["refs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["ref"] == json!("release v0.2.0") && x["state"] == json!("behind")),
        "{js}"
    );

    let out = tick(&r);
    assert_eq!(steps(&r), 1, "a staged, unpublished release starts the step: {out}");

    r.clear_calls();
    r.queue("release view", 1, "", "release not found");
    r.queue(
        "release create",
        0,
        "https://github.com/owner/app/releases/tag/v0.2.0\n",
        "",
    );
    let (code, out) = run(&c, &r, &["mirror", "step", FLEET]);
    assert_eq!(code, 0, "{out}");
    let calls = r.calls();
    assert!(
        calls.iter().any(|x| x.line().contains("release create v0.2.0")),
        "{out}"
    );
    let mirrored = kinds(&c, "release-mirrored");
    assert_eq!(mirrored.len(), 1, "{out}");
    assert_eq!(mirrored[0].str("tag"), Some("v0.2.0"));
    assert_eq!(kinds(&c, "mirror-pushed").len(), pushed, "no ref moved: {out}");

    r.clear_calls();
    tick(&r);
    assert_eq!(steps(&r), 1, "published: no further step");
    let (code, out) = run(&c, &r, &["mirror", "step", FLEET]);
    assert_eq!(code, 0, "{out}");
    assert!(r.calls().is_empty(), "already on the mirror: not uploaded again");
    assert_eq!(kinds(&c, "release-mirrored").len(), 1);
    let (_, st) = run(&c, &r, &["mirror", "status", FLEET]);
    assert!(!st.contains("release v0.2.0"), "{st}");
}

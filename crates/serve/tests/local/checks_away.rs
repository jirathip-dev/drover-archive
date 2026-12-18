use super::*;

const STUB: &str = r#"#!/bin/sh
d="$(dirname "$0")"
printf '%s\n' "$*" >> "$d/calls"
printf 'names=%s\n' "$DROVER_PRIVATE_NAMES" >> "$d/env"
st=""; dir=""; mode=away; tag=""; outs=""
while [ "$1" != -- ]; do
  case "$1" in --status) st="$2"; shift ;; --dir) dir="$2"; shift ;; --tag) tag="$2"; shift ;; --out) outs="$outs $2"; shift ;; --local) mode=local ;; esac
  shift
done
shift
f="$d/$mode"; [ "$mode" = away ] && [ -f "$d/tag-$tag" ] && f="$d/tag-$tag"
read -r code outcome why < "$f"
if [ "$code" = ran ]; then
  m=air; [ "$tag" = linux ] && m=boat; [ "$mode" = local ] && m=local
  at="$dir"
  if [ "$mode" = away ]; then
    at="$d/remote"; rm -rf "$at"; mkdir -p "$at"; git -C "$dir" archive HEAD | tar -x -C "$at"
  fi
  (cd "$at" && RUNNERS_MACHINE=$m "$@"); c=$?
  if [ "$at" != "$dir" ]; then
    for o in $outs; do
      if [ -d "$at/$o" ]; then mkdir -p "$dir/$o"; cp -R "$at/$o/." "$dir/$o/"; fi
    done
  fi
  echo "outcome=ran machine=$m exit=$c" > "$st"
  exit $c
fi
echo "outcome=$outcome exit=$code why=$why" > "$st"
exit "$code"
"#;

struct Stub {
    dir: PathBuf,
}

impl Stub {
    fn new(w: &World, away: &str, local: &str) -> Stub {
        let dir = w.c.worktrees.with_file_name("runners-stub");
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("runners");
        std::fs::write(&bin, STUB).unwrap();
        let mut p = std::fs::metadata(&bin).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut p, 0o755);
        std::fs::set_permissions(&bin, p).unwrap();
        std::fs::write(dir.join("away"), format!("{away}\n")).unwrap();
        std::fs::write(dir.join("local"), format!("{local}\n")).unwrap();
        Stub { dir }
    }
    fn host<'a>(&self, fake: &'a Fake) -> Host<'a> {
        let mut h = Host::new(fake);
        h.runners = Some(self.dir.join("runners"));
        h
    }
    fn calls(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.dir.join("calls")).unwrap_or_default();
        text.lines()
            .filter(|l| l.starts_with("run "))
            .map(String::from)
            .collect()
    }
    fn env(&self) -> String {
        std::fs::read_to_string(self.dir.join("env")).unwrap_or_default()
    }
}

const AWAY: &str = "\ncheck_on = \"macos\"\nprivate_names = [\"acme-private-one\"]";

fn trusted(name: &str, extra: &str) -> World {
    let w = world(name, extra);
    promote_after(&w, 0);
    w
}

fn log_of(w: &World, head: &str) -> String {
    std::fs::read_to_string(row(w, head).unwrap().log_path).unwrap()
}

fn mini_after_75(w: &World, head: &str) {
    let log = log_of(w, head);
    assert!(
        log.contains("held: sh -c"),
        "the fallback takes a Mini heavy slot: {log}"
    );
    assert!(
        log.contains("# ran on the Mini: runners not-run (exit 75): air has no free slot within --wait 5"),
        "{log}"
    );
}

fn one_card(w: &World, r: &Host) -> Vec<Event> {
    let head = opened(w, r, ("echo all gates green", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    for t in 1..=2 {
        let (code, out) = run(&w.c, r, &["forge", "check", "sendmeter", &head]);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("queued again, an infra try"), "{out}");
        infra_only(w, r, &head, t);
    }
    let down = events(w, "checks-down");
    assert_eq!(down.len(), 1, "one card, not one per try: {down:?}");
    down
}

#[test]
fn the_key_unset_runs_the_check_on_the_mini_and_never_calls_runners() {
    let w = world("checks-away-unset", "");
    let stub = Stub::new(&w, "ran", "ran");
    let fake = Fake::default();
    let r = stub.host(&fake);
    let head = opened(&w, &r, ("echo all gates green", 0));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "success");
    let log = log_of(&w, &head);
    assert!(log.contains("held: sh -c") && log.contains("all gates green"), "{log}");
    assert!(!log.contains("# ran on"), "{log}");
    assert!(stub.calls().is_empty(), "{:?}", stub.calls());
}

#[test]
fn the_key_set_sends_the_check_through_runners_on_its_tag_with_no_mini_slot_and_its_names_by_env_only() {
    let w = trusted("checks-away-set", AWAY);
    let stub = Stub::new(&w, "ran", "ran");
    let fake = Fake::default();
    let r = stub.host(&fake);
    let keep = "mkdir -p target/gatekeeper/files/ui-390 && echo png > target/gatekeeper/files/ui-390/board.png";
    let head = opened(&w, &r, (keep, 0));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    let c = row(&w, &head).unwrap();
    assert_eq!(c.state, "success");
    let calls = stub.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let status = PathBuf::from(&c.log_path).with_extension("status");
    let id = runs::at(&w.c, "sendmeter", CHECK, &head).unwrap().unwrap().id;
    let checkout =
        w.c.state
            .with_file_name(format!("check-sendmeter-{id}-0-{}", std::process::id()));
    let want = format!(
        "run --tag macos --shared --wait 5 --dir {} --env DROVER_PRIVATE_NAMES --status {} --out target/gatekeeper/files -- sh -c DROVER_BASE_SHA=''; export DROVER_BASE_SHA; \
         DROVER_HEAD_SHA='{head}'; export DROVER_HEAD_SHA; \
         unset DROVER_ONLY_TESTS DROVER_NEXTEST_ONLY DROVER_SKIP_TESTS DROVER_NEXTEST_SKIP; ./check.sh",
        checkout.display(),
        status.display()
    );
    assert_eq!(calls[0], want);
    assert_eq!(calls[0].matches("--env").count(), 1, "{}", calls[0]);
    assert!(!calls[0].contains("acme-private"), "no name in argv: {}", calls[0]);
    assert_eq!(
        stub.env().trim(),
        "names=acme-private-one",
        "the names reach it by --env"
    );
    let log = log_of(&w, &head);
    assert!(log.contains("on runners macos: ./check.sh"), "{log}");
    assert!(log.contains("# ran on air"), "the log names the machine: {log}");
    assert!(!log.contains("held:"), "no Mini heavy slot while away: {log}");
    let kept = PathBuf::from(&c.log_path)
        .with_extension("files")
        .join("ui-390/board.png");
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "png\n", "{}", kept.display());
    let pr = pr_json(&w, &r);
    let run0 = &pr["statusCheckRollup"][0];
    assert_eq!(
        (&run0["conclusion"], &run0["detailsUrl"]),
        (&json!("SUCCESS"), &json!(c.log_path))
    );
}

#[test]
fn a_75_runs_the_part_on_the_mini_in_a_heavy_slot_and_the_log_says_why() {
    let w = trusted("checks-away-75", AWAY);
    let stub = Stub::new(&w, "75 not-run air has no free slot within --wait 5", "ran");
    let fake = Fake::default();
    let r = stub.host(&fake);
    let head = opened(&w, &r, ("echo all gates green", 0));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "success");
    let calls = stub.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls[0].starts_with("run --tag macos "), "{}", calls[0]);
    assert!(calls[1].starts_with("run --local --shared "), "{}", calls[1]);
    mini_after_75(&w, &head);
    assert!(events(&w, "checks-down").is_empty(), "a busy machine is no alert");
}

#[test]
fn a_65_in_the_status_file_is_the_hosts_red_and_the_minis_rerun_decides() {
    let w = trusted("checks-away-65", AWAY);
    let stub = Stub::new(&w, "65 invalid .runners/needs.toml:3: unknown key 'ports'", "ran");
    let fake = Fake::default();
    let r = stub.host(&fake);
    let head = opened(&w, &r, ("exit 0", 0));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "success");
    assert_eq!(stub.calls().len(), 1, "never through runners --local");
    assert!(log_of(&w, &head).contains("held: sh -c"));
    assert_eq!(events(&w, "check-host-shadowed").len(), 1);

    let red = push(&w, ("echo red", 1));
    done_at(&w, &red);
    let (code, out) = ran(&w, &r, &red);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("failure (exit 1)"), "the Mini's red counts: {out}");
    assert_eq!(
        events(&w, "check-host-shadowed").len(),
        1,
        "a red the Mini shares shadows no host"
    );
}

#[test]
fn a_69_is_one_owner_card_and_no_red_step() {
    let w = trusted("checks-away-69", AWAY);
    let stub = Stub::new(&w, "69 needs local lacks service postgres@17", "ran");
    let fake = Fake::default();
    let r = stub.host(&fake);
    let down = one_card(&w, &r);
    assert_eq!(down[0].str("place"), Some("macos"));
    assert!(down[0].is_push(), "{down:?}");
    assert!(
        down[0].str("why").unwrap().contains("local lacks service postgres@17"),
        "{down:?}"
    );
}

#[test]
fn a_runners_error_runs_on_the_mini_with_one_checks_down_and_a_lost_run_is_an_infra_try() {
    let w = trusted("checks-away-78", AWAY);
    let stub = Stub::new(&w, "78 config no machines file", "ran");
    let fake = Fake::default();
    let r = stub.host(&fake);
    let head = opened(&w, &r, ("echo all gates green", 0));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "success");
    let down = events(&w, "checks-down");
    assert_eq!(down.len(), 1, "{down:?}");
    assert_eq!(down[0].str("place"), Some("macos"));
    assert!(log_of(&w, &head).contains("# ran on the Mini: runners config (exit 78): no machines file"));

    std::fs::write(stub.dir.join("away"), "76 lost air dropped the run\n").unwrap();
    let next = push(&w, ("echo second", 0));
    assert!(checks::queue(&w.c, "sendmeter", &next).unwrap());
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &next]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("queued again, an infra try (runners lost (exit 76)"),
        "{out}"
    );
    infra_only(&w, &r, &next, 1);
}

#[test]
fn runners_missing_from_path_runs_the_part_on_the_mini() {
    let w = trusted("checks-away-missing", AWAY);
    let stub = Stub::new(&w, "ran", "ran");
    let fake = Fake::default();
    let mut r = stub.host(&fake);
    r.runners = Some(stub.dir.join("no-such-runners"));
    let head = opened(&w, &r, ("echo all gates green", 0));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "success");
    let log = log_of(&w, &head);
    assert!(log.contains("# ran on the Mini: runners is not on PATH"), "{log}");
    assert!(log.contains("held: sh -c"), "{log}");
}

#[test]
fn a_step_with_secrets_or_approve_and_an_on_is_refused_at_load() {
    let cfg = Config::load(&world("checks-away-load", AWAY).c.config).unwrap();
    let f = &cfg.fleet["sendmeter"];
    let file =
        "on = [\"merge\"]\n[[step]]\nname = \"sign\"\nrun = \"./sign.sh\"\nsecrets = [\"KEY\"]\non = \"macos\"\n";
    let e = drover::pipelines::spec::parse("release", ".drover/pipelines/release.toml", file, f).unwrap_err();
    assert!(e.error.contains("`on` sends it through runners"), "{e:?}");
    let ask = file.replace("secrets = [\"KEY\"]", "approve = true");
    assert!(drover::pipelines::spec::parse("release", "r.toml", &ask, f).is_err());
    let local = file.replace("on = \"macos\"\n", "");
    let s = drover::pipelines::spec::parse("release", "r.toml", &local, f).unwrap();
    assert_eq!(
        s.steps[0].on, None,
        "a secret step ignores check_on: it stays on the Mini"
    );
    let plain = local.replace("secrets = [\"KEY\"]\n", "");
    let s = drover::pipelines::spec::parse("release", "r.toml", &plain, f).unwrap();
    assert_eq!(
        s.steps[0].on,
        Some(drover::config::Platform::Macos),
        "check_on is the default"
    );
}

const BOTH: &str = "\ncheck_on = [\"macos\", \"linux\"]\nprivate_names = [\"acme-private-one\"]";

fn both(name: &str, macos: &str, linux: &str) -> (World, Stub) {
    let w = trusted(name, BOTH);
    let stub = Stub::new(&w, "ran", "ran");
    std::fs::write(stub.dir.join("tag-macos"), format!("{macos}\n")).unwrap();
    std::fs::write(stub.dir.join("tag-linux"), format!("{linux}\n")).unwrap();
    (w, stub)
}

fn green(w: &World, r: &Host) -> String {
    let head = opened(w, r, ("echo all gates green", 0));
    done_at(w, &head);
    let (code, out) = ran(w, r, &head);
    assert_eq!(code, 0, "{out}");
    assert_eq!(row(w, &head).unwrap().state, "success");
    head
}

fn green_on(w: &World, stub: &Stub) -> String {
    let fake = Fake::default();
    let r = stub.host(&fake);
    green(w, &r)
}

fn waits(calls: &[String]) -> Vec<String> {
    calls
        .iter()
        .map(|c| {
            let a: Vec<&str> = c.split_whitespace().collect();
            let at = |k: &str| a.iter().position(|x| *x == k).map_or("-", |i| a[i + 1]);
            let tag = if a[1] == "--local" { "local" } else { at("--tag") };
            format!("{tag} {}", at("--wait"))
        })
        .collect()
}

#[test]
fn a_tag_list_loads_and_each_step_takes_it_unless_it_sets_its_own_on() {
    use drover::config::Platform::{Linux, Macos};
    let cfg = Config::load(&world("checks-away-list", BOTH).c.config).unwrap();
    let f = &cfg.fleet["sendmeter"];
    assert_eq!(f.check_on, vec![Macos, Linux]);
    let file = "on = [\"merge\"]\n[[step]]\nname = \"build\"\nrun = \"./b.sh\"\n";
    let s = drover::pipelines::spec::parse("release", "r.toml", file, f).unwrap();
    assert_eq!(s.steps[0].tags(), vec![Macos, Linux]);
    let own = format!("{file}on = \"linux\"\n");
    let s = drover::pipelines::spec::parse("release", "r.toml", &own, f).unwrap();
    assert_eq!(s.steps[0].tags(), vec![Linux], "a step's own `on` wins over the list");
}

#[test]
fn the_first_tag_busy_runs_the_part_on_the_second_at_once() {
    let (w, stub) = both("checks-away-busy-one", "75 not-run air has no free slot", "ran");
    let head = green_on(&w, &stub);
    assert_eq!(waits(&stub.calls()), ["macos 0", "linux 0"]);
    let log = log_of(&w, &head);
    assert!(log.contains("on runners macos, linux: ./check.sh"), "{log}");
    assert!(log.contains("# ran on boat"), "{log}");
    assert!(!log.contains("held:"), "{log}");
}

#[test]
fn every_tag_busy_waits_on_the_first_then_runs_on_the_mini_saying_why() {
    let (w, stub) = both(
        "checks-away-busy-all",
        "75 not-run air has no free slot within --wait 5",
        "75 not-run boats are full",
    );
    let head = green_on(&w, &stub);
    assert_eq!(waits(&stub.calls()), ["macos 0", "linux 0", "macos 5", "local 5"]);
    mini_after_75(&w, &head);
    assert!(events(&w, "checks-down").is_empty(), "busy machines are no alert");
}

#[test]
fn a_69_on_one_tag_falls_through_to_the_next_with_no_card() {
    let (w, stub) = both("checks-away-69-one", "69 needs air lacks service postgres@17", "ran");
    let head = green_on(&w, &stub);
    assert_eq!(waits(&stub.calls()), ["macos 0", "linux 5"]);
    assert!(log_of(&w, &head).contains("# ran on boat"));
    assert!(events(&w, "checks-down").is_empty());
}

#[test]
fn a_65_on_one_tag_falls_through_and_on_every_tag_the_mini_decides() {
    let (w, stub) = both("checks-away-65-one", "65 invalid .runners/needs.toml:3", "ran");
    let fake = Fake::default();
    let r = stub.host(&fake);
    green(&w, &r);

    std::fs::write(stub.dir.join("tag-linux"), "65 invalid .runners/needs.toml:3\n").unwrap();
    let next = push(&w, ("echo second", 0));
    done_at(&w, &next);
    let (code, out) = ran(&w, &r, &next);
    assert_eq!(code, 0, "{out}");
    assert_eq!(row(&w, &next).unwrap().state, "success");
    let shadowed = events(&w, "check-host-shadowed");
    assert_eq!(shadowed.len(), 1, "{shadowed:?}");
    assert_eq!(shadowed[0].str("tag"), Some("linux"));
}

#[test]
fn a_69_on_every_tag_is_one_owner_card_for_the_list() {
    let (w, stub) = both(
        "checks-away-69-all",
        "69 needs air lacks postgres@17",
        "69 needs boats lack xcode",
    );
    let fake = Fake::default();
    let r = stub.host(&fake);
    let down = one_card(&w, &r);
    assert_eq!(down[0].str("place"), Some("macos, linux"));
    assert!(down[0].str("why").unwrap().contains("boats lack xcode"), "{down:?}");
}

const PR_BODY_GAP: &str =
    "[ \"$RUNNERS_MACHINE\" != air ] || { echo 'the PR body: No such file or directory'; exit 1; }";

fn promote_after(w: &World, heads: u64) {
    let cfg = std::fs::read_to_string(&w.c.config).unwrap();
    let on = cfg.replacen("[limits]\n", &format!("[limits]\ncheck_promote_heads = {heads}\n"), 1);
    std::fs::write(&w.c.config, on).unwrap();
}

fn host_line(w: &World, r: &Host) -> String {
    let (code, out) = run(&w.c, r, &["pipeline", "ls", "sendmeter"]);
    assert_eq!(code, 0, "{out}");
    out.lines()
        .find(|l| l.starts_with("check host macos"))
        .unwrap_or_else(|| panic!("no check host line: {out}"))
        .to_string()
}

fn no_fix_round(w: &World, r: &Host) {
    let pr = pr_json(w, r);
    let cfg = Config::load(&w.c.config).unwrap();
    let f = cfg.fleet("sendmeter").unwrap();
    let rollup = drover::gh::required(&pr["statusCheckRollup"], &f.required_checks);
    assert_eq!(drover::gh::ci(&rollup), "green", "{pr}");
    no_fix_or_stuck(w, r);
}

#[test]
fn a_shadow_host_red_never_reddens_the_pr_and_the_mini_decides() {
    let w = world("checks-away-shadow-red", AWAY);
    let stub = Stub::new(&w, "ran", "ran");
    let fake = Fake::default();
    let r = stub.host(&fake);
    let head = opened(&w, &r, (PR_BODY_GAP, 0));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "success");
    let log = log_of(&w, &head);
    assert!(log.contains("held: sh -c"), "the Mini ran it as the PR's result: {log}");
    assert_eq!(
        stub.calls().len(),
        1,
        "the air ran it beside, in shadow: {:?}",
        stub.calls()
    );
    assert!(events(&w, "check-host-trusted").is_empty());
    assert!(events(&w, "check-host-shadowed").is_empty(), "never trusted: no alert");
    assert_eq!(host_line(&w, &r), "check host macos: shadow 0/10 (missed gates)");
    no_fix_round(&w, &r);
}

#[test]
fn a_trusted_host_red_where_the_mini_is_green_leaves_the_pr_green_and_goes_back_to_shadow() {
    let w = world("checks-away-shadowed", AWAY);
    promote_after(&w, 2);
    let stub = Stub::new(&w, "ran", "ran");
    let fake = Fake::default();
    let r = stub.host(&fake);
    green(&w, &r);
    assert_eq!(host_line(&w, &r), "check host macos: shadow 1/2");
    assert!(events(&w, "check-host-trusted").is_empty());
    let second = push(&w, ("echo second", 0));
    done_at(&w, &second);
    let (code, out) = ran(&w, &r, &second);
    assert_eq!(code, 0, "{out}");
    let trusted = events(&w, "check-host-trusted");
    assert_eq!(trusted.len(), 1, "{trusted:?}");
    assert_eq!(
        (trusted[0].str("tag"), trusted[0].val("heads")),
        (Some("macos"), &json!(2))
    );
    assert_eq!(host_line(&w, &r), "check host macos: trusted");

    let calls = stub.calls().len();
    let gap = push(&w, (PR_BODY_GAP, 0));
    done_at(&w, &gap);
    let (code, out) = ran(&w, &r, &gap);
    assert_eq!(code, 0, "{out}");
    assert_eq!(row(&w, &gap).unwrap().state, "success");
    assert_eq!(
        stub.calls().len(),
        calls + 1,
        "the air ran it first: {:?}",
        stub.calls()
    );
    let log = log_of(&w, &gap);
    assert!(log.contains("held: sh -c"), "the Mini's rerun decides: {log}");
    let shadowed = events(&w, "check-host-shadowed");
    assert_eq!(shadowed.len(), 1, "{shadowed:?}");
    assert_eq!(shadowed[0].str("tag"), Some("macos"));
    assert_eq!(shadowed[0].str("part"), Some("gates"));
    assert!(shadowed[0].is_push(), "{shadowed:?}");
    assert!(
        shadowed[0]
            .str("tail")
            .unwrap()
            .contains("the PR body: No such file or directory"),
        "{shadowed:?}"
    );
    assert_eq!(host_line(&w, &r), "check host macos: shadow 0/2 (shadowed for gates)");
    no_fix_round(&w, &r);
}

#[test]
fn a_gate_on_a_runners_machine_reads_the_same_pr_body_as_on_the_mini() {
    let w = trusted("checks-away-body", AWAY);
    let seen = w.work.with_file_name("seen");
    std::fs::create_dir_all(&seen).unwrap();
    gatekeeper(&w, &seen);
    let stub = Stub::new(&w, "ran", "ran");
    let fake = Fake::default();
    let r = stub.host(&fake);
    let head = opened(&w, &r, ("echo ok", 0));
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
    assert_eq!(code, 0, "{out}");
    let id = runs::at(&w.c, "sendmeter", CHECK, &head).unwrap().unwrap().id;
    let steps = runs::steps(&w.c, id).unwrap();
    let gate = steps.iter().find(|s| s.name == "core/pr-body").unwrap();
    let log = std::fs::read_to_string(&gate.log_path).unwrap();
    assert!(log.contains("# ran on air"), "{log}");
    assert!(log.contains("--pr-body target/gatekeeper/pr-body.md names"), "{log}");
    assert!(
        !log.contains("--results"),
        "the Mini's records folder is not on the Air: {log}"
    );
    assert_eq!(
        std::fs::read_to_string(seen.join("body")).unwrap_or_default(),
        body(&head),
        "the gate on the Air reads the PR's body: {log}"
    );
}

#[test]
fn two_shadow_legs_sent_back_to_the_mini_run_the_part_there_once() {
    let w = world("checks-away-both-back", BOTH);
    let stub = Stub::new(&w, "78 config no machines file", "ran");
    let head = green_on(&w, &stub);
    let calls = stub.calls();
    assert_eq!(waits(&calls), ["macos 0", "linux 0"], "{calls:?}");
    let log = log_of(&w, &head);
    assert_eq!(log.matches("held: sh -c").count(), 1, "{log}");
}

const LOCKED: &str = "75 not-run a run of /x/check-sendmeter-1-0-15251 (pid 51301) is in progress";

#[test]
fn a_run_held_on_a_busy_runners_lock_alerts_then_runs_again_once_its_holder_is_gone() {
    let w = trusted("checks-away-lock", AWAY);
    let stub = Stub::new(&w, "75 not-run air has no free slot within --wait 5", LOCKED);
    let fake = Fake::default().reply("kill -0 51301", "");
    let r = stub.host(&fake);
    let head = opened(&w, &r, ("echo all gates green", 0));
    done_at(&w, &head);
    assert!(checks::queue(&w.c, "sendmeter", &head).unwrap());
    for _ in 1..=3 {
        let (code, out) = run(&w.c, &r, &["forge", "check", "sendmeter", &head]);
        assert_eq!(code, 0, "{out}");
    }
    let id = runs::at(&w.c, "sendmeter", CHECK, &head).unwrap().unwrap().id;
    assert_eq!(runs::get(&w.c, id).unwrap().unwrap().state, "held");
    let out = pass(&w, &r);
    assert!(!out.contains("held run queued again"), "its holder lives: {out}");
    assert!(events(&w, "check-held").is_empty(), "not yet ci_start_minutes old");

    let cfg = Config::load(&w.c.config).unwrap();
    let mut later = w.c.clone();
    later.now += cfg.limits.ci_start_minutes * 60 + 1;
    for _ in 0..2 {
        checks::pass(&later, &cfg, &r, &mut Vec::new(), "sendmeter").unwrap();
    }
    let alerts = events(&w, "check-held");
    assert_eq!(alerts.len(), 1, "one alert per held run: {alerts:?}");
    assert!(alerts[0].is_push(), "{alerts:?}");
    assert_eq!(alerts[0].val("run"), &json!(id));
    assert_eq!(alerts[0].str("part"), Some("gates"));
    assert_eq!(alerts[0].str("holder"), Some("pid 51301"));

    std::fs::write(stub.dir.join("local"), "ran\n").unwrap();
    let gone = Fake::default();
    let r = stub.host(&gone);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 0, "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "success", "{out}");
}

#[test]
fn a_step_with_needs_mac_never_plans_the_linux_runner_when_check_on_has_both() {
    use drover::config::Platform::{Linux, Macos};
    let cfg = Config::load(&world("checks-away-needs-both", BOTH).c.config).unwrap();
    let f = &cfg.fleet["sendmeter"];
    assert_eq!(f.check_on, vec![Macos, Linux]);
    let file = "\
on = [\"merge\"]
[[step]]
name = \"build-macos\"
needs = [\"mac\"]
run = \"./build.sh\"
[[step]]
name = \"build-linux\"
needs = [\"linux\"]
run = \"./build.sh\"
[[step]]
name = \"main-only\"
needs = [\"main\"]
run = \"./main.sh\"
";
    let s = drover::pipelines::spec::parse("release", "release.toml", file, f).unwrap();
    assert_eq!(
        s.steps[0].tags(),
        vec![Macos],
        "needs = [mac] must never plan the linux runner"
    );
    assert_eq!(s.steps[1].tags(), vec![Linux]);
    assert_eq!(s.steps[2].tags(), vec![], "unmatched needs runs on the main host");

    let linux_only = "\ncheck_on = [\"linux\"]\nprivate_names = [\"acme-private-one\"]";
    let cfg_l = Config::load(&world("checks-away-needs-linux", linux_only).c.config).unwrap();
    let fl = &cfg_l.fleet["sendmeter"];
    let s = drover::pipelines::spec::parse("release", "release.toml", file, fl).unwrap();
    assert_eq!(
        s.steps[0].tags(),
        vec![],
        "with only a linux runner, needs = [mac] stays on the main host"
    );
}

#[test]
fn release_sign_refuses_non_macho_and_prints_notary_log_on_invalid() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/release-sign.sh");
    let dir = std::env::temp_dir().join(format!("drover-release-sign-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();

    let bad = dir.join("drover-aarch64-apple-darwin");
    std::fs::write(&bad, "not a mach-o binary\n").unwrap();
    let out = Command::new("sh").arg(&script).arg(&bad).output().unwrap();
    assert!(!out.status.success(), "non-Mach-O must exit non-zero");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("expected a Mach-O binary"), "{err}");
    assert!(err.contains("text"), "stderr should name the file type: {err}");

    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let stub = |name: &str, body: &str| {
        let p = bin.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    stub("file", "echo 'Mach-O 64-bit executable arm64'");
    stub("lipo", "echo 'arm64'");
    stub("security", "exit 0");
    stub("codesign", "exit 0");
    stub("ditto", "exit 0");
    stub(
        "xcrun",
        r#"if [ "$1" = "notarytool" ] && [ "$2" = "submit" ]; then
  echo '{"id":"fake-sub-123","status":"Invalid"}'
  exit 0
fi
if [ "$1" = "notarytool" ] && [ "$2" = "log" ]; then
  echo "NOTARY_LOG_FOR_$3: binary is not signed"
  exit 0
fi
exit 0"#,
    );
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let out = Command::new("sh")
        .arg(&script)
        .arg(&bad)
        .env("PATH", path)
        .env("MACOS_CERT_P12", "ZHVtbXk=")
        .env("MACOS_CERT_PASSWORD", "pw")
        .env("ASC_API_KEY_P8", "ZHVtbXk=")
        .env("ASC_API_KEY_ID", "kid")
        .env("ASC_API_ISSUER_ID", "iss")
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert!(!out.status.success(), "Invalid notarization must exit non-zero");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("NOTARY_LOG_FOR_fake-sub-123"),
        "expected notarytool log output on stderr, got: {err}"
    );
    assert!(err.contains("notarization not accepted"), "{err}");
}

#[test]
fn release_sign_removes_its_temp_folder_when_it_fails_before_the_keychain_exists() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/release-sign.sh");
    let dir = std::env::temp_dir().join(format!("drover-release-sign-trap-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let bin = dir.join("bin");
    let tmp = dir.join("tmp");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    let stub = |name: &str, body: &str| {
        let p = bin.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    stub("file", "echo 'Mach-O 64-bit executable arm64'");
    stub("lipo", "echo 'arm64'");
    stub(
        "mktemp",
        &format!("exec /usr/bin/mktemp -d '{}/rs.XXXXXX'", tmp.display()),
    );
    stub("openssl", "exit 1");
    stub("security", r#"[ "$1" = "delete-keychain" ] && exit 1; exit 0"#);
    let target = dir.join("drover-aarch64-apple-darwin");
    std::fs::write(&target, "stub\n").unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let out = Command::new("sh")
        .arg(&script)
        .arg(&target)
        .env("PATH", path)
        .env("MACOS_CERT_P12", "ZHVtbXk=")
        .env("MACOS_CERT_PASSWORD", "pw")
        .env("ASC_API_KEY_P8", "ZHVtbXk=")
        .env("ASC_API_KEY_ID", "kid")
        .env("ASC_API_ISSUER_ID", "iss")
        .output()
        .unwrap();
    let left: Vec<_> = std::fs::read_dir(&tmp).unwrap().map(|e| e.unwrap().path()).collect();
    std::fs::remove_dir_all(&dir).ok();
    assert!(!out.status.success(), "a failing openssl must exit non-zero");
    assert!(
        left.is_empty(),
        "the EXIT trap must remove its temp folder, left: {left:?}"
    );
}

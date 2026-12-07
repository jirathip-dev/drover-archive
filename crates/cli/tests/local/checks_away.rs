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
  (cd "$at" && "$@"); c=$?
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
    let w = world("checks-away-set", AWAY);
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
        "run --tag macos --shared --wait 5 --dir {} --env DROVER_PRIVATE_NAMES --status {} --out target/gatekeeper/files -- sh -c ./check.sh",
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
    let w = world("checks-away-75", AWAY);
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
fn a_65_in_the_status_file_is_a_red_step() {
    let w = world("checks-away-65", AWAY);
    let stub = Stub::new(&w, "65 invalid .runners/needs.toml:3: unknown key 'ports'", "ran");
    let fake = Fake::default();
    let r = stub.host(&fake);
    let head = opened(&w, &r, ("echo all gates green", 0));
    done_at(&w, &head);
    let (code, out) = ran(&w, &r, &head);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("failure (exit 65)"), "{out}");
    assert_eq!(row(&w, &head).unwrap().state, "failure");
    assert_eq!(stub.calls().len(), 1, "never sent to the Mini");
}

#[test]
fn a_69_is_one_owner_card_and_no_red_step() {
    let w = world("checks-away-69", AWAY);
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
    let w = world("checks-away-78", AWAY);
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
    let w = world("checks-away-missing", AWAY);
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
    let mini = file.replace("on = \"macos\"\n", "");
    let s = drover::pipelines::spec::parse("release", "r.toml", &mini, f).unwrap();
    assert_eq!(
        s.steps[0].on, None,
        "a secret step ignores check_on: it stays on the Mini"
    );
    let plain = mini.replace("secrets = [\"KEY\"]\n", "");
    let s = drover::pipelines::spec::parse("release", "r.toml", &plain, f).unwrap();
    assert_eq!(
        s.steps[0].on,
        Some(drover::config::Platform::Macos),
        "check_on is the default"
    );
}

const BOTH: &str = "\ncheck_on = [\"macos\", \"linux\"]\nprivate_names = [\"acme-private-one\"]";

fn both(name: &str, macos: &str, linux: &str) -> (World, Stub) {
    let w = world(name, BOTH);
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
fn a_65_on_one_tag_falls_through_and_on_every_tag_is_red() {
    let (w, stub) = both("checks-away-65-one", "65 invalid .runners/needs.toml:3", "ran");
    let fake = Fake::default();
    let r = stub.host(&fake);
    green(&w, &r);

    std::fs::write(stub.dir.join("tag-linux"), "65 invalid .runners/needs.toml:3\n").unwrap();
    let next = push(&w, ("echo second", 0));
    done_at(&w, &next);
    let (code, out) = ran(&w, &r, &next);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("failure (exit 65)"), "{out}");
    assert_eq!(row(&w, &next).unwrap().state, "failure");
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

#[test]
fn a_gate_on_a_runners_machine_reads_the_same_pr_body_as_on_the_mini() {
    let w = world("checks-away-body", AWAY);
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
    assert_eq!(
        std::fs::read_to_string(seen.join("body")).unwrap_or_default(),
        body(&head),
        "the gate on the Air reads the PR's body: {log}"
    );
}

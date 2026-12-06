use super::*;

const HOME: &str = "\n[fleet.home]\nrepo = \"jirathip-dev/home\"\nlocal = \"/tmp/does-not-matter/home\"\n\
integration = \"staging\"\ntracker = \"local\"\nissue_start = 2300\nforge = \"local\"\n\
forge_path = \"~/forge/home.git\"\nforge_url = \"ssh://host_a/~/forge/home.git\"\nlocal_check = \"./check.sh\"\n\n\
[fleet.home.role.impl]\nharness = \"claude\"\n";
const HOME_FORGE: &str = "ssh://host_a/~/forge/home.git";

fn sick(c: &drover::Ctx, health: Vec<String>) {
    let mut all = cached(c);
    all.get_mut("bazzite").unwrap().health = health;
    std::fs::write(
        c.state.with_file_name("hosts.json"),
        serde_json::to_string(&all).unwrap(),
    )
    .unwrap();
}

#[test]
fn a_host_without_gh_login_takes_local_forge_lanes_but_not_github_ones() {
    let c = setup("hosts-gh-local", HOME, true, 0);
    let gh_out = format!("{SSH}'sh' '-lc' 'gh auth status'");
    let rows = health_of(&c, &healthy(fake(97, 97)).once(&gh_out, 1, ""), &[]);
    assert_eq!(rows, ["✗ gh — logged out → ssh bazzite gh auth login"], "{rows:?}");
    let f = healthy(fake(97, 97));
    health_of(&c, &f, &[]);
    assert!(
        f.called(&format!("{SSH}{GIT} 'ls-remote' '{HOME_FORGE}' 'HEAD'"))
            && f.called(&format!(
                "{SSH}{GIT} 'ls-remote' 'https://github.com/jirathip-dev/sendmeter.git' 'HEAD'"
            )),
        "each fleet's own forge: {:?}",
        f.calls.borrow()
    );
    assert!(!f.called(&format!(
        "{SSH}{GIT} 'ls-remote' 'https://github.com/jirathip-dev/home.git'"
    )));

    sick(&c, rows);
    let r = fake(40, 97);
    run(&c, &r, &["queue", "home", "add", "12", "--needs", "docker"]);
    run(&c, &r, &["queue", "sendmeter", "add", "12", "--needs", "docker"]);
    assert_eq!(
        placed_in(&c, &r, ("home", 12, "impl"), None).as_deref(),
        Ok("bazzite"),
        "no gh login never blocks a local-forge fleet"
    );
    assert_eq!(
        placed(&c, &r, 12, "impl", None).unwrap_err(),
        "NO_HOST: bazzite: unhealthy: ✗ gh — logged out → ssh bazzite gh auth login"
    );

    let only_local = std::fs::read_to_string(&c.config).unwrap().replacen(
        "integration = \"staging\"   # never main",
        "integration = \"staging\"\nneeds = [\"gpu\"]",
        1,
    );
    std::fs::write(&c.config, only_local).unwrap();
    let f = healthy(fake(97, 97)).once(&gh_out, 1, "");
    assert!(
        health_of(&c, &f, &["docker".into()]).is_empty(),
        "no GitHub fleet left: no gh row"
    );
    assert!(!f.called(&gh_out), "{:?}", f.calls.borrow());
}

#[test]
fn a_lane_host_needs_no_gh_for_a_gh_tracker_on_a_local_forge() {
    let gh_tracker = HOME.replacen("tracker = \"local\"", "tracker = \"gh\"", 1);
    let c = setup("hosts-gh-tracker", &gh_tracker, true, 0);
    let only_home = std::fs::read_to_string(&c.config).unwrap().replacen(
        "integration = \"staging\"   # never main",
        "integration = \"staging\"\nneeds = [\"gpu\"]",
        1,
    );
    std::fs::write(&c.config, only_home).unwrap();
    let gh_out = format!("{SSH}'sh' '-lc' 'gh auth status'");
    let f = healthy(fake(97, 97)).once(&gh_out, 1, "");
    let rows = health_of(&c, &f, &["docker".into()]);
    assert!(rows.is_empty(), "the brief is cached on the main host: {rows:?}");
    assert!(!f.called(&gh_out), "{:?}", f.calls.borrow());
    sick(&c, rows);
    let r = fake(40, 97);
    run(&c, &r, &["queue", "home", "add", "12", "--needs", "docker"]);
    assert_eq!(placed_in(&c, &r, ("home", 12, "impl"), None).as_deref(), Ok("bazzite"));
}

#[test]
fn a_local_fleet_whose_forge_cannot_be_reached_is_refused_naming_the_forge() {
    let c = setup("hosts-forge-reach", HOME, true, 0);
    let r = healthy(fake(97, 97)).once_err(
        &format!("{SSH}{GIT} 'ls-remote' '{HOME_FORGE}'"),
        128,
        "ssh: Could not resolve hostname host_a\nfatal: Could not read from remote repository.\n",
    );
    let rows = health_of(&c, &r, &[]);
    assert_eq!(rows.len(), 1, "{rows:?}");
    let want = format!("✗ git home — can't reach {HOME_FORGE}: ssh: Could not resolve hostname host_a → ");
    assert!(rows[0].starts_with(&want), "{rows:?}");
    sick(&c, rows);
    let r = fake(40, 97);
    run(&c, &r, &["queue", "home", "add", "12", "--needs", "docker"]);
    run(&c, &r, &["queue", "sendmeter", "add", "12", "--needs", "docker"]);
    let e = placed_in(&c, &r, ("home", 12, "impl"), None).unwrap_err();
    assert!(e.starts_with(&format!("NO_HOST: bazzite: unhealthy: {want}")), "{e}");
    assert_eq!(
        placed(&c, &r, 12, "impl", None).as_deref(),
        Ok("bazzite"),
        "the GitHub fleet still reaches its repo there"
    );
}

use super::*;

#[test]
fn a_respawn_leaves_its_remote_host_under_min_free_gb() {
    let c = setup("hosts-disk-respawn", "", true, 0);
    remote_spawn(&c, NOW - 3600);
    let df = "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda 9 8 4194304 90% /\n";
    let low = fake(70, 97).reply(&format!("{SSH}'df' '-k' '/'"), df);
    assert_eq!(placed(&c, &low, 12, "impl").as_deref(), Ok("host_a"));
    let cache = c.state.parent().unwrap().join("hosts.json");
    let text = std::fs::read_to_string(&cache)
        .unwrap()
        .replace("\"disk\":200.0", "\"disk\":4.0");
    std::fs::write(&cache, text).unwrap();
    let (_, listed) = run(&c, &low, &["hosts"]);
    let bazzite = listed.lines().find(|l| l.starts_with("bazzite ")).unwrap_or_default();
    assert!(
        bazzite.contains("up · DISK_LOW 4.0 GB free < 10: no new lanes"),
        "{listed}"
    );
}

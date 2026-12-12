use drover::config::Limits;
use drover::flow::facts::{host, Host};
use drover::link::frame::Sample;
use drover::link::view::HostSeen;

const NOW: u64 = 1_000_000;

fn row(name: &str, heard: u64, idle: f64) -> HostSeen {
    HostSeen {
        host: name.into(),
        link: "down".into(),
        since: NOW - 7200,
        heard: Some(heard),
        sample: Some(Sample {
            cpu_idle: Some(idle),
            pressure: Some("normal".into()),
            at: heard,
        }),
        ..HostSeen::default()
    }
}

#[test]
fn a_late_frame_from_a_loaded_host_is_loaded() {
    let l = Limits::default();
    let late = row("host_a", NOW - 5 * 60, 4.0);
    let (v, why) = host(Some(&late), &l, NOW);
    assert_eq!(v, Host::Loaded, "{why}");
    assert!(why.contains("cpu idle 4%") && why.contains("last frame 5m"), "{why}");
}

use crate::support as common;

#[test]
fn a_time_bound_fails_only_on_a_ci_host() {
    common::set_env("GATEKEEPER_HOST", "lane");
    assert_time!(2 < 1, "a lane prints the over-bound time");
    assert_time!(1 < 2);
    common::set_env("GATEKEEPER_HOST", "ci");
    assert_time!(1 < 2, "a bound within its limit passes in CI");
    let ms = std::hint::black_box(2);
    let over = std::panic::catch_unwind(|| assert_time!(ms < 1, "took {ms} ms"));
    let msg = over.expect_err("CI asserts the bound");
    assert_eq!(msg.downcast_ref::<String>().map(String::as_str), Some("took 2 ms"));
}

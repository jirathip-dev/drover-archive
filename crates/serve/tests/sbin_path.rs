use drover::runner::{ok, Real};

#[test]
fn system_tools_answer_without_sbin_on_the_callers_path() {
    std::env::set_var("PATH", "/usr/bin:/bin");
    let key = if cfg!(target_os = "macos") {
        "kern.ostype"
    } else {
        "kernel.ostype"
    };
    let os = ok(&Real, "sysctl", &["-n", key]);
    assert!(os.is_ok(), "{os:?}");
}

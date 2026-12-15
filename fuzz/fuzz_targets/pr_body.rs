#![no_main]

use drover_core::done;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let (head, body) = text.split_once('\n').unwrap_or(("0123456789abcdef", &text));
    let none = |_: &str| None;
    let _ = done::body(body, head, "staging", &none, &none);
    let merge = |_: &str| Some("Merge branch 'staging' into issue-1".to_string());
    let parent = |c: &str| (c.len() < 64).then(|| format!("{c}0"));
    let _ = done::body(body, head, "staging", &merge, &parent);
});

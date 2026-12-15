use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};

const DETAIL_BYTES: usize = 4000;
const MESSAGE_CHARS: usize = 500;

/// drover's own log beside the event log, where beacon tails its `{"beacon":1,…}` records.
pub fn log(state: &Path) -> PathBuf {
    state.with_file_name("drover.log")
}

/// Install the panic hook: one `panic` record (message, location, backtrace head) in [`log`], then the default hook.
pub fn install(state: &Path) {
    let path = log(state);
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "panic".into());
        let at = info.location().map(|l| format!("{}:{}", l.file(), l.line()));
        let trace = std::backtrace::Backtrace::force_capture().to_string();
        let detail: String = trace
            .char_indices()
            .take_while(|(i, c)| i.saturating_add(c.len_utf8()) <= DETAIL_BYTES)
            .map(|(_, c)| c)
            .collect();
        let message: String = message.replace('\n', " ").chars().take(MESSAGE_CHARS).collect();
        let d = json!({"message": message, "fingerprint": at, "detail": detail, "pid": crate::runner::pid()});
        write(&path, "panic", d);
        default(info);
    }));
}

pub(crate) fn timing(state: &Path, name: &str, ms: u64, steps: &Value) {
    write(&log(state), "timing", json!({"name": name, "ms": ms, "steps": steps}));
}

fn write(path: &Path, kind: &str, mut d: Value) {
    if let Some(o) = d.as_object_mut() {
        o.retain(|_, v| !v.is_null());
        o.insert("kind".into(), json!(kind));
        o.insert("service".into(), json!("drover"));
        o.insert(
            "at".into(),
            json!(format!("{}Z", crate::spawn::iso(crate::clock::wall()))),
        );
        o.insert("version".into(), json!(env!("CARGO_PKG_VERSION")));
    }
    let rest = d.to_string();
    let line = format!("{{\"beacon\":1,{}\n", rest.trim_start_matches('{'));
    let file = path
        .parent()
        .map(std::fs::create_dir_all)
        .map(|_| std::fs::OpenOptions::new().create(true).append(true).open(path));
    if let Some(Ok(mut f)) = file {
        f.write_all(line.as_bytes()).ok();
    }
}

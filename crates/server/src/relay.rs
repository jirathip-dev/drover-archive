/// The paths the page's server pipes as a stream (`Engine::follow`); every other path it does not own is one `Engine::ask`.
pub const STREAMED: &[(&str, &str)] = &[("/stream", ""), ("/api/v1/rows/stream", ""), ("/screens/", "/stream")];

/// Whether `method path` is piped as a stream.
pub fn streamed(method: &str, path: &str) -> bool {
    method == "GET"
        && STREAMED.iter().any(|(start, end)| {
            if end.is_empty() {
                path == *start
            } else {
                path.starts_with(start) && path.ends_with(end)
            }
        })
}

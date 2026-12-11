use sha2::Digest;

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

/// `req` as the API gets it: no `Cookie` and no client `Drover-*` header; the `hd` cookie's sha256 as `Drover-Device`.
pub fn viewer(req: &str) -> String {
    let (head, body) = req.split_once("\r\n\r\n").unwrap_or((req, ""));
    let mut lines = head.split("\r\n");
    let mut out: Vec<String> = lines.next().map(String::from).into_iter().collect();
    let mut device = None;
    for l in lines {
        let name = l.split(':').next().unwrap_or_default().trim().to_ascii_lowercase();
        if name == "cookie" {
            let hd = l
                .split_once(':')
                .map_or("", |c| c.1)
                .split(';')
                .find_map(|c| c.trim().strip_prefix("hd="));
            device = device.or(hd.map(|t| {
                sha2::Sha256::digest(t.as_bytes())
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            }));
        } else if !name.starts_with("drover-") {
            out.push(l.into());
        }
    }
    out.extend(device.map(|d| format!("Drover-Device: {d}")));
    format!("{}\r\n\r\n{body}", out.join("\r\n"))
}

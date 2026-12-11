use flate2::write::GzEncoder;
use flate2::Compression;
use std::io::Write;

/// An event stream's bytes, gzipped and flushed message by message when the client took gzip.
pub struct Stream(Option<GzEncoder<Vec<u8>>>);

impl Stream {
    /// A stream for the request `head`.
    pub fn new(head: &str) -> Self {
        Self(gzip(head).then(|| GzEncoder::new(vec![], Compression::default())))
    }

    /// `msg`'s bytes on the wire: its status line and headers as they are, the rest through the stream's gzip.
    pub fn frame(&mut self, msg: &str) -> std::io::Result<Vec<u8>> {
        let Some(z) = self.0.as_mut() else {
            return Ok(msg.as_bytes().to_vec());
        };
        let (head, body) = match msg.split_once("\r\n\r\n") {
            Some((h, b)) if msg.starts_with("HTTP/") => (format!("{h}\r\nContent-Encoding: gzip\r\n\r\n"), b),
            _ => (String::new(), msg),
        };
        z.write_all(body.as_bytes())?;
        z.flush()?;
        Ok([head.into_bytes(), std::mem::take(z.get_mut())].concat())
    }
}

fn gzip(head: &str) -> bool {
    super::header(head, "accept-encoding").is_some_and(|v| {
        v.split(',').any(|e| {
            let mut it = e.split(';').map(str::trim);
            it.next().is_some_and(|t| t.eq_ignore_ascii_case("gzip")) && it.all(|p| p != "q=0")
        })
    })
}

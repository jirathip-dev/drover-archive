use crate::config::Backup;
use crate::runner::{argv, Out, Runner};
use anyhow::{bail, Result};
use std::path::Path;
use std::time::Duration;

/// An upload or download: up to this long.
const LIMIT: Duration = Duration::from_mins(30);
/// A listing or delete: curl's `--max-time`, so `drover check` never waits on R2 for long.
const QUICK_SECS: &str = "15";
/// A listing or delete: curl's `--connect-timeout`.
const CONNECT_SECS: &str = "5";
/// A listing or delete: the runner's own limit, past curl's `--max-time`.
const QUICK: Duration = Duration::from_secs(20);
const PAGES: usize = 50;

/// One listed object: its key, last-modified time (epoch seconds) and size in bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Object {
    pub key: String,
    pub at: u64,
    pub size: u64,
}

/// The bucket over R2's S3 API through `curl --aws-sigv4`; the key pair reaches curl on stdin (`-K -`), never in argv.
pub struct Bucket<'a> {
    r: &'a dyn Runner,
    b: &'a Backup,
    user: String,
    hide: Vec<String>,
}

impl<'a> Bucket<'a> {
    /// The bucket `b` signed with key `id` and secret `secret`; `hide` are values scrubbed from any error text.
    pub fn new(r: &'a dyn Runner, b: &'a Backup, (id, secret): (&str, &str), hide: Vec<String>) -> Self {
        Bucket {
            r,
            b,
            user: format!("{id}:{secret}"),
            hide,
        }
    }

    fn url(&self, rest: &str) -> String {
        format!("{}/{}{rest}", self.b.endpoint.trim_end_matches('/'), self.b.bucket)
    }

    fn curl(&self, extra: &[&str], url: &str, sha: &str) -> Result<Out> {
        self.curl_for(extra, url, sha, LIMIT)
    }

    fn quick(&self, extra: &[&str], url: &str) -> Result<Out> {
        let mut a = vec!["--max-time", QUICK_SECS, "--connect-timeout", CONNECT_SECS];
        a.extend(extra);
        self.curl_for(&a, url, &empty(), QUICK)
    }

    fn curl_for(&self, extra: &[&str], url: &str, sha: &str, limit: Duration) -> Result<Out> {
        let head = format!("x-amz-content-sha256: {sha}");
        let mut a = argv(&[
            "-sS",
            "--fail-with-body",
            "--aws-sigv4",
            "aws:amz:auto:s3",
            "-K",
            "-",
            "-H",
            &head,
        ]);
        a.extend(argv(extra));
        a.push(url.into());
        let user = self.user.replace('\\', "\\\\").replace('"', "\\\"");
        let o = self.r.run_for("curl", &a, &format!("user = \"{user}\"\n"), limit)?;
        if o.code != 0 {
            let said = format!("{} {}", o.stderr.trim(), o.stdout.trim());
            bail!("curl {url}: exit {}: {}", o.code, scrub(said.trim(), &self.hide));
        }
        Ok(o)
    }

    /// Upload `file` (its SHA-256 `sha`) as `key`.
    pub fn put(&self, key: &str, file: &Path, sha: &str) -> Result<()> {
        let f = file.to_string_lossy();
        self.curl(&["-T", &f], &self.url(&format!("/{key}")), sha).map(drop)
    }

    /// Download `key` to `to`.
    pub fn get(&self, key: &str, to: &Path) -> Result<()> {
        let t = to.to_string_lossy();
        self.curl(&["-o", &t], &self.url(&format!("/{key}")), &empty())
            .map(drop)
    }

    /// Delete `key`.
    pub fn delete(&self, key: &str) -> Result<()> {
        self.quick(&["-X", "DELETE"], &self.url(&format!("/{key}"))).map(drop)
    }

    /// Every object under `prefix`, page by page (up to 50 pages of 1,000).
    pub fn list(&self, prefix: &str) -> Result<Vec<Object>> {
        let (mut all, mut token) = (vec![], None::<String>);
        for _ in 0..PAGES {
            let more = token
                .as_deref()
                .map_or(String::new(), |t| format!("&continuation-token={}", enc(t)));
            let url = self.url(&format!("?list-type=2&prefix={}{more}", enc(prefix)));
            let (objects, next) = parse(&self.quick(&[], &url)?.stdout);
            all.extend(objects);
            token = next;
            if token.is_none() {
                break;
            }
        }
        Ok(all)
    }

    /// The first page (up to 1,000) of objects under `prefix`, in key order; one request.
    pub fn page(&self, prefix: &str) -> Result<Vec<Object>> {
        let url = self.url(&format!("?list-type=2&prefix={}", enc(prefix)));
        Ok(parse(&self.quick(&[], &url)?.stdout).0)
    }
}

/// `text` with each value in `hide` (4 bytes or more) as `***`.
pub fn scrub(text: &str, hide: &[String]) -> String {
    let long = hide.iter().filter(|v| v.len() >= 4);
    long.fold(text.to_string(), |t, v| t.replace(v.as_str(), "***"))
}

fn empty() -> String {
    crate::devices::sha256(b"")
}

fn enc(s: &str) -> String {
    let keep = |b: u8| b.is_ascii_alphanumeric() || b"-_.~".contains(&b);
    let each = |b: &u8| {
        if keep(*b) {
            char::from(*b).to_string()
        } else {
            format!("%{b:02X}")
        }
    };
    s.as_bytes().iter().map(each).collect()
}

fn tag<'t>(s: &'t str, t: &str) -> Option<&'t str> {
    let open = format!("<{t}>");
    let from = s.find(&open)? + open.len();
    let len = s.get(from..)?.find(&format!("</{t}>"))?;
    s.get(from..from + len)
}

fn unescape(s: &str) -> String {
    let pairs = [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&apos;", "'"),
        ("&amp;", "&"),
    ];
    pairs.iter().fold(s.to_string(), |s, (a, b)| s.replace(a, b))
}

/// A `ListObjectsV2` answer's objects and its next continuation token (none: the last page).
pub fn parse(xml: &str) -> (Vec<Object>, Option<String>) {
    let each = |c: &str| {
        let c = c.split("</Contents>").next()?;
        Some(Object {
            key: unescape(tag(c, "Key")?),
            at: crate::usage::epoch(tag(c, "LastModified")?)?,
            size: tag(c, "Size")?.trim().parse().ok()?,
        })
    };
    let objects = xml.split("<Contents>").skip(1).filter_map(each).collect();
    let truncated = tag(xml, "IsTruncated") == Some("true");
    let next = tag(xml, "NextContinuationToken").filter(|_| truncated).map(unescape);
    (objects, next)
}

use super::run::Violation;
use sha2::{Digest, Sha256};

/// `path` with its query dropped and, in the path and the fragment, each id segment (or a segment's trailing `-<id>`) written `:id`.
pub fn route(path: &str) -> String {
    let (path, frag) = path.split_once('#').map_or((path, None), |(p, f)| (p, Some(f)));
    let path = path.split_once('?').map_or(path, |(p, _)| p);
    let ids = |part: &str| part.split('/').map(segment).collect::<Vec<_>>().join("/");
    match frag {
        Some(f) => format!("{}#{}", ids(path), ids(f)),
        None => ids(path),
    }
}

fn segment(s: &str) -> String {
    if is_id(s) {
        return ":id".into();
    }
    match s.rsplit_once('-') {
        Some((head, tail)) if !head.is_empty() && is_id(tail) => format!("{head}-:id"),
        _ => s.into(),
    }
}

fn is_id(s: &str) -> bool {
    let hex = |s: &str| s.chars().all(|c| c.is_ascii_hexdigit());
    let uuid = s.len() == 36 && s.split('-').map(str::len).eq([8, 4, 4, 4, 12]) && hex(&s.replace('-', ""));
    !s.is_empty() && (s.chars().all(|c| c.is_ascii_digit()) || uuid || (s.len() >= 8 && hex(s)))
}

/// The 16-hex sha256 of the violation's property, normalised route and target: its actions are left out, so two paths to one broken control share it.
pub fn fingerprint(v: &Violation) -> String {
    let (role, name) = v
        .target
        .as_ref()
        .map_or(("", ""), |t| (t.role.as_str(), t.name.as_str()));
    let text = [v.property.as_str(), &route(&v.route), role, name].join("\n");
    Sha256::digest(text.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

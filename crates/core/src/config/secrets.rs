use super::Baseline;

pub(super) fn public(k: &str, v: &str) -> bool {
    (k.ends_with(".baseline") && Baseline::try_from(v.to_string()).is_ok())
        || (k == "backup.age_recipient" && v.starts_with("age1"))
        || (k == "backup.endpoint" && v.starts_with("https://") && !v.contains('@'))
        || crate::explore::pins::public(k, v)
}

pub fn secret_like(v: &str) -> bool {
    let words = v
        .split(|c: char| !(c.is_ascii_alphanumeric() || "-_+/=.~".contains(c)))
        .filter(|w| !w.is_empty());
    let b64 = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_=".contains(c));
    let long =
        |p: &str| p.len() >= 32 && p.chars().any(|c| c.is_ascii_digit()) && p.chars().any(|c| c.is_ascii_alphabetic());
    words.into_iter().any(|w| {
        let snake = w
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        crate::lanes::PREFIXES
            .iter()
            .any(|p| w.starts_with(p) && w.len() >= p.len() + 10)
            || (w.starts_with("eyJ") && w.split('.').count() == 3 && w.split('.').all(b64))
            || (!snake && w.split(['.', '/', '-', '_']).any(long))
    })
}

pub(super) fn strings(key: &str, v: &toml::Value) -> Vec<(String, String)> {
    let sub = |k: String, v| strings(&k, v);
    match v {
        toml::Value::String(s) => vec![(key.into(), s.clone())],
        toml::Value::Table(t) => t
            .iter()
            .flat_map(|(k, v)| sub(format!("{key}{}{k}", if key.is_empty() { "" } else { "." }), v))
            .collect(),
        toml::Value::Array(a) => a
            .iter()
            .enumerate()
            .flat_map(|(i, v)| sub(format!("{key}[{i}]"), v))
            .collect(),
        _ => vec![],
    }
}

const QUOTE: usize = 80;

fn heading(l: &str) -> Option<(usize, String)> {
    let level = l.chars().take_while(|c| *c == '#').count();
    let rest = l.get(level..)?;
    (level > 0 && rest.starts_with(' ')).then(|| (level, rest.trim().to_lowercase()))
}

fn is_ac(name: &str) -> bool {
    name == "ac" || name.starts_with("ac ") || name.starts_with("acceptance criteria") || name == "amendments"
}

fn item(l: &str) -> Option<&str> {
    let l = l.trim_start();
    let num = l.trim_start_matches(|c: char| c.is_ascii_digit());
    let rest = (l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")))
        .or_else(|| (num.len() < l.len()).then(|| num.strip_prefix(". ")).flatten())?;
    let rest = ["[ ] ", "[x] ", "[X] "]
        .iter()
        .find_map(|b| rest.strip_prefix(b))
        .unwrap_or(rest);
    Some(rest.trim()).filter(|r| !r.is_empty())
}

fn current(spec: &str) -> String {
    let mut s = spec.to_string();
    while let Some(i) = s.find(crate::triage::FOLDED) {
        let end = s
            .get(i..)
            .and_then(|t| t.find("</details>"))
            .map_or(s.len(), |j| i + j + "</details>".len());
        s.replace_range(i..end, "");
    }
    s
}

fn norm(s: &str) -> String {
    let s = s.trim_start_matches("**Amendment");
    let s = s.split_once("**:").filter(|(h, _)| h.len() < 40).map_or(s, |x| x.1);
    let words: Vec<String> = s
        .split_whitespace()
        .map(|w| {
            w.chars()
                .filter(|c| !matches!(c, '`' | '*' | '"' | '“' | '”' | '>'))
                .collect()
        })
        .filter(|w: &String| !w.is_empty())
        .collect();
    words.join(" ").to_lowercase()
}

/// The issue's acceptance criteria in `spec`, its current text: each list item under an `AC` or `Acceptance criteria` heading, and each line under `## Amendments`.
pub fn lines(spec: &str) -> Vec<String> {
    let mut out = vec![];
    let mut under: Option<(usize, bool)> = None;
    for l in current(spec).lines() {
        if let Some((level, name)) = heading(l) {
            if under.is_none_or(|(u, _)| level <= u) {
                under = is_ac(&name).then_some((level, name == "amendments"));
            }
            continue;
        }
        let Some((_, amend)) = under else { continue };
        let t = l.trim();
        let got = item(l).or_else(|| (amend && t.starts_with("**Amendment")).then_some(t));
        out.extend(got.map(String::from));
    }
    out
}

fn evidence(line: &str) -> bool {
    let low = line.to_lowercase();
    let cut = |c: char| c.is_whitespace() || matches!(c, '`' | '(' | ')' | ',' | ';' | '[' | ']' | '"');
    let file_line = |t: &str| {
        let t = t.trim_end_matches(['.', ':']);
        t.rsplit_once(':').is_some_and(|(p, n)| {
            let n = n.split('-').next().unwrap_or_default();
            !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && p.contains(['.', '/'])
        })
    };
    low.contains("not met:")
        || low
            .split(cut)
            .any(|t| file_line(t) || t.contains("::") || t.starts_with("tests/"))
}

/// Why `pr`'s `## AC check` section fails `spec`'s acceptance criteria: missing, or a line not quoted or without its `file:line`, test or `not met:`; None when it holds or the spec has none.
pub fn missing(spec: &str, pr: &str) -> Option<String> {
    let want = lines(spec);
    if want.is_empty() {
        return None;
    }
    let mut section = None;
    for l in pr.lines() {
        match (heading(l), section.as_mut()) {
            (Some((_, n)), None) if n == "ac check" => section = Some(vec![]),
            (Some((lvl, _)), Some(_)) if lvl <= 2 => break,
            (_, Some(s)) => s.push(l),
            _ => {}
        }
    }
    let how = "quote each AC line of the issue (amendments included) with the `file:line` or test that meets it, or `not met: <why>`";
    let Some(section) = section else {
        return Some(format!("the PR body has no `## AC check` section: {how}"));
    };
    let got: Vec<(String, &str)> = section.iter().map(|l| (norm(l), *l)).collect();
    for a in &want {
        let key: String = norm(a).chars().take(QUOTE).collect();
        match got.iter().find(|(n, _)| n.contains(&key)) {
            None => return Some(format!("the `## AC check` section does not quote AC line `{a}`: {how}")),
            Some((_, l)) if !evidence(l) => {
                return Some(format!(
                    "the `## AC check` line for `{a}` names no `file:line`, test or `not met: <why>`"
                ))
            }
            Some(_) => {}
        }
    }
    None
}

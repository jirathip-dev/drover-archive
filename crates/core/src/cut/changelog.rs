use super::spec::Changelog;
use super::version::Version;
use crate::gate::refused;
use anyhow::Result;

pub(crate) fn detect_unreleased(text: &str) -> Option<(String, bool)> {
    text.lines().find(|l| is_unreleased_heading(l)).map(|l| {
        let trimmed = l.trim();
        let bracketed = trimmed.contains("[Unreleased]") || trimmed.contains("[unreleased]");
        (trimmed.to_string(), bracketed)
    })
}

pub(crate) fn rollover(
    text: &str,
    cfg: &Changelog,
    prev_tag: Option<&str>,
    next: Version,
    next_tag: &str,
    date: &str,
    subjects: &[String],
) -> Result<String> {
    let lines: Vec<&str> = text.lines().collect();
    let had_trailing_nl = text.ends_with('\n');
    let want_unrel = cfg.unreleased.trim();
    let unrel_idx = lines
        .iter()
        .position(|l| l.trim().eq_ignore_ascii_case(want_unrel))
        .or_else(|| {
            want_unrel
                .eq_ignore_ascii_case("## [Unreleased]")
                .then(|| lines.iter().position(|l| is_unreleased_heading(l)))
                .flatten()
        });
    let section_heading = format_section(&cfg.section, next, date);

    let mut out_lines: Vec<String> = if let Some(idx) = unrel_idx {
        roll_unreleased(&lines, idx, cfg, section_heading, subjects)?
    } else {
        insert_release_section(&lines, cfg, section_heading, subjects)?
    };

    update_compare_links(&mut out_lines, prev_tag, next, next_tag);

    let mut out = out_lines.join("\n");
    if had_trailing_nl || !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

fn push_section(res: &mut Vec<String>, section_heading: String, notes: Vec<String>) {
    res.push(section_heading);
    if !notes.is_empty() {
        res.push(String::new());
        res.extend(notes);
    }
}

fn roll_unreleased(
    lines: &[&str],
    idx: usize,
    cfg: &Changelog,
    section_heading: String,
    subjects: &[String],
) -> Result<Vec<String>> {
    let heading = lines.get(idx).copied().unwrap_or(cfg.unreleased.trim());
    let end = find_section_end(lines, idx + 1);
    let body_lines: Vec<&str> = lines.get(idx + 1..end).unwrap_or_default().to_vec();
    let trimmed_body = trim_blank_edges(&body_lines);

    let notes: Vec<String> = if !trimmed_body.is_empty() {
        trimmed_body.into_iter().map(String::from).collect()
    } else if cfg.require_notes {
        return refused(
            "SPEC_INVALID",
            format!("{} Unreleased section is empty and require_notes = true", cfg.path),
        );
    } else {
        fallback_notes(subjects)
    };

    let mut res: Vec<String> = lines
        .get(..idx)
        .unwrap_or_default()
        .iter()
        .map(|l| (*l).to_string())
        .collect();
    res.push(heading.to_string());
    res.push(String::new());
    push_section(&mut res, section_heading, notes);
    if end < lines.len() {
        res.push(String::new());
        res.extend(lines.get(end..).unwrap_or_default().iter().map(|l| (*l).to_string()));
    }
    Ok(res)
}

fn insert_release_section(
    lines: &[&str],
    cfg: &Changelog,
    section_heading: String,
    subjects: &[String],
) -> Result<Vec<String>> {
    if cfg.require_notes {
        return refused(
            "SPEC_INVALID",
            format!(
                "{} has no `{}` section and require_notes = true",
                cfg.path,
                cfg.unreleased.trim()
            ),
        );
    }
    let notes = fallback_notes(subjects);
    let insert_at = lines.iter().position(|l| l.starts_with("## "));
    let mut res: Vec<String> = Vec::new();
    if let Some(pos) = insert_at {
        res.extend(lines.get(..pos).unwrap_or_default().iter().map(|l| (*l).to_string()));
        if res.last().is_some_and(|l| !l.is_empty()) {
            res.push(String::new());
        }
        push_section(&mut res, section_heading, notes);
        res.push(String::new());
        res.extend(lines.get(pos..).unwrap_or_default().iter().map(|l| (*l).to_string()));
    } else {
        res.extend(lines.iter().map(|l| (*l).to_string()));
        if !res.is_empty() && res.last().is_some_and(|l| !l.is_empty()) {
            res.push(String::new());
        }
        push_section(&mut res, section_heading, notes);
    }
    Ok(res)
}

fn format_section(template: &str, next: Version, date: &str) -> String {
    template.replace("{version}", &next.to_string()).replace("{date}", date)
}

fn is_unreleased_heading(line: &str) -> bool {
    let t = line.trim();
    let Some(rest) = t.strip_prefix("## ") else {
        return false;
    };
    let inner = rest.trim().trim_start_matches('[').trim_end_matches(']').trim();
    inner.eq_ignore_ascii_case("unreleased")
}

fn is_ref_link(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('[') && t.contains("]: ")
}

fn find_section_end(lines: &[&str], start: usize) -> usize {
    for (offset, l) in lines.get(start..).unwrap_or_default().iter().enumerate() {
        if l.starts_with("## ") || is_ref_link(l) {
            return start + offset;
        }
    }
    lines.len()
}

fn trim_blank_edges<'a>(lines: &[&'a str]) -> Vec<&'a str> {
    let first = lines.iter().position(|l| !l.trim().is_empty());
    let last = lines.iter().rposition(|l| !l.trim().is_empty());
    match (first, last) {
        (Some(a), Some(b)) if a <= b => lines.get(a..=b).unwrap_or_default().to_vec(),
        _ => Vec::new(),
    }
}

fn fallback_notes(subjects: &[String]) -> Vec<String> {
    let filtered: Vec<&str> = subjects
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if filtered.is_empty() {
        return vec!["### Changes".into(), String::new(), "- Maintenance release.".into()];
    }
    let mut out = vec!["### Changes".into(), String::new()];
    for s in filtered {
        out.push(format!("- {s}"));
    }
    out
}

fn update_compare_links(lines: &mut Vec<String>, prev_tag: Option<&str>, next: Version, next_tag: &str) {
    let Some(idx) = lines.iter().position(|l| {
        let lower = l.trim().to_ascii_lowercase();
        lower.starts_with("[unreleased]: ")
    }) else {
        return;
    };
    let Some(line) = lines.get(idx).cloned() else {
        return;
    };
    let Some((label, rhs)) = line.split_once("]: ") else {
        return;
    };
    let rhs = rhs.trim();
    let Some((base, _)) = rhs.split_once("/compare/") else {
        return;
    };
    let new_unrel = format!("{label}]: {base}/compare/{next_tag}...HEAD");
    if let Some(slot) = lines.get_mut(idx) {
        *slot = new_unrel;
    }
    let version_link = match prev_tag {
        Some(prev) => format!("[{next}]: {base}/compare/{prev}...{next_tag}"),
        None => format!("[{next}]: {base}/releases/tag/{next_tag}"),
    };
    let ver_prefix = format!("[{next}]: ");
    if !lines.iter().any(|l| l.trim().starts_with(&ver_prefix)) {
        lines.insert(idx + 1, version_link);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(require_notes: bool) -> Changelog {
        Changelog {
            path: "CHANGELOG.md".into(),
            unreleased: "## [Unreleased]".into(),
            section: "## [{version}] - {date}".into(),
            require_notes,
        }
    }

    #[test]
    fn rolls_over_unreleased_and_updates_compare_links() {
        let src = "# Changelog\n\n## [Unreleased]\n\n### Added\n- Great feature\n\n## [0.2.4] - 2026-11-01\n\n- Old\n\n[unreleased]: https://example.com/org/repo/compare/v0.2.4...HEAD\n[0.2.4]: https://example.com/org/repo/compare/v0.2.3...v0.2.4\n";
        let got = rollover(
            src,
            &cfg(true),
            Some("v0.2.4"),
            Version {
                major: 0,
                minor: 2,
                patch: 5,
            },
            "v0.2.5",
            "2026-12-13",
            &[],
        )
        .unwrap();
        assert!(got.contains(
            "## [Unreleased]\n\n## [0.2.5] - 2026-12-13\n\n### Added\n- Great feature\n\n## [0.2.4] - 2026-11-01"
        ));
        assert!(got.contains("[unreleased]: https://example.com/org/repo/compare/v0.2.5...HEAD"));
        assert!(got.contains("[0.2.5]: https://example.com/org/repo/compare/v0.2.4...v0.2.5"));
    }

    #[test]
    fn synthesizes_notes_when_unreleased_empty_and_honors_custom_headings() {
        let src = "# Changelog\n\n## Next\n\n## v0.2.4 (2026-11-01)\n\n- Old\n";
        let next = Version {
            major: 0,
            minor: 2,
            patch: 5,
        };
        let custom = Changelog {
            path: "CHANGELOG.md".into(),
            unreleased: "## Next".into(),
            section: "## v{version} ({date})".into(),
            require_notes: true,
        };
        let err = rollover(src, &custom, Some("v0.2.4"), next, "v0.2.5", "2026-12-13", &[])
            .unwrap_err()
            .to_string();
        assert!(err.contains("SPEC_INVALID"), "{err}");

        let custom_opt = Changelog {
            require_notes: false,
            ..custom
        };
        let got = rollover(
            src,
            &custom_opt,
            Some("v0.2.4"),
            next,
            "v0.2.5",
            "2026-12-13",
            &["fix: tighten check".into()],
        )
        .unwrap();
        assert!(got.contains("## Next\n\n## v0.2.5 (2026-12-13)\n\n### Changes\n\n- fix: tighten check"));
    }
}

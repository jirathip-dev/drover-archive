use super::spec::{check_rel_path, ReleaseSpec, Target};
use super::version::Version;
use crate::gate::refused;
use anyhow::{anyhow, Result};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

/// One planned file rewrite produced by the bump engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub path: String,
    pub before: String,
    pub after: String,
}

/// Compute all version-file edits for `spec` targeting `next`.
pub fn plan(root: &Path, spec: &ReleaseSpec, next: Version) -> Result<Vec<Edit>> {
    let mut files: BTreeMap<String, (String, String)> = BTreeMap::new();
    for target in &spec.target {
        match target {
            Target::Cargo { path } => apply_cargo(root, path, next, &mut files)?,
            Target::PackageJson { path } => apply_package_json(root, path, next, &mut files)?,
            Target::Plist { path, key } => {
                edit_file(root, path, &mut files, |cur| bump_plist(path, cur, key, next))?;
            }
            Target::Xcconfig { path, key } => {
                edit_file(root, path, &mut files, |cur| bump_xcconfig(path, cur, key, next))?;
            }
            Target::Pattern { path, template, count } => {
                edit_file(root, path, &mut files, |cur| {
                    bump_pattern(path, cur, template, *count, next)
                })?;
            }
        }
    }
    Ok(files
        .into_iter()
        .filter(|(_, (before, after))| before != after)
        .map(|(path, (before, after))| Edit { path, before, after })
        .collect())
}

pub(crate) fn write_edits(root: &Path, edits: &[Edit]) -> Result<()> {
    for e in edits {
        std::fs::write(root.join(&e.path), &e.after).map_err(|err| anyhow!("cannot write {}: {err}", e.path))?;
    }
    Ok(())
}

pub(crate) fn has_version(root: &Path, spec: &ReleaseSpec, want: Version) -> Result<bool> {
    Ok(plan(root, spec, want)?.is_empty())
}

/// The version the Cargo and package.json targets' own manifests carry, refusing targets that disagree.
pub fn current(root: &Path, spec: &ReleaseSpec) -> Result<Option<Version>> {
    let mut found: Vec<(String, Version)> = Vec::new();
    for target in &spec.target {
        let (rel, raw) = match target {
            Target::Cargo { path } | Target::PackageJson { path } => (
                path,
                std::fs::read_to_string(root.join(path)).map_err(|e| anyhow!("cannot read {path}: {e}"))?,
            ),
            _ => continue,
        };
        let ver = match target {
            Target::Cargo { .. } => {
                let m: CargoManifest = match toml::from_str(&raw) {
                    Ok(m) => m,
                    Err(e) => return refused("SPEC_INVALID", format!("{rel} failed to parse: {e}")),
                };
                let ws = m
                    .workspace
                    .and_then(|w| w.package)
                    .and_then(|p| p.version)
                    .map(toml::Spanned::into_inner);
                ws.or(match m.package.and_then(|p| p.version).map(toml::Spanned::into_inner) {
                    Some(CargoPkgVersion::Str(v)) => Some(v),
                    _ => None,
                })
            }
            _ => match serde_json::from_str::<serde_json::Value>(&raw) {
                Ok(v) => v.get("version").and_then(serde_json::Value::as_str).map(str::to_string),
                Err(e) => return refused("SPEC_INVALID", format!("{rel} failed to parse: {e}")),
            },
        };
        if let Some(v) = ver.and_then(|v| Version::parse_bare(&v).ok()) {
            found.push((rel.clone(), v));
        }
    }
    match found.as_slice() {
        [(a, va), rest @ ..] => match rest.iter().find(|(_, v)| v != va) {
            Some((b, vb)) => refused(
                "VERSION_CONFLICT",
                format!("{a} is at {va} but {b} is at {vb}; make the release targets agree first"),
            ),
            None => Ok(Some(*va)),
        },
        [] => Ok(None),
    }
}

fn edit_file<F>(root: &Path, rel: &str, files: &mut BTreeMap<String, (String, String)>, f: F) -> Result<()>
where
    F: FnOnce(&str) -> Result<String>,
{
    let entry = if let Some(existing) = files.get_mut(rel) {
        existing
    } else {
        let raw = std::fs::read_to_string(root.join(rel)).map_err(|e| anyhow!("cannot read {rel}: {e}"))?;
        files.entry(rel.to_string()).or_insert_with(|| (raw.clone(), raw))
    };
    let updated = f(&entry.1)?;
    entry.1 = updated;
    Ok(())
}

fn apply_spans(text: &str, mut spans: Vec<(Range<usize>, String)>) -> Result<String> {
    spans.sort_by(|a, b| b.0.start.cmp(&a.0.start).then_with(|| b.0.end.cmp(&a.0.end)));
    let mut out = text.to_string();
    let mut prev_start = usize::MAX;
    for (range, rep) in spans {
        if range.end > prev_start || range.start > range.end || range.end > out.len() {
            return Err(anyhow!("overlapping or invalid edit span"));
        }
        out.replace_range(range.clone(), &rep);
        prev_start = range.start;
    }
    Ok(out)
}

#[derive(Deserialize)]
struct CargoManifest {
    package: Option<CargoPackage>,
    workspace: Option<CargoWorkspace>,
    #[serde(default)]
    dependencies: BTreeMap<String, toml::Spanned<CargoDep>>,
    #[serde(default, rename = "dev-dependencies")]
    dev_dependencies: BTreeMap<String, toml::Spanned<CargoDep>>,
    #[serde(default, rename = "build-dependencies")]
    build_dependencies: BTreeMap<String, toml::Spanned<CargoDep>>,
    #[serde(default)]
    target: BTreeMap<String, CargoTargetDeps>,
}

#[derive(Deserialize)]
struct CargoPackage {
    name: Option<String>,
    version: Option<toml::Spanned<CargoPkgVersion>>,
}

enum CargoPkgVersion {
    Str(String),
    Inherited,
}

impl<'de> Deserialize<'de> for CargoPkgVersion {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = CargoPkgVersion;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a version string or workspace-inherited table")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> std::result::Result<Self::Value, E> {
                Ok(CargoPkgVersion::Str(v.to_string()))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> std::result::Result<Self::Value, E> {
                Ok(CargoPkgVersion::Str(v))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> std::result::Result<Self::Value, A::Error> {
                while map
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(CargoPkgVersion::Inherited)
            }
        }
        deserializer.deserialize_any(V)
    }
}

#[derive(Deserialize)]
struct CargoWorkspace {
    #[serde(default)]
    members: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
    package: Option<CargoWsPackage>,
    #[serde(default)]
    dependencies: BTreeMap<String, toml::Spanned<CargoDep>>,
}

#[derive(Deserialize)]
struct CargoWsPackage {
    version: Option<toml::Spanned<String>>,
}

enum CargoDep {
    Str(String),
    Table(CargoDepTable),
}

impl<'de> Deserialize<'de> for CargoDep {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = CargoDep;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a dependency version string or table")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> std::result::Result<Self::Value, E> {
                Ok(CargoDep::Str(v.to_string()))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> std::result::Result<Self::Value, E> {
                Ok(CargoDep::Str(v))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> std::result::Result<Self::Value, A::Error> {
                let mut version = None;
                let mut package = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "version" => version = Some(map.next_value::<toml::Spanned<String>>()?),
                        "package" => package = Some(map.next_value::<String>()?),
                        _ => {
                            let _: serde::de::IgnoredAny = map.next_value()?;
                        }
                    }
                }
                Ok(CargoDep::Table(CargoDepTable { version, package }))
            }
        }
        deserializer.deserialize_any(V)
    }
}

struct CargoDepTable {
    version: Option<toml::Spanned<String>>,
    package: Option<String>,
}

#[derive(Deserialize)]
struct CargoTargetDeps {
    #[serde(default)]
    dependencies: BTreeMap<String, toml::Spanned<CargoDep>>,
    #[serde(default, rename = "dev-dependencies")]
    dev_dependencies: BTreeMap<String, toml::Spanned<CargoDep>>,
    #[serde(default, rename = "build-dependencies")]
    build_dependencies: BTreeMap<String, toml::Spanned<CargoDep>>,
}

type Spans = Vec<(Range<usize>, String)>;

fn read_cargo(root: &Path, rel: &str) -> Result<(String, CargoManifest)> {
    let raw = std::fs::read_to_string(root.join(rel)).map_err(|e| anyhow!("cannot read {rel}: {e}"))?;
    match toml::from_str(&raw) {
        Ok(m) => Ok((raw, m)),
        Err(e) => refused("SPEC_INVALID", format!("{rel} failed to parse: {e}")),
    }
}

fn read_cargo_members(
    root: &Path,
    rel: &str,
    member_paths: &[String],
    internal_names: &mut BTreeSet<String>,
) -> Result<Vec<(String, String, CargoManifest)>> {
    let mut member_manifests: Vec<(String, String, CargoManifest)> = Vec::new();
    for mrel in member_paths {
        if mrel == rel {
            continue;
        }
        let (mraw, mparsed) = read_cargo(root, mrel)?;
        if let Some(name) = mparsed.package.as_ref().and_then(|p| p.name.as_ref()) {
            internal_names.insert(name.clone());
        }
        member_manifests.push((mrel.clone(), mraw, mparsed));
    }
    Ok(member_manifests)
}

fn push_package_version_span(raw: &str, parsed: &CargoManifest, next: Version, spans: &mut Spans) -> Result<()> {
    if let Some(ver) = parsed.package.as_ref().and_then(|p| p.version.as_ref()) {
        if let CargoPkgVersion::Str(cur) = ver.get_ref() {
            push_toml_version_span(raw, ver.span(), cur, next, spans)?;
        }
    }
    Ok(())
}

fn collect_manifest_dep_spans(
    raw: &str,
    parsed: &CargoManifest,
    internal_names: &BTreeSet<String>,
    next: Version,
    spans: &mut Spans,
) -> Result<()> {
    collect_cargo_dep_spans(raw, &parsed.dependencies, internal_names, next, spans)?;
    collect_cargo_dep_spans(raw, &parsed.dev_dependencies, internal_names, next, spans)?;
    collect_cargo_dep_spans(raw, &parsed.build_dependencies, internal_names, next, spans)?;
    for t in parsed.target.values() {
        collect_cargo_dep_spans(raw, &t.dependencies, internal_names, next, spans)?;
        collect_cargo_dep_spans(raw, &t.dev_dependencies, internal_names, next, spans)?;
        collect_cargo_dep_spans(raw, &t.build_dependencies, internal_names, next, spans)?;
    }
    Ok(())
}

fn write_spans(
    root: &Path,
    rel: &str,
    files: &mut BTreeMap<String, (String, String)>,
    raw: &str,
    spans: Spans,
) -> Result<()> {
    edit_file(root, rel, files, |cur| {
        if cur == raw {
            apply_spans(raw, spans)
        } else {
            Ok(cur.to_string())
        }
    })
}

struct CargoTarget {
    raw: String,
    parsed: CargoManifest,
    members: Vec<(String, String, CargoManifest)>,
    names: BTreeSet<String>,
}

fn read_cargo_target(root: &Path, rel: &str) -> Result<CargoTarget> {
    let (raw, parsed) = read_cargo(root, rel)?;
    let base_dir = Path::new(rel).parent().unwrap_or_else(|| Path::new(""));
    let member_paths: Vec<String> = if let Some(ws) = &parsed.workspace {
        discover_cargo_members(root, base_dir, &ws.members, &ws.exclude)?
    } else {
        Vec::new()
    };
    let mut names: BTreeSet<String> = BTreeSet::new();
    if let Some(name) = parsed.package.as_ref().and_then(|p| p.name.as_ref()) {
        names.insert(name.clone());
    }
    let members = read_cargo_members(root, rel, &member_paths, &mut names)?;
    Ok(CargoTarget {
        raw,
        parsed,
        members,
        names,
    })
}

pub(crate) fn cargo_crates(root: &Path, targets: &[Target]) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for t in targets {
        if let Target::Cargo { path } = t {
            names.append(&mut read_cargo_target(root, path)?.names);
        }
    }
    Ok(names)
}

fn apply_cargo(root: &Path, rel: &str, next: Version, files: &mut BTreeMap<String, (String, String)>) -> Result<()> {
    let CargoTarget {
        raw,
        parsed,
        members: member_manifests,
        names: internal_names,
    } = read_cargo_target(root, rel)?;

    let mut root_spans: Spans = Vec::new();
    if let Some(ver) = parsed
        .workspace
        .as_ref()
        .and_then(|w| w.package.as_ref())
        .and_then(|p| p.version.as_ref())
    {
        push_toml_version_span(&raw, ver.span(), ver.get_ref(), next, &mut root_spans)?;
    }
    push_package_version_span(&raw, &parsed, next, &mut root_spans)?;
    if let Some(ws) = &parsed.workspace {
        collect_cargo_dep_spans(&raw, &ws.dependencies, &internal_names, next, &mut root_spans)?;
    }
    collect_manifest_dep_spans(&raw, &parsed, &internal_names, next, &mut root_spans)?;
    write_spans(root, rel, files, &raw, root_spans)?;

    for (mrel, mraw, mparsed) in member_manifests {
        let mut spans: Spans = Vec::new();
        push_package_version_span(&mraw, &mparsed, next, &mut spans)?;
        collect_manifest_dep_spans(&mraw, &mparsed, &internal_names, next, &mut spans)?;
        write_spans(root, &mrel, files, &mraw, spans)?;
    }
    Ok(())
}

fn collect_cargo_dep_spans(
    raw: &str,
    deps: &BTreeMap<String, toml::Spanned<CargoDep>>,
    internal: &BTreeSet<String>,
    next: Version,
    spans: &mut Vec<(Range<usize>, String)>,
) -> Result<()> {
    for (key, dep) in deps {
        match dep.get_ref() {
            CargoDep::Str(val) => {
                if internal.contains(key) {
                    push_toml_req_span(raw, dep.span(), val, next, spans)?;
                }
            }
            CargoDep::Table(tbl) => {
                let pkg = tbl.package.as_deref().unwrap_or(key.as_str());
                if internal.contains(pkg) {
                    if let Some(ver) = &tbl.version {
                        push_toml_req_span(raw, ver.span(), ver.get_ref(), next, spans)?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn push_toml_version_span(
    raw: &str,
    span: Range<usize>,
    _cur: &str,
    next: Version,
    spans: &mut Vec<(Range<usize>, String)>,
) -> Result<()> {
    let slice = raw.get(span.clone()).ok_or_else(|| anyhow!("TOML span out of range"))?;
    let quote = slice.chars().next().filter(|c| matches!(c, '"' | '\'')).unwrap_or('"');
    spans.push((span, format!("{quote}{next}{quote}")));
    Ok(())
}

fn push_toml_req_span(
    raw: &str,
    span: Range<usize>,
    cur: &str,
    next: Version,
    spans: &mut Vec<(Range<usize>, String)>,
) -> Result<()> {
    let Some(updated) = bump_req_str(cur, next) else {
        return Ok(());
    };
    let slice = raw.get(span.clone()).ok_or_else(|| anyhow!("TOML span out of range"))?;
    let quote = slice.chars().next().filter(|c| matches!(c, '"' | '\'')).unwrap_or('"');
    spans.push((span, format!("{quote}{updated}{quote}")));
    Ok(())
}

fn bump_req_str(cur: &str, next: Version) -> Option<String> {
    let trimmed = cur.trim();
    if trimmed.is_empty() || trimmed.contains(',') {
        return None;
    }
    for skip in [
        "workspace:",
        "file:",
        "link:",
        "portal:",
        "patch:",
        "catalog:",
        "npm:",
        "git",
        "http",
    ] {
        if trimmed.starts_with(skip) {
            return None;
        }
    }
    let prefix_len = trimmed
        .bytes()
        .take_while(|b| matches!(b, b'^' | b'~' | b'=' | b'>' | b'<' | b' '))
        .count();
    let prefix = trimmed.get(..prefix_len).unwrap_or_default();
    let rest = trimmed.get(prefix_len..).unwrap_or_default();
    if rest.is_empty() || !rest.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
        return None;
    }
    if !rest.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    Some(format!("{prefix}{next}"))
}

fn discover_cargo_members(root: &Path, base_dir: &Path, members: &[String], exclude: &[String]) -> Result<Vec<String>> {
    let mut found = BTreeSet::new();
    for pat in members {
        for dir in expand_dir_glob(root, base_dir, pat)? {
            let rel_dir = dir
                .strip_prefix(root)
                .map_err(|_| anyhow!("member outside repo root"))?;
            let rel_dir_str = to_slash(rel_dir);
            if exclude.iter().any(|ex| glob_match(ex, &rel_dir_str)) {
                continue;
            }
            let manifest = dir.join("Cargo.toml");
            if manifest.is_file() {
                let rel_file = to_slash(manifest.strip_prefix(root).unwrap_or(&manifest));
                check_rel_path(&rel_file)?;
                found.insert(rel_file);
            }
        }
    }
    Ok(found.into_iter().collect())
}

fn apply_package_json(
    root: &Path,
    rel: &str,
    next: Version,
    files: &mut BTreeMap<String, (String, String)>,
) -> Result<()> {
    let raw = std::fs::read_to_string(root.join(rel)).map_err(|e| anyhow!("cannot read {rel}: {e}"))?;
    let val: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => return refused("SPEC_INVALID", format!("{rel} failed to parse: {e}")),
    };
    let base_dir = Path::new(rel).parent().unwrap_or_else(|| Path::new(""));

    let mut internal_names = BTreeSet::new();
    if let Some(name) = val.get("name").and_then(serde_json::Value::as_str) {
        internal_names.insert(name.to_string());
    }

    let mut member_paths = Vec::new();
    let pats = extract_npm_workspaces(&val);
    let mut seen = BTreeSet::new();
    for pat in pats {
        if pat.starts_with('!') {
            continue;
        }
        for dir in expand_dir_glob(root, base_dir, &pat)? {
            let pkg = dir.join("package.json");
            if pkg.is_file() {
                let rel_pkg = to_slash(pkg.strip_prefix(root).unwrap_or(&pkg));
                if rel_pkg != rel {
                    seen.insert(rel_pkg);
                }
            }
        }
    }
    for mrel in seen {
        let mraw = std::fs::read_to_string(root.join(&mrel)).map_err(|e| anyhow!("cannot read {mrel}: {e}"))?;
        let mval: serde_json::Value = match serde_json::from_str(&mraw) {
            Ok(v) => v,
            Err(e) => return refused("SPEC_INVALID", format!("{mrel} failed to parse: {e}")),
        };
        if let Some(name) = mval.get("name").and_then(serde_json::Value::as_str) {
            internal_names.insert(name.to_string());
        }
        member_paths.push(mrel);
    }

    edit_file(root, rel, files, |cur| {
        bump_one_package_json(cur, &internal_names, next)
    })?;
    for mrel in member_paths {
        edit_file(root, &mrel, files, |cur| {
            bump_one_package_json(cur, &internal_names, next)
        })?;
    }
    Ok(())
}

fn extract_npm_workspaces(val: &serde_json::Value) -> Vec<String> {
    match val.get("workspaces") {
        Some(serde_json::Value::Array(arr)) => arr
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(String::from)
            .collect(),
        Some(serde_json::Value::Object(obj)) => obj
            .get("packages")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .map(String::from)
            .collect(),
        _ => Vec::new(),
    }
}

fn bump_one_package_json(text: &str, internal: &BTreeSet<String>, next: Version) -> Result<String> {
    let spans = find_package_json_spans(text, internal, next)?;
    apply_spans(text, spans)
}

fn find_package_json_spans(
    text: &str,
    internal: &BTreeSet<String>,
    next: Version,
) -> Result<Vec<(Range<usize>, String)>> {
    let bytes = text.as_bytes();
    let mut i = skip_ws(bytes, 0);
    if bytes.get(i) != Some(&b'{') {
        return Err(anyhow!("package.json root must be an object"));
    }
    i += 1;
    let mut spans = Vec::new();
    let dep_sections = [
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
    ];
    loop {
        i = skip_ws(bytes, i);
        if bytes.get(i) == Some(&b'}') || i >= bytes.len() {
            break;
        }
        let (key, next_i) = read_json_string(text, i)?;
        i = skip_ws(bytes, next_i);
        if bytes.get(i) != Some(&b':') {
            return Err(anyhow!("expected ':' in package.json"));
        }
        i = skip_ws(bytes, i + 1);
        if key == "version" && bytes.get(i) == Some(&b'"') {
            let (val_span, end_i) = read_json_string_span(text, i)?;
            spans.push((val_span, format!("\"{next}\"")));
            i = end_i;
        } else if dep_sections.contains(&key.as_str()) && bytes.get(i) == Some(&b'{') {
            i = scan_json_dep_object(text, i, internal, next, &mut spans)?;
        } else {
            i = skip_json_value(text, i)?;
        }
        i = skip_ws(bytes, i);
        if bytes.get(i) == Some(&b',') {
            i += 1;
        }
    }
    Ok(spans)
}

fn scan_json_dep_object(
    text: &str,
    start: usize,
    internal: &BTreeSet<String>,
    next: Version,
    spans: &mut Vec<(Range<usize>, String)>,
) -> Result<usize> {
    let bytes = text.as_bytes();
    let mut i = start + 1;
    loop {
        i = skip_ws(bytes, i);
        if bytes.get(i) == Some(&b'}') {
            return Ok(i + 1);
        }
        if i >= bytes.len() {
            return Err(anyhow!("unterminated object in package.json"));
        }
        let (dep_name, next_i) = read_json_string(text, i)?;
        i = skip_ws(bytes, next_i);
        if bytes.get(i) != Some(&b':') {
            return Err(anyhow!("expected ':' in dependencies"));
        }
        i = skip_ws(bytes, i + 1);
        if internal.contains(&dep_name) && bytes.get(i) == Some(&b'"') {
            let (val_span, end_i) = read_json_string_span(text, i)?;
            let raw_val = text.get(val_span.clone()).unwrap_or_default();
            if let Ok(decoded) = serde_json::from_str::<String>(raw_val) {
                if let Some(updated) = bump_req_str(&decoded, next) {
                    spans.push((val_span, format!("\"{updated}\"")));
                }
            }
            i = end_i;
        } else {
            i = skip_json_value(text, i)?;
        }
        i = skip_ws(bytes, i);
        if bytes.get(i) == Some(&b',') {
            i += 1;
        }
    }
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    i
}

fn read_json_string_span(text: &str, start: usize) -> Result<(Range<usize>, usize)> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'"') {
        return Err(anyhow!("expected JSON string"));
    }
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes.get(i) {
            Some(b'\\') => i += 2,
            Some(b'"') => return Ok((start..i + 1, i + 1)),
            _ => i += 1,
        }
    }
    Err(anyhow!("unterminated JSON string"))
}

fn read_json_string(text: &str, start: usize) -> Result<(String, usize)> {
    let (span, end) = read_json_string_span(text, start)?;
    let slice = text.get(span).ok_or_else(|| anyhow!("invalid JSON string span"))?;
    let val: String = serde_json::from_str(slice)?;
    Ok((val, end))
}

fn skip_json_value(text: &str, start: usize) -> Result<usize> {
    let bytes = text.as_bytes();
    let i = skip_ws(bytes, start);
    match bytes.get(i) {
        Some(b'"') => Ok(read_json_string_span(text, i)?.1),
        Some(b'{') => {
            let mut cur = i + 1;
            loop {
                cur = skip_ws(bytes, cur);
                if bytes.get(cur) == Some(&b'}') {
                    return Ok(cur + 1);
                }
                let (_, after_key) = read_json_string_span(text, cur)?;
                cur = skip_ws(bytes, after_key);
                if bytes.get(cur) != Some(&b':') {
                    return Err(anyhow!("expected ':' in JSON object"));
                }
                cur = skip_json_value(text, cur + 1)?;
                cur = skip_ws(bytes, cur);
                if bytes.get(cur) == Some(&b',') {
                    cur += 1;
                }
            }
        }
        Some(b'[') => {
            let mut cur = i + 1;
            loop {
                cur = skip_ws(bytes, cur);
                if bytes.get(cur) == Some(&b']') {
                    return Ok(cur + 1);
                }
                cur = skip_json_value(text, cur)?;
                cur = skip_ws(bytes, cur);
                if bytes.get(cur) == Some(&b',') {
                    cur += 1;
                }
            }
        }
        Some(_) => {
            let mut cur = i;
            while let Some(&b) = bytes.get(cur) {
                if b.is_ascii_whitespace() || matches!(b, b',' | b'}' | b']') {
                    break;
                }
                cur += 1;
            }
            Ok(cur)
        }
        None => Err(anyhow!("unexpected EOF in JSON")),
    }
}

fn bump_plist(rel: &str, text: &str, key: &str, next: Version) -> Result<String> {
    let needle = format!("<key>{key}</key>");
    let Some(pos) = text.find(&needle) else {
        return refused("SPEC_INVALID", format!("plist `{rel}` is missing key `{key}`"));
    };
    let after_key = pos + needle.len();
    let rest = text.get(after_key..).unwrap_or_default();
    let ws_len = rest.len() - rest.trim_start().len();
    let val_start = after_key + ws_len;
    let val_rest = text.get(val_start..).unwrap_or_default();
    let Some(inner_rest) = val_rest.strip_prefix("<string>") else {
        return refused(
            "SPEC_INVALID",
            format!("plist `{rel}` key `{key}` is not followed by `<string>`"),
        );
    };
    let Some(close_rel) = inner_rest.find("</string>") else {
        return refused(
            "SPEC_INVALID",
            format!("plist `{rel}` key `{key}` has unterminated `<string>`"),
        );
    };
    let inner_start = val_start + "<string>".len();
    apply_spans(text, vec![(inner_start..inner_start + close_rel, next.to_string())])
}

fn bump_xcconfig(rel: &str, text: &str, want_key: &str, next: Version) -> Result<String> {
    let mut matched = false;
    let mut out_lines = Vec::new();
    let had_nl = text.ends_with('\n');
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") {
            out_lines.push(line.to_string());
            continue;
        }
        if let Some((lhs, rhs)) = line.split_once('=') {
            if lhs.trim() == want_key {
                matched = true;
                let (val_part, comment_part) = match rhs.find("//") {
                    Some(c) => (rhs.get(..c).unwrap_or_default(), rhs.get(c..).unwrap_or_default()),
                    None => (rhs, ""),
                };
                let lead_ws = val_part.len() - val_part.trim_start().len();
                let trail_ws = val_part.len() - val_part.trim_end().len();
                let lead = val_part.get(..lead_ws).unwrap_or(" ");
                let trail = val_part
                    .get(val_part.len().saturating_sub(trail_ws)..)
                    .unwrap_or_default();
                let rebuilt = if comment_part.is_empty() {
                    format!("{lhs}={lead}{next}")
                } else {
                    format!("{lhs}={lead}{next}{trail}{comment_part}")
                };
                out_lines.push(rebuilt);
                continue;
            }
        }
        out_lines.push(line.to_string());
    }
    if !matched {
        return refused("SPEC_INVALID", format!("xcconfig `{rel}` is missing key `{want_key}`"));
    }
    let mut out = out_lines.join("\n");
    if had_nl {
        out.push('\n');
    }
    Ok(out)
}

fn bump_pattern(rel: &str, text: &str, template: &str, count: usize, next: Version) -> Result<String> {
    let Some((prefix, suffix)) = template.split_once("{version}") else {
        return refused(
            "SPEC_INVALID",
            format!("pattern target `{rel}` `match` must include `{{version}}`"),
        );
    };
    let mut spans = Vec::new();
    let mut search_from = 0;
    while search_from <= text.len() {
        let rest = text.get(search_from..).unwrap_or_default();
        let rel_pos = if prefix.is_empty() {
            find_next_semver_start(rest)
        } else {
            rest.find(prefix)
        };
        let Some(pos) = rel_pos else {
            break;
        };
        let match_start = search_from + pos;
        let ver_start = match_start + prefix.len();
        let after_prefix = text.get(ver_start..).unwrap_or_default();
        if let Some(ver_len) = scan_semver_prefix(after_prefix) {
            let ver_end = ver_start + ver_len;
            let after_ver = text.get(ver_end..).unwrap_or_default();
            if after_ver.starts_with(suffix) {
                spans.push((ver_start..ver_end, next.to_string()));
                search_from = ver_end + suffix.len();
                if search_from == match_start {
                    search_from += 1;
                }
                continue;
            }
        }
        search_from = match_start + 1;
        while search_from < text.len() && !text.is_char_boundary(search_from) {
            search_from += 1;
        }
    }
    if spans.len() != count {
        return refused(
            "SPEC_INVALID",
            format!(
                "pattern target `{rel}` matched {} time(s), expected {count}",
                spans.len()
            ),
        );
    }
    apply_spans(text, spans)
}

fn find_next_semver_start(s: &str) -> Option<usize> {
    for (idx, ch) in s.char_indices() {
        if ch.is_ascii_digit() && scan_semver_prefix(s.get(idx..).unwrap_or_default()).is_some() {
            return Some(idx);
        }
    }
    None
}

fn scan_semver_prefix(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0;
    for part in 0..3 {
        let start = i;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == start {
            return None;
        }
        if i - start > 1 && bytes.get(start) == Some(&b'0') {
            return None;
        }
        if part < 2 {
            if bytes.get(i) != Some(&b'.') {
                return None;
            }
            i += 1;
        }
    }
    if bytes.get(i).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'.') {
        return None;
    }
    Some(i)
}

fn expand_dir_glob(root: &Path, base_dir: &Path, pat: &str) -> Result<Vec<PathBuf>> {
    let clean = pat.trim().trim_start_matches("./");
    if clean.is_empty() {
        return Ok(Vec::new());
    }
    check_rel_path(clean)?;
    let start_dir = if base_dir.as_os_str().is_empty() {
        root.to_path_buf()
    } else {
        root.join(base_dir)
    };
    let parts: Vec<&str> = clean.split('/').filter(|p| !p.is_empty()).collect();
    let mut dirs = vec![start_dir];
    for part in parts {
        let mut next = Vec::new();
        for d in dirs {
            if part == "**" {
                collect_subdirs_recursive(&d, &mut next);
            } else if part.contains('*') || part.contains('?') {
                if let Ok(rd) = std::fs::read_dir(&d) {
                    for entry in rd.flatten() {
                        let p = entry.path();
                        if p.is_dir() {
                            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                                if glob_match(part, name) {
                                    next.push(p);
                                }
                            }
                        }
                    }
                }
            } else {
                let cand = d.join(part);
                if cand.is_dir() {
                    next.push(cand);
                }
            }
        }
        dirs = next;
    }
    dirs.sort();
    dirs.dedup();
    Ok(dirs)
}

fn collect_subdirs_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    out.push(dir.to_path_buf());
    if let Ok(rd) = std::fs::read_dir(dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() && p.file_name().and_then(|n| n.to_str()) != Some(".git") {
                collect_subdirs_recursive(&p, out);
            }
        }
    }
}

fn glob_match(pat: &str, text: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star_p, mut star_t) = (None, 0);
    while ti < t.len() {
        if p.get(pi) == Some(&'?') || p.get(pi) == t.get(ti) {
            pi += 1;
            ti += 1;
        } else if p.get(pi) == Some(&'*') {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while p.get(pi) == Some(&'*') {
        pi += 1;
    }
    pi == p.len()
}

fn to_slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cut::spec::Lockfile;
    use std::fs;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("drover-cut-bump-{name}-{}", crate::runner::pid()));
        fs::remove_dir_all(&p).ok();
        fs::create_dir_all(&p).ok();
        p
    }

    #[test]
    fn bumps_cargo_workspace_preserving_comments_and_pure_path_deps() {
        let d = tmp("cargo");
        fs::create_dir_all(d.join("crates/a")).ok();
        fs::create_dir_all(d.join("crates/b")).ok();
        fs::write(
            d.join("Cargo.toml"),
            "# keep comment\n[workspace]\nmembers = [\"crates/*\"]\n\n[workspace.package]\nversion = \"0.2.4\"\n\n[workspace.dependencies]\nfoo-a = { path = \"crates/a\", version = \"^0.2.4\" }\nfoo-b = { path = \"crates/b\" }\nserde = \"1.0.0\"\n",
        )
        .ok();
        fs::write(
            d.join("crates/a/Cargo.toml"),
            "[package]\nname = \"foo-a\"\nversion.workspace = true\n",
        )
        .ok();
        fs::write(
            d.join("crates/b/Cargo.toml"),
            "[package]\nname = \"foo-b\"\nversion = \"0.2.4\"\n\n[dependencies]\nfoo-a = { path = \"../a\", version = \"=0.2.4\" }\n",
        )
        .ok();
        let spec = ReleaseSpec {
            tag_prefix: "v".into(),
            lockfile: Lockfile::None,
            target: vec![Target::Cargo {
                path: "Cargo.toml".into(),
            }],
            changelog: None,
            generate: None,
        };
        let next = Version {
            major: 0,
            minor: 2,
            patch: 5,
        };
        let edits = plan(&d, &spec, next).unwrap();
        write_edits(&d, &edits).unwrap();
        let root = fs::read_to_string(d.join("Cargo.toml")).unwrap();
        assert!(root.starts_with("# keep comment\n"), "{root}");
        assert!(root.contains("version = \"0.2.5\""), "{root}");
        assert!(
            root.contains("foo-a = { path = \"crates/a\", version = \"^0.2.5\" }"),
            "{root}"
        );
        assert!(root.contains("foo-b = { path = \"crates/b\" }\n"), "{root}");
        assert!(root.contains("serde = \"1.0.0\""), "{root}");
        let a = fs::read_to_string(d.join("crates/a/Cargo.toml")).unwrap();
        assert!(a.contains("version.workspace = true"), "{a}");
        let b = fs::read_to_string(d.join("crates/b/Cargo.toml")).unwrap();
        assert!(b.contains("version = \"0.2.5\""), "{b}");
        assert!(b.contains("foo-a = { path = \"../a\", version = \"=0.2.5\" }"), "{b}");
        assert!(has_version(&d, &spec, next).unwrap());
        fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn bumps_package_json_plist_xcconfig_and_pattern() {
        let d = tmp("multi");
        fs::create_dir_all(d.join("packages/ui")).unwrap();
        fs::write(
            d.join("package.json"),
            "{\n  \"name\": \"root-app\",\n  \"version\": \"0.2.4\",\n  \"workspaces\": [\"packages/*\"],\n  \"dependencies\": {\n    \"@app/ui\": \"^0.2.4\",\n    \"local-ws\": \"workspace:*\"\n  }\n}\n",
        )
        .unwrap();
        fs::write(
            d.join("packages/ui/package.json"),
            "{\n  \"name\": \"@app/ui\",\n  \"version\": \"0.2.4\"\n}\n",
        )
        .unwrap();
        fs::write(
            d.join("Info.plist"),
            "<dict>\n  <key>CFBundleShortVersionString</key>\n  <string>0.2.4</string>\n</dict>\n",
        )
        .unwrap();
        fs::write(
            d.join("App.xcconfig"),
            "// comment\nMARKETING_VERSION = 0.2.4 // inline\n",
        )
        .unwrap();
        fs::write(d.join("version.txt"), "VERSION = \"0.2.4\"\n").unwrap();
        let spec = ReleaseSpec {
            tag_prefix: "v".into(),
            lockfile: Lockfile::None,
            target: vec![
                Target::PackageJson {
                    path: "package.json".into(),
                },
                Target::Plist {
                    path: "Info.plist".into(),
                    key: "CFBundleShortVersionString".into(),
                },
                Target::Xcconfig {
                    path: "App.xcconfig".into(),
                    key: "MARKETING_VERSION".into(),
                },
                Target::Pattern {
                    path: "version.txt".into(),
                    template: "VERSION = \"{version}\"".into(),
                    count: 1,
                },
            ],
            changelog: None,
            generate: None,
        };
        let next = Version {
            major: 0,
            minor: 2,
            patch: 5,
        };
        let edits = plan(&d, &spec, next).unwrap();
        write_edits(&d, &edits).unwrap();
        let pkg = fs::read_to_string(d.join("package.json")).unwrap();
        assert!(pkg.contains("\"version\": \"0.2.5\""), "{pkg}");
        assert!(pkg.contains("\"@app/ui\": \"^0.2.5\""), "{pkg}");
        assert!(pkg.contains("\"local-ws\": \"workspace:*\""), "{pkg}");
        let ui = fs::read_to_string(d.join("packages/ui/package.json")).unwrap();
        assert!(ui.contains("\"version\": \"0.2.5\""), "{ui}");
        let plist = fs::read_to_string(d.join("Info.plist")).unwrap();
        assert!(plist.contains("<string>0.2.5</string>"), "{plist}");
        let xc = fs::read_to_string(d.join("App.xcconfig")).unwrap();
        assert!(xc.contains("MARKETING_VERSION = 0.2.5 // inline"), "{xc}");
        let pat = fs::read_to_string(d.join("version.txt")).unwrap();
        assert_eq!(pat, "VERSION = \"0.2.5\"\n");
        fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn bad_manifest_returns_typed_refusal() {
        let d = tmp("bad-manifest");
        fs::write(d.join("Cargo.toml"), "not = [valid toml").unwrap();
        let spec = ReleaseSpec {
            tag_prefix: "v".into(),
            lockfile: Lockfile::None,
            target: vec![Target::Cargo {
                path: "Cargo.toml".into(),
            }],
            changelog: None,
            generate: None,
        };
        let err = plan(
            &d,
            &spec,
            Version {
                major: 0,
                minor: 1,
                patch: 0,
            },
        )
        .unwrap_err();
        assert_eq!(
            err.downcast_ref::<crate::gate::Refusal>().map(|r| r.code),
            Some("SPEC_INVALID")
        );
        fs::remove_dir_all(&d).ok();
    }
}

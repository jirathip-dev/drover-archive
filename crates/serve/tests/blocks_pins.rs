use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

fn toml_at(rel: &str) -> toml::Value {
    toml::from_str(&std::fs::read_to_string(root().join(rel)).unwrap()).unwrap()
}

fn commit(source: &str) -> Option<&str> {
    source.split_once('#').map(|(_, c)| c)
}

#[test]
fn every_blocks_pin_is_one_release_across_cargo_the_cli_and_npm() {
    let lock = toml_at("Cargo.lock");
    let blocks: Vec<(&str, &str, &str)> = lock["package"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["name"].as_str().unwrap().starts_with("blocks"))
        .map(|p| {
            (
                p["name"].as_str().unwrap(),
                p["version"].as_str().unwrap(),
                p["source"].as_str().unwrap(),
            )
        })
        .collect();
    let names: BTreeSet<&str> = blocks.iter().map(|b| b.0).collect();
    for n in ["blocks", "blocks-cli", "blocks-core", "blocks-html", "blocks-guard"] {
        assert!(names.contains(n), "Cargo.lock has no {n}: {names:?}");
    }
    let (_, version, source) = blocks[0];
    for b in &blocks {
        assert_eq!(
            (b.1, b.2),
            (version, source),
            "{} is not at the pin of {}",
            b.0,
            blocks[0].0
        );
    }
    let npm: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root().join("web/package-lock.json")).unwrap()).unwrap();
    let pkg = &npm["packages"]["node_modules/@jirathip-dev/blocks"];
    assert_eq!(
        pkg["version"].as_str(),
        Some(version),
        "npm @jirathip-dev/blocks: {pkg}"
    );
    assert_eq!(
        commit(pkg["resolved"].as_str().unwrap()),
        commit(source),
        "npm @jirathip-dev/blocks resolves another commit than Cargo's blocks pin ({source}): {pkg}"
    );
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() && !p.ends_with("target") {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

fn blocks_crates_used(dir: &Path) -> BTreeSet<String> {
    let mut files = vec![];
    rust_files(dir, &mut files);
    let mut used = BTreeSet::new();
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        for (i, _) in text.match_indices("blocks") {
            if text[..i]
                .chars()
                .last()
                .is_some_and(|c| c.is_alphanumeric() || "_:.\"/-#".contains(c))
            {
                continue;
            }
            let name: String = text[i..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let after = &text[i + name.len()..];
            if (name == "blocks" || name.starts_with("blocks_"))
                && (after.starts_with("::") || after.starts_with(" as "))
            {
                used.insert(name.replace('_', "-"));
            }
        }
    }
    used
}

#[test]
fn each_crate_names_only_the_blocks_crates_its_code_uses() {
    let ws = toml_at("Cargo.toml");
    for member in ws["workspace"]["members"].as_array().unwrap() {
        let member = member.as_str().unwrap();
        let manifest = toml_at(&format!("{member}/Cargo.toml"));
        let named: BTreeSet<String> = ["dependencies", "dev-dependencies"]
            .iter()
            .filter_map(|t| manifest.get(*t).and_then(toml::Value::as_table))
            .flat_map(|t| t.keys())
            .filter(|k| *k == "blocks" || k.starts_with("blocks-"))
            .cloned()
            .collect();
        assert_eq!(
            named,
            blocks_crates_used(&root().join(member)),
            "{member}/Cargo.toml names other blocks crates than its code uses"
        );
    }
}

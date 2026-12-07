use crate::events::Json;
use crate::Ctx;
use anyhow::{ensure, Result};
use serde_json::Value;
use std::io::Write;
use std::path::PathBuf;

fn root(ctx: &Ctx) -> PathBuf {
    ctx.state.parent().unwrap_or(&ctx.state).join("reports")
}

/// `drover report [ID]`: each report's id, note and bundle path, newest first; with an id, its bundle.
pub fn show(ctx: &Ctx, out: &mut dyn Write, id: Option<&str>) -> Result<()> {
    if let Some(id) = id {
        let p = root(ctx).join(id).join("bundle.json");
        ensure!(!id.contains('/') && p.exists(), "no report {id}");
        return Ok(write!(out, "{}", std::fs::read_to_string(p)?)?);
    }
    let mut all: Vec<_> = std::fs::read_dir(root(ctx)).map_or(vec![], |d| d.flatten().map(|e| e.path()).collect());
    all.sort();
    for p in all.iter().rev().map(|p| p.join("bundle.json")) {
        let b: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap_or_default()).unwrap_or_default();
        let s = |k: &str| b.at(k).as_str().unwrap_or_default().to_string();
        writeln!(out, "{}  {}  {}", s("id"), s("note"), p.display())?;
    }
    Ok(())
}

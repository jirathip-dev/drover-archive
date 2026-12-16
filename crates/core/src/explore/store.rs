use super::run::Violation;
use crate::Ctx;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// A known trace: the violation it reproduces, and when it was last seen red and green.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceRecord {
    pub fp: String,
    pub violation: Violation,
    pub first_run: u64,
    pub first_sha: String,
    pub last_red: Option<(u64, String)>,
    pub green_since: Option<u64>,
    pub filing: Filing,
    pub reopened: bool,
}

/// Where a trace stands against the `explore_items_max` cap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Filing {
    Waiting { regression_of: Option<u64> },
    Filed,
}

/// One fleet's trace store: `<state dir>/explore/<fleet>/`, a `<fp>.json` record and the tool's `<fp>.bin` trace per fingerprint.
#[derive(Debug, Clone)]
pub struct Store(PathBuf);

impl Store {
    /// The store of `fleet` beside this host's `state.db`.
    pub fn of(ctx: &Ctx, fleet: &str) -> Store {
        let state = ctx.state.parent().unwrap_or_else(|| Path::new("."));
        Store(state.join("explore").join(fleet))
    }

    /// The tool's trace file of `fp`.
    pub fn trace(&self, fp: &str) -> PathBuf {
        self.0.join(format!("{fp}.bin"))
    }

    /// Every record, oldest `first_run` first; an unreadable record is an error naming its file.
    pub fn list(&self) -> Result<Vec<TraceRecord>> {
        let Ok(dir) = std::fs::read_dir(&self.0) else {
            return Ok(vec![]);
        };
        let mut all = vec![];
        for e in dir
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        {
            let p = e.path();
            let text = std::fs::read_to_string(&p)?;
            all.push(serde_json::from_str::<TraceRecord>(&text).with_context(|| format!("read {}", p.display()))?);
        }
        all.sort_by(|a, b| (a.first_run, &a.fp).cmp(&(b.first_run, &b.fp)));
        Ok(all)
    }

    /// The one record whose fingerprint starts with `fp` (an fp8 is enough).
    pub fn get(&self, fp: &str) -> Result<TraceRecord> {
        let mut hits = self
            .list()?
            .into_iter()
            .filter(|t| !fp.is_empty() && t.fp.starts_with(fp));
        match (hits.next(), hits.next()) {
            (Some(t), None) => Ok(t),
            (None, _) => bail!("no stored trace {fp} in {}", self.0.display()),
            (Some(_), Some(_)) => bail!("{fp} names more than one stored trace: give more of it"),
        }
    }

    /// Drop `fp`'s record and tool trace; one already gone is no error.
    pub fn remove(&self, fp: &str) -> Result<()> {
        for ext in ["json", "bin"] {
            match std::fs::remove_file(self.0.join(format!("{fp}.{ext}"))) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }

    /// Write `rec` and, when given, its tool trace; each file lands by rename, so writing it twice does what writing it once did.
    pub fn put(&self, rec: &TraceRecord, trace: Option<&Path>) -> Result<()> {
        std::fs::create_dir_all(&self.0)?;
        let land = |name: String, bytes: &[u8]| -> Result<()> {
            let tmp = self.0.join(format!(".{name}.tmp"));
            std::fs::write(&tmp, bytes)?;
            Ok(std::fs::rename(&tmp, self.0.join(name))?)
        };
        if let Some(t) = trace {
            land(
                format!("{}.bin", rec.fp),
                &std::fs::read(t).with_context(|| format!("read {}", t.display()))?,
            )?;
        }
        land(
            format!("{}.json", rec.fp),
            serde_json::to_string_pretty(rec)?.as_bytes(),
        )
    }
}

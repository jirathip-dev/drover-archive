use super::{pulses_in, rebuild_in, rows};
use crate::events::{self, Event};
use anyhow::Result;
use rusqlite::{params, Connection, TransactionBehavior};
use std::path::Path;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS events (seq INTEGER PRIMARY KEY, ts INTEGER NOT NULL, fleet TEXT NOT NULL, issue INTEGER,
    type TEXT NOT NULL, json TEXT NOT NULL, archived INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS events_issue ON events (fleet, issue, type);
CREATE INDEX IF NOT EXISTS events_fleetwide ON events (type, fleet, seq) WHERE issue IS NULL;
CREATE INDEX IF NOT EXISTS events_type ON events (type);
CREATE TABLE IF NOT EXISTS leases (key TEXT PRIMARY KEY, pid INTEGER NOT NULL, host TEXT NOT NULL, at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL, data TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS devices (n INTEGER PRIMARY KEY, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS push (n INTEGER PRIMARY KEY, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS callers (n INTEGER PRIMARY KEY, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS snapshot (n INTEGER PRIMARY KEY AUTOINCREMENT, key TEXT UNIQUE NOT NULL, ts INTEGER NOT NULL,
    json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS processed (id TEXT PRIMARY KEY, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS host_view (host TEXT PRIMARY KEY, link TEXT NOT NULL, since INTEGER NOT NULL, why TEXT,
    boot TEXT, n INTEGER, heard INTEGER, build TEXT, load TEXT);
CREATE TABLE IF NOT EXISTS lane_view (host TEXT NOT NULL, key TEXT NOT NULL, heard INTEGER NOT NULL, json TEXT NOT NULL,
    PRIMARY KEY (host, key));
CREATE TABLE IF NOT EXISTS states (fleet TEXT NOT NULL, issue INTEGER NOT NULL, done INTEGER NOT NULL, json TEXT NOT NULL,
    PRIMARY KEY (fleet, issue));
CREATE TABLE IF NOT EXISTS lanes (lane TEXT PRIMARY KEY, seq INTEGER NOT NULL, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS pulses (key TEXT PRIMARY KEY, seq INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS asks (seq INTEGER PRIMARY KEY, fleet TEXT NOT NULL, id TEXT, issue INTEGER, agent TEXT,
    twin TEXT, json TEXT NOT NULL, rank INTEGER, closed TEXT, at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS asks_twin ON asks (twin);
CREATE TABLE IF NOT EXISTS issues (fleet TEXT NOT NULL, number INTEGER NOT NULL, title TEXT NOT NULL,
    body TEXT NOT NULL, state TEXT NOT NULL, reason TEXT, labels TEXT NOT NULL, created INTEGER NOT NULL,
    updated INTEGER NOT NULL, rev INTEGER NOT NULL, closed INTEGER, PRIMARY KEY (fleet, number));
CREATE TABLE IF NOT EXISTS issue_comments (id INTEGER PRIMARY KEY, fleet TEXT NOT NULL, number INTEGER NOT NULL,
    author TEXT NOT NULL, association TEXT NOT NULL, body TEXT NOT NULL, at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS issue_comments_issue ON issue_comments (fleet, number);
CREATE TABLE IF NOT EXISTS prs (fleet TEXT NOT NULL, number INTEGER NOT NULL, issue INTEGER, branch TEXT NOT NULL,
    base TEXT NOT NULL, title TEXT NOT NULL, body TEXT NOT NULL, head_sha TEXT NOT NULL, state TEXT NOT NULL,
    labels TEXT NOT NULL DEFAULT '[]', merge_sha TEXT, mergeable TEXT, mergeable_at TEXT, created INTEGER NOT NULL,
    updated INTEGER NOT NULL, merged INTEGER, closed INTEGER, PRIMARY KEY (fleet, number));
CREATE INDEX IF NOT EXISTS prs_branch ON prs (fleet, branch);
CREATE TABLE IF NOT EXISTS statuses (fleet TEXT NOT NULL, head_sha TEXT NOT NULL, context TEXT NOT NULL,
    state TEXT NOT NULL, text TEXT NOT NULL, url TEXT, at INTEGER NOT NULL, PRIMARY KEY (fleet, head_sha, context));
CREATE TABLE IF NOT EXISTS pipeline_runs (id INTEGER PRIMARY KEY AUTOINCREMENT, fleet TEXT NOT NULL,
    pipeline TEXT NOT NULL, trig TEXT NOT NULL, sha TEXT NOT NULL, at_ref TEXT NOT NULL DEFAULT '', state TEXT NOT NULL,
    queued_at INTEGER NOT NULL, started_at INTEGER, finished_at INTEGER, host TEXT, pid INTEGER NOT NULL DEFAULT 0,
    attempt INTEGER NOT NULL DEFAULT 0, resolved INTEGER NOT NULL DEFAULT 0, why TEXT NOT NULL DEFAULT '');
CREATE INDEX IF NOT EXISTS pipeline_runs_state ON pipeline_runs (fleet, state);
CREATE INDEX IF NOT EXISTS pipeline_runs_sha ON pipeline_runs (fleet, pipeline, sha);
CREATE TABLE IF NOT EXISTS pipeline_steps (run_id INTEGER NOT NULL, idx INTEGER NOT NULL, name TEXT NOT NULL,
    state TEXT NOT NULL, exit_code INTEGER, log_path TEXT NOT NULL, kept_dir TEXT NOT NULL, started_at INTEGER,
    finished_at INTEGER, approved INTEGER NOT NULL DEFAULT 0, card TEXT, spec TEXT NOT NULL, PRIMARY KEY (run_id, idx));
CREATE INDEX IF NOT EXISTS events_started ON events (json_extract(json, '$.agent'), json_extract(json, '$.pane'))
    WHERE type = 'spawn-started';
CREATE INDEX IF NOT EXISTS events_action ON events (json_extract(json, '$.action_id'))
    WHERE type IN ('intent', 'done', 'failed');
CREATE INDEX IF NOT EXISTS events_thread ON events (json_extract(json, '$.thread'))
    WHERE type IN ('thread-msg', 'thread-read');";

const LANE_COLUMNS: &str = "ALTER TABLE lanes ADD COLUMN fleet TEXT; ALTER TABLE lanes ADD COLUMN issue INTEGER;
ALTER TABLE lanes ADD COLUMN agent TEXT;";

const LANE_KEYS: &str = "CREATE INDEX IF NOT EXISTS lanes_issue ON lanes (issue, fleet);
CREATE INDEX IF NOT EXISTS lanes_agent ON lanes (agent);
DROP INDEX events_issue; CREATE INDEX events_issue ON events (fleet, issue, type);";

const CHECKS_TO_RUNS: &str = "
INSERT INTO pipeline_runs (fleet, pipeline, trig, sha, at_ref, state, queued_at, started_at, finished_at, host, pid,
    resolved)
SELECT fleet, 'check', 'head', head_sha, '', CASE WHEN state IN ('queued', 'running') THEN 'queued' ELSE state END,
    queued_at, CASE WHEN state IN ('queued', 'running') THEN NULL ELSE started_at END, finished_at, host, 0,
    state NOT IN ('queued', 'running')
FROM checks ORDER BY queued_at;
INSERT INTO pipeline_steps (run_id, idx, name, state, log_path, kept_dir, started_at, finished_at, spec)
SELECT r.id, 0, c.name, c.state, c.log_path, substr(c.log_path, 1, length(c.log_path) - 4) || '.files', c.started_at,
    c.finished_at, json_object('name', c.name, 'run', '')
FROM checks c JOIN pipeline_runs r ON r.fleet = c.fleet AND r.sha = c.head_sha AND r.pipeline = 'check'
WHERE c.state NOT IN ('queued', 'running');
DROP TABLE checks;";

pub(super) fn upgrade(c: &mut Connection, state: &Path) -> Result<()> {
    let version = |c: &Connection| c.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0));
    if version(c)? < 5 {
        lanes_to_5(c, state)?;
    }
    if version(c)? < 6 {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if version(&tx)? < 6 {
            let q = "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'checks'";
            if tx.query_row(q, [], |r| r.get::<_, u64>(0))? == 1 {
                tx.execute_batch(CHECKS_TO_RUNS)?;
            }
            tx.pragma_update(None, "user_version", 6)?;
            tx.commit()?;
        }
    }
    add_columns(
        c,
        7,
        &[
            ("pipeline_runs", "tree", "TEXT NOT NULL DEFAULT ''"),
            ("pipeline_runs", "spec_id", "TEXT NOT NULL DEFAULT ''"),
            ("pipeline_runs", "reused_from", "INTEGER"),
        ],
        "CREATE INDEX IF NOT EXISTS pipeline_runs_tree ON pipeline_runs (fleet, pipeline, tree)",
    )?;
    add_columns(
        c,
        8,
        &[
            ("pipeline_runs", "infra", "INTEGER NOT NULL DEFAULT 0"),
            ("pipeline_runs", "build", "TEXT NOT NULL DEFAULT ''"),
            ("pipeline_steps", "timeouts", "INTEGER NOT NULL DEFAULT 0"),
        ],
        "",
    )?;
    add_columns(
        c,
        9,
        &[
            ("pipeline_runs", "base", "TEXT NOT NULL DEFAULT ''"),
            ("pipeline_runs", "ord", "TEXT NOT NULL DEFAULT 'chain'"),
            ("pipeline_steps", "reused_from", "INTEGER"),
        ],
        RESULTS,
    )?;
    add_columns(c, 10, &[("pipeline_runs", "cold", "INTEGER NOT NULL DEFAULT 0")], "")?;
    if version(c)? < 11 {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if version(&tx)? < 11 {
            tx.execute_batch(crate::search::SCHEMA)?;
            crate::search::backfill(&tx)?;
            tx.pragma_update(None, "user_version", 11)?;
            tx.commit()?;
        }
    }
    if version(c)? < 12 {
        crate::search::backfill_lanes(c, state)?;
        c.pragma_update(None, "user_version", 12)?;
    }
    Ok(())
}

fn lanes_to_5(c: &mut Connection, state: &Path) -> Result<()> {
    let version = |c: &Connection| c.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0));
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if version(&tx)? >= 5 {
        return Ok(());
    }
    if version(&tx)? < 1 {
        offload_all(&tx, state)?;
    }
    if version(&tx)? < 2 {
        tx.execute_batch(&format!("DROP TABLE lanes; {SCHEMA}"))?;
    }
    let v = version(&tx)?;
    let q = "SELECT COUNT(*) FROM pragma_table_info('lanes') WHERE name = 'fleet'";
    if tx.query_row(q, [], |r| r.get::<_, u64>(0))? == 0 {
        tx.execute_batch(LANE_COLUMNS)?;
    }
    if v < 5 {
        tx.execute_batch(LANE_KEYS)?;
    }
    if v < 4 {
        rebuild_in(&tx, state)?;
    } else if v < 5 {
        let q = "UPDATE lanes SET fleet = json_extract(json, '$.fleet'), issue = json_extract(json, '$.issue'), \
            agent = json_extract(json, '$.agent')";
        tx.execute_batch(q)?;
        pulses_in(&tx)?;
    }
    tx.pragma_update(None, "user_version", 5)?;
    tx.commit()?;
    Ok(())
}

const RESULTS: &str = "CREATE TABLE IF NOT EXISTS check_results (fleet TEXT NOT NULL, tree TEXT NOT NULL,
    base TEXT NOT NULL DEFAULT '', part TEXT NOT NULL, platform TEXT NOT NULL, run_id INTEGER NOT NULL,
    step_idx INTEGER NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (fleet, tree, base, part, platform));
UPDATE pipeline_runs SET state = 'success' WHERE state = 'reused';
ALTER TABLE pipeline_runs DROP COLUMN reused_from;";

fn add_columns(c: &mut Connection, to: u32, cols: &[(&str, &str, &str)], then: &str) -> Result<()> {
    if c.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))? >= to {
        return Ok(());
    }
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if tx.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))? >= to {
        return Ok(());
    }
    for (table, col, ty) in cols {
        let q = format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = ?1");
        if tx.query_row(&q, [col], |r| r.get::<_, u64>(0))? == 0 {
            tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {col} {ty}"))?;
        }
    }
    tx.execute_batch(then)?;
    tx.pragma_update(None, "user_version", to)?;
    tx.commit()?;
    Ok(())
}

fn offload_all(c: &Connection, state: &Path) -> Result<()> {
    let big = rows(
        c,
        "type = 'build-cloned' AND json_extract(json, '$.errors[0]') IS NOT NULL AND seq > ?1",
        0,
    )?;
    for e in big {
        let data = events::offload(state, e.data)?;
        let json = serde_json::to_string(&Event { seq: 0, data, ..e })?;
        c.execute("UPDATE events SET json = ?2 WHERE seq = ?1", params![e.seq, json])?;
    }
    Ok(())
}

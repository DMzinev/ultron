//! Idempotent v1-v4 SQLite DDL migrations.

use rusqlite::{params, Connection};

use crate::error::Result;

pub const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS repositories (
    id TEXT PRIMARY KEY,
    root_path TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS analysis_runs (
    id TEXT PRIMARY KEY,
    repository_id TEXT NOT NULL,
    commit_hash TEXT,
    created_at TEXT NOT NULL,
    health_score REAL NOT NULL,
    FOREIGN KEY(repository_id) REFERENCES repositories(id)
);

CREATE TABLE IF NOT EXISTS file_records (
    run_id TEXT NOT NULL,
    path TEXT NOT NULL,
    language TEXT NOT NULL,
    category TEXT NOT NULL,
    line_count INTEGER NOT NULL,
    sha256_hash TEXT NOT NULL,
    is_hub INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(run_id, path),
    FOREIGN KEY(run_id) REFERENCES analysis_runs(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS symbol_records (
    run_id TEXT NOT NULL,
    file_path TEXT NOT NULL,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    line_start INTEGER NOT NULL,
    line_end INTEGER NOT NULL,
    complexity INTEGER NOT NULL DEFAULT 1,
    signature_json TEXT,
    PRIMARY KEY(run_id, file_path, name, line_start),
    FOREIGN KEY(run_id) REFERENCES analysis_runs(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS dependency_edges (
    run_id TEXT NOT NULL,
    source_path TEXT NOT NULL,
    target_path TEXT NOT NULL,
    kind TEXT NOT NULL,
    weight REAL NOT NULL DEFAULT 1.0,
    PRIMARY KEY(run_id, source_path, target_path, kind),
    FOREIGN KEY(run_id) REFERENCES analysis_runs(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_files_path ON file_records(path);
CREATE INDEX IF NOT EXISTS idx_symbols_file ON symbol_records(file_path);
CREATE INDEX IF NOT EXISTS idx_edges_src ON dependency_edges(source_path);
CREATE INDEX IF NOT EXISTS idx_edges_tgt ON dependency_edges(target_path);
"#;

pub const SCHEMA_V2: &str = r#"
CREATE TABLE IF NOT EXISTS visions (
    repo_id TEXT PRIMARY KEY,
    summary TEXT NOT NULL,
    goals_json TEXT NOT NULL,
    non_goals_json TEXT NOT NULL,
    decisions_json TEXT NOT NULL,
    rules_json TEXT NOT NULL,
    locked INTEGER NOT NULL DEFAULT 0,
    content_hash TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
"#;

pub const SCHEMA_V3: &str = r#"
CREATE TABLE IF NOT EXISTS steps (
    id TEXT PRIMARY KEY,
    repo_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    title TEXT NOT NULL,
    intent TEXT NOT NULL,
    allowed_files_json TEXT NOT NULL,
    forbidden_files_json TEXT NOT NULL,
    acceptance_criteria_json TEXT NOT NULL,
    verify_cmd TEXT,
    token_budget INTEGER NOT NULL,
    status TEXT NOT NULL,
    execution_mode TEXT NOT NULL,
    worktree_branch TEXT,
    worktree_path TEXT,
    runner_pid INTEGER,
    started_at TEXT,
    last_gate_json TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_steps_single_active
    ON steps(repo_id)
    WHERE status IN ('running', 'gated');

CREATE INDEX IF NOT EXISTS idx_steps_repo_seq
    ON steps(repo_id, seq);
"#;

pub const SCHEMA_V4: &str = r#"
CREATE TABLE IF NOT EXISTS telemetry_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    repo_id TEXT NOT NULL,
    step_id TEXT,
    actor TEXT NOT NULL,
    packet_tokens INTEGER NOT NULL,
    neighborhood_baseline_tokens INTEGER NOT NULL,
    gate_passed INTEGER NOT NULL,
    blocked_count INTEGER NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_telemetry_repo
    ON telemetry_events(repo_id, created_at);
"#;

pub const SCHEMA_V5_DONE: i64 = 5;

pub const SCHEMA_V6: &str = r#"
CREATE TABLE IF NOT EXISTS chat_messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    repo_id TEXT NOT NULL,
    role TEXT NOT NULL,
    posture TEXT NOT NULL,
    content TEXT NOT NULL,
    step_id TEXT,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_chat_repo_id
    ON chat_messages(repo_id, id);

CREATE TABLE IF NOT EXISTS focus_pins (
    repo_id TEXT NOT NULL,
    path TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('file', 'doc')),
    created_at TEXT NOT NULL,
    PRIMARY KEY(repo_id, path)
);

CREATE TABLE IF NOT EXISTS cockpit_settings (
    repo_id TEXT PRIMARY KEY,
    posture TEXT NOT NULL DEFAULT 'plan' CHECK (posture IN ('challenge', 'plan', 'build')),
    strict_gate INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL
);
"#;

fn table_has_column(conn: &Connection, table: &str, col: &str) -> Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == col {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn run_migrations(conn: &mut Connection) -> Result<()> {
    let now = chrono::Utc::now().to_rfc3339();
    for (version, ddl) in [
        (1_i64, SCHEMA_V1),
        (2_i64, SCHEMA_V2),
        (3_i64, SCHEMA_V3),
        (4_i64, SCHEMA_V4),
    ] {
        conn.execute_batch(ddl)?;
        conn.execute(
            "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
            params![version, now],
        )?;
    }

    // Schema v5: additive human <-> agent handoff columns on steps (idempotent).
    if !table_has_column(conn, "steps", "agent_summary")? {
        conn.execute("ALTER TABLE steps ADD COLUMN agent_summary TEXT", [])?;
    }
    if !table_has_column(conn, "steps", "human_feedback")? {
        conn.execute("ALTER TABLE steps ADD COLUMN human_feedback TEXT", [])?;
    }
    conn.execute(
        "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (5, ?1)",
        params![now],
    )?;

    // Schema v6: Cockpit persisted chat thread, focus pins, and posture/strict gate settings.
    conn.execute_batch(SCHEMA_V6)?;
    conn.execute(
        "INSERT OR IGNORE INTO schema_migrations (version, applied_at) VALUES (6, ?1)",
        params![now],
    )?;

    Ok(())
}

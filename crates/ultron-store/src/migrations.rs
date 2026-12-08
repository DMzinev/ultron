//! Topological migration runner with embedded DDL schemas.

use crate::error::Result;
use rusqlite::Connection;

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
    PRIMARY KEY(run_id, file_path, name),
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

CREATE TABLE IF NOT EXISTS mission_envelopes (
    id TEXT PRIMARY KEY,
    mission_hash TEXT NOT NULL UNIQUE,
    target_file TEXT NOT NULL,
    intent TEXT NOT NULL,
    envelope_json TEXT NOT NULL,
    status TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_files_path ON file_records(path);
CREATE INDEX IF NOT EXISTS idx_symbols_file ON symbol_records(file_path);
CREATE INDEX IF NOT EXISTS idx_edges_src ON dependency_edges(source_path);
CREATE INDEX IF NOT EXISTS idx_edges_tgt ON dependency_edges(target_path);
"#;

pub const SCHEMA_V2: &str = r#"
CREATE TABLE IF NOT EXISTS lore_entities (
    id TEXT PRIMARY KEY,
    repository_id TEXT NOT NULL,
    category TEXT NOT NULL,
    name TEXT NOT NULL,
    canonical_definition TEXT NOT NULL,
    traits_json TEXT NOT NULL DEFAULT '{}',
    tags TEXT NOT NULL DEFAULT '',
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS lore_invariants (
    id TEXT PRIMARY KEY,
    entity_id TEXT NOT NULL,
    rule_type TEXT NOT NULL,
    severity TEXT NOT NULL,
    expression TEXT NOT NULL,
    rationale TEXT NOT NULL,
    created_at TEXT NOT NULL,
    FOREIGN KEY(entity_id) REFERENCES lore_entities(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS lore_relations (
    source_entity_id TEXT NOT NULL,
    target_entity_id TEXT NOT NULL,
    relation_kind TEXT NOT NULL,
    weight REAL NOT NULL DEFAULT 1.0,
    PRIMARY KEY(source_entity_id, target_entity_id, relation_kind),
    FOREIGN KEY(source_entity_id) REFERENCES lore_entities(id) ON DELETE CASCADE,
    FOREIGN KEY(target_entity_id) REFERENCES lore_entities(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS lore_invariant_audit (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL,
    invariant_id TEXT NOT NULL,
    target_file TEXT NOT NULL,
    status TEXT NOT NULL,
    observed_value TEXT,
    detected_at TEXT NOT NULL,
    FOREIGN KEY(invariant_id) REFERENCES lore_invariants(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_lore_entities_repo ON lore_entities(repository_id);
CREATE INDEX IF NOT EXISTS idx_lore_invariants_entity ON lore_invariants(entity_id);
CREATE INDEX IF NOT EXISTS idx_lore_relations_src ON lore_relations(source_entity_id);
CREATE INDEX IF NOT EXISTS idx_lore_relations_tgt ON lore_relations(target_entity_id);
CREATE INDEX IF NOT EXISTS idx_lore_audit_run ON lore_invariant_audit(run_id);
CREATE INDEX IF NOT EXISTS idx_lore_audit_inv ON lore_invariant_audit(invariant_id);
"#;

pub fn run_migrations(conn: &mut Connection) -> Result<()> {
    // Migration 001: Schema V1
    conn.execute_batch(SCHEMA_V1)?;

    let mut stmt = conn.prepare("SELECT COUNT(*) FROM schema_migrations WHERE version = 1")?;
    let count: i64 = stmt.query_row([], |row| row.get(0))?;

    if count == 0 {
        let now = chrono::Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (1, ?1)",
            [&now],
        )?;
    }

    // Migration 006: Schema V2
    conn.execute_batch(SCHEMA_V2)?;

    let mut stmt2 = conn.prepare("SELECT COUNT(*) FROM schema_migrations WHERE version = 2")?;
    let count2: i64 = stmt2.query_row([], |row| row.get(0))?;

    if count2 == 0 {
        let now = chrono::Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (2, ?1)",
            [&now],
        )?;
    }

    let mut stmt6 = conn.prepare("SELECT COUNT(*) FROM schema_migrations WHERE version = 6")?;
    let count6: i64 = stmt6.query_row([], |row| row.get(0))?;

    if count6 == 0 {
        let now = chrono::Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (6, ?1)",
            [&now],
        )?;
    }

    Ok(())
}

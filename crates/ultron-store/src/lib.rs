//! SQLite WAL persistence layer for Ultron v2 harness state and SystemGraph snapshots.

pub mod cockpit;
pub mod error;
pub mod migrations;
pub mod steps;
pub mod telemetry;
pub mod vision;

use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{params, Connection, OptionalExtension};
use ultron_core::{
    DependencyEdge, EdgeKind, FileCategory, FileRecord, Language, PosixPath, RunId, Signature,
    SymbolKind, SymbolRecord, SystemGraph,
};

pub use cockpit::{
    validate_pin_kind, validate_posture, ChatMessage, CockpitSettings, FocusPin, NewChatMessage,
};
pub use error::{Result, StoreError};
pub use migrations::{run_migrations, SCHEMA_V1, SCHEMA_V2, SCHEMA_V3, SCHEMA_V4, SCHEMA_V6};
pub use steps::NewStep;
pub use telemetry::TelemetrySummary;
pub use vision::{hash_vision_markdown, parse_vision_markdown, render_vision_markdown};

/// SQLite-backed persistent repository and harness store.
pub struct SqliteStore {
    conn: Arc<Mutex<Connection>>,
}

impl SqliteStore {
    /// Open or create a persistent database file with WAL mode.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let mut conn = Connection::open(path)?;
        Self::configure_connection(&mut conn)?;
        run_migrations(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Open an in-memory SQLite database (ideal for tests and ephemeral runs).
    pub fn in_memory() -> Result<Self> {
        let mut conn = Connection::open_in_memory()?;
        Self::configure_connection(&mut conn)?;
        run_migrations(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn configure_connection(conn: &mut Connection) -> Result<()> {
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;
            "#,
        )?;
        Ok(())
    }

    pub(crate) fn lock_conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Lightweight revision fingerprint for live UI/client sync without rescanning files.
    pub fn state_revision(&self, repo_id: &str) -> Result<String> {
        let conn = self.lock_conn();
        let vision_sig: String = conn
            .query_row(
                "SELECT COALESCE(content_hash, '') || ':' || COALESCE(locked, 0) || ':' || COALESCE(updated_at, '') FROM visions WHERE repo_id = ?1",
                [repo_id],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or_default();
        let (step_count, step_updated): (i64, String) = conn.query_row(
            "SELECT COUNT(*), COALESCE(MAX(updated_at), '') FROM steps WHERE repo_id = ?1",
            [repo_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let telemetry_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM telemetry_events WHERE repo_id = ?1",
            [repo_id],
            |row| row.get(0),
        )?;
        let chat_sig: String = conn.query_row(
            "SELECT COUNT(*) || ':' || COALESCE(MAX(id), 0) || ':' || COALESCE(SUM(id), 0) FROM chat_messages WHERE repo_id = ?1",
            [repo_id],
            |row| row.get(0),
        )?;
        let focus_sig: String = conn
            .query_row(
                "SELECT COALESCE(GROUP_CONCAT(item, ','), '') FROM (SELECT kind || ':' || path AS item FROM focus_pins WHERE repo_id = ?1 ORDER BY kind ASC, path ASC)",
                [repo_id],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or_default();
        let settings_sig: String = conn
            .query_row(
                "SELECT COALESCE(posture, 'plan') || ':' || COALESCE(strict_gate, 0) || ':' || COALESCE(updated_at, '') FROM cockpit_settings WHERE repo_id = ?1",
                [repo_id],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or_default();
        Ok(format!(
            "{vision_sig}|{step_count}:{step_updated}|{telemetry_count}|{chat_sig}|{focus_sig}|{settings_sig}"
        ))
    }

    /// List applied schema migration versions in ascending order.
    pub fn applied_migration_versions(&self) -> Result<Vec<i64>> {
        let conn = self.lock_conn();
        let mut stmt =
            conn.prepare("SELECT version FROM schema_migrations ORDER BY version ASC")?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        let mut versions = Vec::new();
        for row in rows {
            versions.push(row?);
        }
        Ok(versions)
    }

    /// Check whether a table exists in the database schema.
    pub fn table_exists(&self, table_name: &str) -> Result<bool> {
        let conn = self.lock_conn();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [table_name],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    /// Save a complete SystemGraph snapshot under a given RunId.
    pub fn save_graph_snapshot(
        &self,
        run_id: &RunId,
        repo_id: &str,
        repo_root: &str,
        health_score: f64,
        graph: &SystemGraph,
    ) -> Result<()> {
        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;
        let now = chrono::Utc::now().to_rfc3339();

        tx.execute(
            "INSERT INTO repositories (id, root_path, created_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO NOTHING",
            params![repo_id, repo_root, now],
        )?;

        tx.execute(
            "INSERT INTO analysis_runs (id, repository_id, commit_hash, created_at, health_score)
             VALUES (?1, ?2, NULL, ?3, ?4)",
            params![run_id.0, repo_id, now, health_score],
        )?;

        {
            let mut stmt = tx.prepare(
                "INSERT INTO file_records (run_id, path, language, category, line_count, sha256_hash, is_hub)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for file in graph.files.values() {
                stmt.execute(params![
                    run_id.0,
                    file.path.as_str(),
                    serde_json::to_string(&file.language)?,
                    serde_json::to_string(&file.category)?,
                    file.line_count as i64,
                    file.sha256_hash,
                    if file.is_hub { 1 } else { 0 },
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO symbol_records (run_id, file_path, name, kind, line_start, line_end, complexity, signature_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for (file_path, syms) in &graph.symbols {
                for sym in syms {
                    let signature_json = sym
                        .signature
                        .as_ref()
                        .map(serde_json::to_string)
                        .transpose()?;
                    stmt.execute(params![
                        run_id.0,
                        file_path.as_str(),
                        sym.name,
                        serde_json::to_string(&sym.kind)?,
                        sym.line_start as i64,
                        sym.line_end as i64,
                        sym.cyclomatic_complexity as i64,
                        signature_json,
                    ])?;
                }
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT OR IGNORE INTO dependency_edges (run_id, source_path, target_path, kind, weight)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for edge_idx in graph.graph.edge_indices() {
                let edge = &graph.graph[edge_idx];
                stmt.execute(params![
                    run_id.0,
                    edge.source.as_str(),
                    edge.target.as_str(),
                    serde_json::to_string(&edge.kind)?,
                    edge.weight,
                ])?;
            }
        }

        tx.commit()?;
        Ok(())
    }

    /// Load a complete SystemGraph snapshot by RunId.
    pub fn load_graph_snapshot(&self, run_id: &RunId) -> Result<SystemGraph> {
        let conn = self.lock_conn();
        let mut graph = SystemGraph::new();

        {
            let mut stmt = conn.prepare(
                "SELECT path, language, category, line_count, sha256_hash, is_hub
                 FROM file_records WHERE run_id = ?1",
            )?;
            let rows = stmt.query_map([&run_id.0], |row| {
                let path_str: String = row.get(0)?;
                let lang_raw: String = row.get(1)?;
                let cat_raw: String = row.get(2)?;
                let lines: i64 = row.get(3)?;
                let hash: String = row.get(4)?;
                let is_hub: i64 = row.get(5)?;

                let lang = serde_json::from_str::<Language>(&lang_raw).unwrap_or_else(|_| {
                    Language::from_extension(path_str.split('.').next_back().unwrap_or(""))
                });
                let mut rec = FileRecord::new(PosixPath::new(path_str), lang, lines as usize, hash);
                if let Ok(cat) = serde_json::from_str::<FileCategory>(&cat_raw) {
                    rec.category = cat;
                }
                rec.is_hub = is_hub != 0;
                Ok(rec)
            })?;

            for res in rows {
                graph.add_file(res?);
            }
        }

        {
            let mut stmt = conn.prepare(
                "SELECT file_path, name, kind, line_start, line_end, complexity, signature_json
                 FROM symbol_records WHERE run_id = ?1",
            )?;
            let rows = stmt.query_map([&run_id.0], |row| {
                let file_str: String = row.get(0)?;
                let name: String = row.get(1)?;
                let kind_raw: String = row.get(2)?;
                let start: i64 = row.get(3)?;
                let end: i64 = row.get(4)?;
                let complexity: i64 = row.get(5)?;
                let sig_json: Option<String> = row.get(6)?;

                let kind =
                    serde_json::from_str::<SymbolKind>(&kind_raw).unwrap_or(SymbolKind::Function);
                let file_path = PosixPath::new(file_str);
                let mut sym =
                    SymbolRecord::new(file_path.clone(), name, kind, start as u32, end as u32);
                sym.cyclomatic_complexity = complexity as u32;
                if let Some(raw) = sig_json {
                    sym.signature = serde_json::from_str::<Signature>(&raw).ok();
                }
                Ok((file_path, sym))
            })?;

            for res in rows {
                let (path, sym) = res?;
                graph.add_symbols(path, vec![sym]);
            }
        }

        {
            let mut stmt = conn.prepare(
                "SELECT source_path, target_path, kind, weight
                 FROM dependency_edges WHERE run_id = ?1",
            )?;
            let rows = stmt.query_map([&run_id.0], |row| {
                let src: String = row.get(0)?;
                let tgt: String = row.get(1)?;
                let kind_raw: String = row.get(2)?;
                let weight: f64 = row.get(3)?;

                let kind = serde_json::from_str::<EdgeKind>(&kind_raw).unwrap_or(EdgeKind::Imports);
                let mut edge = DependencyEdge::new(PosixPath::new(src), PosixPath::new(tgt), kind);
                edge.weight = weight;
                Ok(edge)
            })?;

            for res in rows {
                graph.add_edge(res?);
            }
        }

        Ok(graph)
    }

    /// Load the most recently saved SystemGraph snapshot for `repo_id`, if any.
    pub fn load_latest_graph(&self, repo_id: &str) -> Result<Option<SystemGraph>> {
        let latest_run: Option<String> = {
            let conn = self.lock_conn();
            conn.query_row(
                "SELECT id FROM analysis_runs WHERE repository_id = ?1 ORDER BY created_at DESC, rowid DESC LIMIT 1",
                [repo_id],
                |row| row.get(0),
            )
            .optional()?
        };

        match latest_run {
            Some(run_id) => Ok(Some(self.load_graph_snapshot(&RunId(run_id))?)),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ultron_core::Parameter;

    #[test]
    fn test_store_save_and_reload_parity_with_signatures() {
        let store = SqliteStore::in_memory().unwrap();
        assert!(store.load_latest_graph("repo_test").unwrap().is_none());

        let mut original_graph = SystemGraph::new();
        original_graph.add_file(FileRecord::new(
            PosixPath::new("src/main.rs"),
            Language::Rust,
            120,
            "hash_main".to_string(),
        ));
        original_graph.add_file(FileRecord::new(
            PosixPath::new("src/lib.rs"),
            Language::Rust,
            80,
            "hash_lib".to_string(),
        ));
        original_graph.add_edge(DependencyEdge::new(
            PosixPath::new("src/main.rs"),
            PosixPath::new("src/lib.rs"),
            EdgeKind::Imports,
        ));

        let mut sym = SymbolRecord::new(
            PosixPath::new("src/lib.rs"),
            "verify".to_string(),
            SymbolKind::Function,
            10,
            25,
        );
        sym.signature = Some(Signature {
            name: "verify".into(),
            parameters: vec![Parameter {
                name: "token".into(),
                type_annotation: Some("&str".into()),
                default_value: None,
                is_variadic: false,
            }],
            return_type: Some("bool".into()),
            is_async: false,
            is_public: true,
        });
        original_graph.add_symbols(PosixPath::new("src/lib.rs"), vec![sym]);

        let run_id = RunId::generate();
        store
            .save_graph_snapshot(&run_id, "repo_test", "/repo", 98.5, &original_graph)
            .unwrap();

        let reloaded_graph = store.load_latest_graph("repo_test").unwrap().unwrap();
        assert_eq!(reloaded_graph.file_count(), 2);
        assert_eq!(reloaded_graph.edge_count(), 1);
        assert_eq!(
            reloaded_graph.immediate_callers(&PosixPath::new("src/lib.rs")),
            vec![PosixPath::new("src/main.rs")]
        );
        let syms = reloaded_graph
            .symbols
            .get(&PosixPath::new("src/lib.rs"))
            .unwrap();
        assert_eq!(syms.len(), 1);
        assert_eq!(
            syms[0].signature.as_ref().unwrap().return_type.as_deref(),
            Some("bool")
        );
    }
}

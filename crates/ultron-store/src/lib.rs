//! Split-Plane Storage and SQLite RKM for Ultron.

pub mod error;
pub mod lore;
pub mod migrations;

use rusqlite::{params, Connection};
use std::path::Path;
use std::sync::{Arc, Mutex};

use ultron_core::{
    DependencyEdge, EdgeKind, FileRecord, Language, PosixPath, RunId, SymbolKind, SymbolRecord,
    SystemGraph,
};

pub use error::{Result, StoreError};
pub use lore::{LoreEntity, LoreInvariant, LoreInvariantAudit, LoreRelation};
pub use migrations::{run_migrations, SCHEMA_V1, SCHEMA_V2};

/// SQLite-backed persistent repository store.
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

    /// Save a complete SystemGraph snapshot under a given RunId.
    pub fn save_graph_snapshot(
        &self,
        run_id: &RunId,
        repo_id: &str,
        repo_root: &str,
        health_score: f64,
        graph: &SystemGraph,
    ) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        let now = chrono::Utc::now().to_rfc3339();

        // 1. Ensure repository record exists
        tx.execute(
            "INSERT INTO repositories (id, root_path, created_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO NOTHING",
            params![repo_id, repo_root, now],
        )?;

        // 2. Insert analysis run
        tx.execute(
            "INSERT INTO analysis_runs (id, repository_id, commit_hash, created_at, health_score)
             VALUES (?1, ?2, NULL, ?3, ?4)",
            params![run_id.0, repo_id, now, health_score],
        )?;

        // 3. Insert files
        {
            let mut stmt = tx.prepare(
                "INSERT INTO file_records (run_id, path, language, category, line_count, sha256_hash, is_hub)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for file in graph.files.values() {
                stmt.execute(params![
                    run_id.0,
                    file.path.as_str(),
                    format!("{:?}", file.language),
                    format!("{:?}", file.category),
                    file.line_count as i64,
                    file.sha256_hash,
                    if file.is_hub { 1 } else { 0 },
                ])?;
            }
        }

        // 4. Insert symbols
        {
            let mut stmt = tx.prepare(
                "INSERT INTO symbol_records (run_id, file_path, name, kind, line_start, line_end, complexity, signature_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL)",
            )?;
            for (file_path, syms) in &graph.symbols {
                for sym in syms {
                    stmt.execute(params![
                        run_id.0,
                        file_path.as_str(),
                        sym.name,
                        format!("{:?}", sym.kind),
                        sym.line_start as i64,
                        sym.line_end as i64,
                        sym.cyclomatic_complexity as i64,
                    ])?;
                }
            }
        }

        // 5. Insert edges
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
                    format!("{:?}", edge.kind),
                    edge.weight,
                ])?;
            }
        }

        tx.commit()?;
        Ok(())
    }

    /// Load a complete SystemGraph snapshot by RunId.
    pub fn load_graph_snapshot(&self, run_id: &RunId) -> Result<SystemGraph> {
        let conn = self.conn.lock().unwrap();
        let mut graph = SystemGraph::new();

        // 1. Load files
        {
            let mut stmt = conn.prepare(
                "SELECT path, language, line_count, sha256_hash, is_hub
                 FROM file_records WHERE run_id = ?1",
            )?;
            let rows = stmt.query_map([&run_id.0], |row| {
                let path_str: String = row.get(0)?;
                let _lang_str: String = row.get(1)?;
                let lines: i64 = row.get(2)?;
                let hash: String = row.get(3)?;
                let is_hub: i64 = row.get(4)?;

                let lang = Language::from_extension(path_str.split('.').next_back().unwrap_or(""));
                let mut rec = FileRecord::new(PosixPath::new(path_str), lang, lines as usize, hash);
                rec.is_hub = is_hub != 0;
                Ok(rec)
            })?;

            for res in rows {
                graph.add_file(res?);
            }
        }

        // 2. Load symbols
        {
            let mut stmt = conn.prepare(
                "SELECT file_path, name, kind, line_start, line_end, complexity
                 FROM symbol_records WHERE run_id = ?1",
            )?;
            let rows = stmt.query_map([&run_id.0], |row| {
                let file_str: String = row.get(0)?;
                let name: String = row.get(1)?;
                let _kind: String = row.get(2)?;
                let start: i64 = row.get(3)?;
                let end: i64 = row.get(4)?;
                let complexity: i64 = row.get(5)?;

                let file_path = PosixPath::new(file_str);
                let mut sym = SymbolRecord::new(
                    file_path.clone(),
                    name,
                    SymbolKind::Function,
                    start as u32,
                    end as u32,
                );
                sym.cyclomatic_complexity = complexity as u32;
                Ok((file_path, sym))
            })?;

            for res in rows {
                let (path, sym) = res?;
                graph.add_symbols(path, vec![sym]);
            }
        }

        // 3. Load edges
        {
            let mut stmt = conn.prepare(
                "SELECT source_path, target_path, kind, weight
                 FROM dependency_edges WHERE run_id = ?1",
            )?;
            let rows = stmt.query_map([&run_id.0], |row| {
                let src: String = row.get(0)?;
                let tgt: String = row.get(1)?;
                let _kind: String = row.get(2)?;
                let weight: f64 = row.get(3)?;

                let mut edge = DependencyEdge::new(
                    PosixPath::new(src),
                    PosixPath::new(tgt),
                    EdgeKind::Imports,
                );
                edge.weight = weight;
                Ok(edge)
            })?;

            for res in rows {
                graph.add_edge(res?);
            }
        }

        Ok(graph)
    }

    // --- Lore Plane DAO methods (Schema V2 / Migration 006) ---

    /// Insert or update a lore entity.
    pub fn insert_lore_entity(&self, entity: &LoreEntity) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"INSERT INTO lore_entities (
                id, repository_id, category, name, canonical_definition,
                traits_json, tags, version, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
            ON CONFLICT(id) DO UPDATE SET
                repository_id = excluded.repository_id,
                category = excluded.category,
                name = excluded.name,
                canonical_definition = excluded.canonical_definition,
                traits_json = excluded.traits_json,
                tags = excluded.tags,
                version = excluded.version,
                updated_at = excluded.updated_at"#,
            params![
                entity.id,
                entity.repository_id,
                entity.category,
                entity.name,
                entity.canonical_definition,
                entity.traits_json,
                entity.tags,
                entity.version as i64,
                entity.created_at,
                entity.updated_at,
            ],
        )?;
        Ok(())
    }

    /// Retrieve all lore entities for a given repository.
    pub fn get_lore_entities(&self, repository_id: &str) -> Result<Vec<LoreEntity>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"SELECT id, repository_id, category, name, canonical_definition,
                      traits_json, tags, version, created_at, updated_at
               FROM lore_entities
               WHERE repository_id = ?1
               ORDER BY created_at ASC, name ASC"#,
        )?;
        let rows = stmt.query_map(params![repository_id], |row| {
            let version_i64: i64 = row.get(7)?;
            Ok(LoreEntity {
                id: row.get(0)?,
                repository_id: row.get(1)?,
                category: row.get(2)?,
                name: row.get(3)?,
                canonical_definition: row.get(4)?,
                traits_json: row.get(5)?,
                tags: row.get(6)?,
                version: version_i64 as u32,
                created_at: row.get(8)?,
                updated_at: row.get(9)?,
            })
        })?;

        let mut entities = Vec::new();
        for row in rows {
            entities.push(row?);
        }
        Ok(entities)
    }

    /// Insert or update a lore invariant.
    pub fn insert_lore_invariant(&self, invariant: &LoreInvariant) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"INSERT INTO lore_invariants (
                id, entity_id, rule_type, severity, expression, rationale, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(id) DO UPDATE SET
                entity_id = excluded.entity_id,
                rule_type = excluded.rule_type,
                severity = excluded.severity,
                expression = excluded.expression,
                rationale = excluded.rationale"#,
            params![
                invariant.id,
                invariant.entity_id,
                invariant.rule_type,
                invariant.severity,
                invariant.expression,
                invariant.rationale,
                invariant.created_at,
            ],
        )?;
        Ok(())
    }

    /// Retrieve all invariants defined for a given lore entity.
    pub fn get_lore_invariants(&self, entity_id: &str) -> Result<Vec<LoreInvariant>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"SELECT id, entity_id, rule_type, severity, expression, rationale, created_at
               FROM lore_invariants
               WHERE entity_id = ?1
               ORDER BY created_at ASC"#,
        )?;
        let rows = stmt.query_map(params![entity_id], |row| {
            Ok(LoreInvariant {
                id: row.get(0)?,
                entity_id: row.get(1)?,
                rule_type: row.get(2)?,
                severity: row.get(3)?,
                expression: row.get(4)?,
                rationale: row.get(5)?,
                created_at: row.get(6)?,
            })
        })?;

        let mut invariants = Vec::new();
        for row in rows {
            invariants.push(row?);
        }
        Ok(invariants)
    }

    /// Insert a lore relation edge between two entities.
    pub fn insert_lore_relation(&self, relation: &LoreRelation) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"INSERT INTO lore_relations (
                source_entity_id, target_entity_id, relation_kind, weight
            ) VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT(source_entity_id, target_entity_id, relation_kind) DO UPDATE SET
                weight = excluded.weight"#,
            params![
                relation.source_entity_id,
                relation.target_entity_id,
                relation.relation_kind,
                relation.weight,
            ],
        )?;
        Ok(())
    }

    /// Retrieve relations outgoing from a given source entity.
    pub fn get_lore_relations(&self, source_entity_id: &str) -> Result<Vec<LoreRelation>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"SELECT source_entity_id, target_entity_id, relation_kind, weight
               FROM lore_relations
               WHERE source_entity_id = ?1
               ORDER BY relation_kind ASC"#,
        )?;
        let rows = stmt.query_map(params![source_entity_id], |row| {
            Ok(LoreRelation {
                source_entity_id: row.get(0)?,
                target_entity_id: row.get(1)?,
                relation_kind: row.get(2)?,
                weight: row.get(3)?,
            })
        })?;

        let mut relations = Vec::new();
        for row in rows {
            relations.push(row?);
        }
        Ok(relations)
    }

    /// Record a lore invariant audit evaluation result.
    pub fn insert_lore_invariant_audit(&self, audit: &LoreInvariantAudit) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"INSERT INTO lore_invariant_audit (
                id, run_id, invariant_id, target_file, status, observed_value, detected_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(id) DO UPDATE SET
                run_id = excluded.run_id,
                invariant_id = excluded.invariant_id,
                target_file = excluded.target_file,
                status = excluded.status,
                observed_value = excluded.observed_value,
                detected_at = excluded.detected_at"#,
            params![
                audit.id,
                audit.run_id,
                audit.invariant_id,
                audit.target_file,
                audit.status,
                audit.observed_value,
                audit.detected_at,
            ],
        )?;
        Ok(())
    }

    /// Retrieve audit records for a given run ID.
    pub fn get_lore_invariant_audits(&self, run_id: &str) -> Result<Vec<LoreInvariantAudit>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"SELECT id, run_id, invariant_id, target_file, status, observed_value, detected_at
               FROM lore_invariant_audit
               WHERE run_id = ?1
               ORDER BY detected_at ASC"#,
        )?;
        let rows = stmt.query_map(params![run_id], |row| {
            Ok(LoreInvariantAudit {
                id: row.get(0)?,
                run_id: row.get(1)?,
                invariant_id: row.get(2)?,
                target_file: row.get(3)?,
                status: row.get(4)?,
                observed_value: row.get(5)?,
                detected_at: row.get(6)?,
            })
        })?;

        let mut audits = Vec::new();
        for row in rows {
            audits.push(row?);
        }
        Ok(audits)
    }

    /// Retrieve all lore entities across all repositories.
    pub fn get_all_lore_entities(&self) -> Result<Vec<LoreEntity>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"SELECT id, repository_id, category, name, canonical_definition,
                      traits_json, tags, version, created_at, updated_at
               FROM lore_entities
               ORDER BY created_at ASC, name ASC"#,
        )?;
        let rows = stmt.query_map([], |row| {
            let version_i64: i64 = row.get(7)?;
            Ok(LoreEntity {
                id: row.get(0)?,
                repository_id: row.get(1)?,
                category: row.get(2)?,
                name: row.get(3)?,
                canonical_definition: row.get(4)?,
                traits_json: row.get(5)?,
                tags: row.get(6)?,
                version: version_i64 as u32,
                created_at: row.get(8)?,
                updated_at: row.get(9)?,
            })
        })?;

        let mut entities = Vec::new();
        for row in rows {
            entities.push(row?);
        }
        Ok(entities)
    }

    /// Retrieve all lore invariants across all entities.
    pub fn get_all_lore_invariants(&self) -> Result<Vec<LoreInvariant>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"SELECT id, entity_id, rule_type, severity, expression, rationale, created_at
               FROM lore_invariants
               ORDER BY severity DESC, created_at ASC"#,
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(LoreInvariant {
                id: row.get(0)?,
                entity_id: row.get(1)?,
                rule_type: row.get(2)?,
                severity: row.get(3)?,
                expression: row.get(4)?,
                rationale: row.get(5)?,
                created_at: row.get(6)?,
            })
        })?;

        let mut invariants = Vec::new();
        for row in rows {
            invariants.push(row?);
        }
        Ok(invariants)
    }

    /// Populates default demo lore entities & invariants in SQLite WAL store.
    pub fn populate_default_demo_lore(&self, repository_id: &str) -> Result<(usize, usize)> {
        let mut ent1 = LoreEntity::new(
            "detective_alex_vance",
            repository_id,
            "Protagonist / Detective",
            "Detective Alex Vance",
            "Cyberpunk noir investigator equipped with neural-link scanner and RF carrier tuner.",
        );
        ent1.traits_json =
            r#"{"role":"detective","scanner_range":150,"movement_speed":4.5}"#.to_string();
        ent1.tags = "protagonist,player,detective,cyberpunk".to_string();

        let mut ent2 = LoreEntity::new(
            "cyber_vending_matrix",
            repository_id,
            "Interactive Terminal",
            "Cyber-Vending Matrix 404",
            "Encrypted street-level dispenser distributing black-market cyberware stimulants. Unlockable via RF carrier frequency match.",
        );
        ent2.traits_json =
            r#"{"frequency_mhz":98.4,"tolerance_mhz":0.5,"hacked":false}"#.to_string();
        ent2.tags = "interactive,vending,hacking,terminal".to_string();

        let mut ent3 = LoreEntity::new(
            "informant_nyx_7",
            repository_id,
            "Synthetic NPC",
            "Informant Nyx-7",
            "Rogue synthetic broker stationed in Sector 4 neon alleyway. Subject to biometric truth-matrix interrogation.",
        );
        ent3.traits_json =
            r#"{"truth_index":0.94,"faction":"Neo-Veridia Underground"}"#.to_string();
        ent3.tags = "npc,synthetic,informant,truth_matrix".to_string();

        let mut ent4 = LoreEntity::new(
            "neo_veridia_district",
            repository_id,
            "Environment / Zone",
            "Neo-Veridia Sector 4",
            "Perpetually rain-slicked neon metropolitan sector under electromagnetic surveillance.",
        );
        ent4.traits_json =
            r#"{"rain_intensity":0.85,"sub_bass_hz":55.0,"bounds":[0,800,0,600]}"#.to_string();
        ent4.tags = "environment,cyberpunk,rain,acoustic".to_string();

        let inv1 = LoreInvariant::new(
            "inv_rf_carrier_lock",
            "cyber_vending_matrix",
            "HackingConstraint",
            "CRITICAL",
            "abs(tuning_freq - 98.4) <= 0.5",
            "Vending machine RF carrier injection must tune to 98.4 MHz ± 0.5 MHz or alarm triggers.",
        );

        let inv2 = LoreInvariant::new(
            "inv_truth_matrix_integrity",
            "informant_nyx_7",
            "DialogueTruthVerification",
            "CRITICAL",
            "truth_index >= 0.90",
            "Synthetic informant Nyx-7 cannot fabricate biometric scan logs under active truth protocol.",
        );

        let inv3 = LoreInvariant::new(
            "inv_void_boundary_clamp",
            "detective_alex_vance",
            "SpatialVoidCheck",
            "HIGH",
            "pos.x >= 0 && pos.x <= 800 && pos.y >= 0 && pos.y <= 600",
            "Player detective avatar must stay strictly clamped within viewport coordinates [0, 800] x [0, 600] (VoidCheck).",
        );

        let inv4 = LoreInvariant::new(
            "inv_sub_bass_drone_resonance",
            "neo_veridia_district",
            "AcousticResonance",
            "NOMINAL",
            "drone_freq >= 50.0 && drone_freq <= 60.0",
            "Continuous acoustic field sub-bass reactor drone must oscillate between 50Hz and 60Hz harmonic resonance.",
        );

        let entities = vec![ent1, ent2, ent3, ent4];
        let invariants = vec![inv1, inv2, inv3, inv4];

        for ent in &entities {
            self.insert_lore_entity(ent)?;
        }

        for inv in &invariants {
            self.insert_lore_invariant(inv)?;
        }

        let rel1 = LoreRelation::new("detective_alex_vance", "cyber_vending_matrix", "hacks", 0.9);
        let rel2 = LoreRelation::new(
            "detective_alex_vance",
            "informant_nyx_7",
            "interrogates",
            0.95,
        );
        let rel3 = LoreRelation::new(
            "detective_alex_vance",
            "neo_veridia_district",
            "explores",
            1.0,
        );
        let _ = self.insert_lore_relation(&rel1);
        let _ = self.insert_lore_relation(&rel2);
        let _ = self.insert_lore_relation(&rel3);

        Ok((entities.len(), invariants.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_store_save_and_reload_parity() {
        let store = SqliteStore::in_memory().unwrap();
        let mut original_graph = SystemGraph::new();

        let file_a = FileRecord::new(
            PosixPath::new("src/main.rs"),
            Language::Rust,
            120,
            "hash_main".to_string(),
        );
        let file_b = FileRecord::new(
            PosixPath::new("src/lib.rs"),
            Language::Rust,
            80,
            "hash_lib".to_string(),
        );

        original_graph.add_file(file_a);
        original_graph.add_file(file_b);

        original_graph.add_edge(DependencyEdge::new(
            PosixPath::new("src/main.rs"),
            PosixPath::new("src/lib.rs"),
            EdgeKind::Imports,
        ));

        original_graph.add_symbols(
            PosixPath::new("src/main.rs"),
            vec![SymbolRecord::new(
                PosixPath::new("src/main.rs"),
                "main".to_string(),
                SymbolKind::Function,
                1,
                10,
            )],
        );

        let run_id = RunId::generate();
        store
            .save_graph_snapshot(&run_id, "repo_test", "/repo", 98.5, &original_graph)
            .unwrap();

        let reloaded_graph = store.load_graph_snapshot(&run_id).unwrap();

        assert_eq!(reloaded_graph.file_count(), 2);
        assert_eq!(reloaded_graph.edge_count(), 1);
        assert!(reloaded_graph
            .files
            .contains_key(&PosixPath::new("src/main.rs")));
        assert!(reloaded_graph
            .files
            .contains_key(&PosixPath::new("src/lib.rs")));

        let callers = reloaded_graph.immediate_callers(&PosixPath::new("src/lib.rs"));
        assert_eq!(callers, vec![PosixPath::new("src/main.rs")]);
    }

    #[test]
    fn test_schema_v2_migration_and_lore_parity() {
        let store = SqliteStore::in_memory().unwrap();

        // 1. Verify Schema V2 migration records
        {
            let conn = store.conn.lock().unwrap();
            let v1_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM schema_migrations WHERE version = 1",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let v2_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM schema_migrations WHERE version = 2",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let v6_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM schema_migrations WHERE version = 6",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(v1_count, 1, "Schema V1 migration must be recorded");
            assert_eq!(v2_count, 1, "Schema V2 migration must be recorded");
            assert_eq!(v6_count, 1, "Migration 006 must be recorded");
        }

        // 2. Insert and fetch Lore Entities
        let mut ent1 = LoreEntity::new(
            "ent_governance",
            "repo_test_omniverse",
            "ArchitecturalBoundary",
            "GovernanceKernel",
            "Central cognitive governance module enforcing UMAGS invariants.",
        );
        ent1.traits_json = r#"{"immutable": true, "criticality": 10}"#.to_string();
        ent1.tags = "core,governance,security".to_string();
        ent1.version = 1;

        let ent2 = LoreEntity::new(
            "ent_store",
            "repo_test_omniverse",
            "StorageLayer",
            "SplitPlaneStore",
            "SQLite RKM persistent storage for system graph and lore planes.",
        );

        let ent_other = LoreEntity::new(
            "ent_other_repo",
            "repo_unrelated",
            "Misc",
            "OtherEntity",
            "Belongs to another repository.",
        );

        store.insert_lore_entity(&ent1).unwrap();
        store.insert_lore_entity(&ent2).unwrap();
        store.insert_lore_entity(&ent_other).unwrap();

        // Query entities for repo_test_omniverse
        let entities = store.get_lore_entities("repo_test_omniverse").unwrap();
        assert_eq!(entities.len(), 2);
        assert_eq!(entities[0].id, "ent_governance");
        assert_eq!(entities[0].name, "GovernanceKernel");
        assert_eq!(entities[0].category, "ArchitecturalBoundary");
        assert_eq!(
            entities[0].canonical_definition,
            "Central cognitive governance module enforcing UMAGS invariants."
        );
        assert_eq!(
            entities[0].traits_json,
            r#"{"immutable": true, "criticality": 10}"#
        );
        assert_eq!(entities[0].tags, "core,governance,security");
        assert_eq!(entities[0].version, 1);
        assert_eq!(entities[1].id, "ent_store");

        // Query for repo_unrelated
        let other_entities = store.get_lore_entities("repo_unrelated").unwrap();
        assert_eq!(other_entities.len(), 1);
        assert_eq!(other_entities[0].name, "OtherEntity");

        // Query for non-existent repo
        let empty_entities = store.get_lore_entities("repo_nonexistent").unwrap();
        assert!(empty_entities.is_empty());

        // 3. Upsert Lore Entity
        let mut ent1_updated = ent1.clone();
        ent1_updated.canonical_definition = "Updated definition for governance kernel.".to_string();
        ent1_updated.version = 2;
        store.insert_lore_entity(&ent1_updated).unwrap();

        let updated_entities = store.get_lore_entities("repo_test_omniverse").unwrap();
        assert_eq!(updated_entities.len(), 2);
        assert_eq!(
            updated_entities[0].canonical_definition,
            "Updated definition for governance kernel."
        );
        assert_eq!(updated_entities[0].version, 2);

        // 4. Insert and fetch Lore Invariants
        let inv1 = LoreInvariant::new(
            "inv_no_direct_mutation",
            "ent_governance",
            "StateIntegrity",
            "CRITICAL",
            "state.is_sealed() == true",
            "Direct mutation of sealed governance kernel is strictly forbidden.",
        );
        let inv2 = LoreInvariant::new(
            "inv_audit_trail",
            "ent_governance",
            "AuditRequirement",
            "HIGH",
            "audit_log.len() > 0",
            "All state transitions must produce persistent audit log entries.",
        );

        store.insert_lore_invariant(&inv1).unwrap();
        store.insert_lore_invariant(&inv2).unwrap();

        let invariants = store.get_lore_invariants("ent_governance").unwrap();
        assert_eq!(invariants.len(), 2);
        assert_eq!(invariants[0].id, "inv_no_direct_mutation");
        assert_eq!(invariants[0].rule_type, "StateIntegrity");
        assert_eq!(invariants[0].severity, "CRITICAL");
        assert_eq!(invariants[0].expression, "state.is_sealed() == true");
        assert_eq!(invariants[1].id, "inv_audit_trail");

        let empty_invariants = store.get_lore_invariants("ent_nonexistent").unwrap();
        assert!(empty_invariants.is_empty());

        // 5. Test Lore Relations
        let rel = LoreRelation::new("ent_governance", "ent_store", "persists_through", 0.95);
        store.insert_lore_relation(&rel).unwrap();

        let relations = store.get_lore_relations("ent_governance").unwrap();
        assert_eq!(relations.len(), 1);
        assert_eq!(relations[0].target_entity_id, "ent_store");
        assert_eq!(relations[0].relation_kind, "persists_through");
        assert!((relations[0].weight - 0.95).abs() < 1e-6);

        // 6. Test Lore Invariant Audits
        let audit = LoreInvariantAudit::new(
            "audit_001",
            "run_alpha_123",
            "inv_no_direct_mutation",
            "crates/ultron-core/src/governance.rs",
            "PASSED",
            Some("state.is_sealed() -> true".to_string()),
        );
        store.insert_lore_invariant_audit(&audit).unwrap();

        let audits = store.get_lore_invariant_audits("run_alpha_123").unwrap();
        assert_eq!(audits.len(), 1);
        assert_eq!(audits[0].id, "audit_001");
        assert_eq!(audits[0].status, "PASSED");
        assert_eq!(
            audits[0].observed_value,
            Some("state.is_sealed() -> true".to_string())
        );
    }

    #[test]
    fn test_populate_default_demo_lore() {
        let store = SqliteStore::in_memory().unwrap();
        let (entities_count, invariants_count) =
            store.populate_default_demo_lore("repo_demo").unwrap();
        assert_eq!(entities_count, 4);
        assert_eq!(invariants_count, 4);

        let entities = store.get_all_lore_entities().unwrap();
        assert_eq!(entities.len(), 4);

        let invariants = store.get_all_lore_invariants().unwrap();
        assert_eq!(invariants.len(), 4);
    }
}

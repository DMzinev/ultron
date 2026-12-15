//! Vision markdown parsing, rendering, SHA-256 hashing, and fail-closed SQLite sync.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use rusqlite::{params, OptionalExtension};
use sha2::{Digest, Sha256};
use ultron_core::{StructuralRule, VisionDoc};

use crate::error::{Result, StoreError};
use crate::SqliteStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    None,
    Vision,
    Goals,
    NonGoals,
    Decisions,
    Rules,
}

/// Normalize CRLF -> LF and compute lowercase hex SHA-256 hash.
pub fn hash_vision_markdown(md: &str) -> String {
    let normalized = md.replace("\r\n", "\n");
    let digest = Sha256::digest(normalized.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn heading_to_section(heading: &str) -> (Section, bool) {
    match heading.trim().to_ascii_lowercase().as_str() {
        "vision" => (Section::Vision, true),
        "goals" => (Section::Goals, false),
        "non-goals" | "non goals" => (Section::NonGoals, false),
        "key decisions" | "decisions" => (Section::Decisions, false),
        "structural rules" | "rules" => (Section::Rules, false),
        _ => (Section::None, false),
    }
}

fn push_section_line(
    section: Section,
    trimmed: &str,
    vision_lines: &mut Vec<String>,
    goals: &mut Vec<String>,
    non_goals: &mut Vec<String>,
    decisions: &mut Vec<String>,
    rules: &mut Vec<StructuralRule>,
) -> Result<()> {
    match section {
        Section::None => {}
        Section::Vision => vision_lines.push(trimmed.to_string()),
        Section::Goals => {
            if let Some(item) = parse_list_item(trimmed) {
                goals.push(item);
            }
        }
        Section::NonGoals => {
            if let Some(item) = parse_list_item(trimmed) {
                non_goals.push(item);
            }
        }
        Section::Decisions => {
            if let Some(item) = parse_list_item(trimmed) {
                decisions.push(item);
            }
        }
        Section::Rules => {
            if let Some(item) = parse_list_item(trimmed) {
                rules.push(parse_structural_rule(&item)?);
            }
        }
    }
    Ok(())
}

/// Parse `.ultron/vision.md` into a `VisionDoc`.
pub fn parse_vision_markdown(md: &str) -> Result<VisionDoc> {
    if md.trim().is_empty() {
        return Err(StoreError::InvalidVision(
            "vision markdown is empty".to_string(),
        ));
    }

    let mut section = Section::None;
    let mut saw_vision_heading = false;
    let mut vision_lines: Vec<String> = Vec::new();
    let mut goals: Vec<String> = Vec::new();
    let mut non_goals: Vec<String> = Vec::new();
    let mut decisions: Vec<String> = Vec::new();
    let mut rules: Vec<StructuralRule> = Vec::new();

    for raw_line in md.lines() {
        let trimmed = raw_line.trim();
        if let Some(heading) = trimmed.strip_prefix("## ") {
            let (next_sec, is_vision) = heading_to_section(heading);
            section = next_sec;
            saw_vision_heading |= is_vision;
            continue;
        }
        if trimmed.starts_with("# ") && section == Section::None {
            continue;
        }
        push_section_line(
            section,
            trimmed,
            &mut vision_lines,
            &mut goals,
            &mut non_goals,
            &mut decisions,
            &mut rules,
        )?;
    }

    let summary = vision_lines.join("\n").trim().to_string();
    if !saw_vision_heading || summary.is_empty() {
        return Err(StoreError::InvalidVision(
            "missing or empty '## Vision' section".to_string(),
        ));
    }

    Ok(VisionDoc {
        summary,
        goals,
        non_goals,
        decisions,
        rules,
        locked: false,
        dirty: false,
        content_hash: hash_vision_markdown(md),
    })
}

fn parse_list_item(trimmed: &str) -> Option<String> {
    if trimmed.is_empty() {
        return None;
    }
    let body = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .unwrap_or(trimmed)
        .trim();
    if body.is_empty() {
        None
    } else {
        Some(body.to_string())
    }
}

fn parse_structural_rule(raw: &str) -> Result<StructuralRule> {
    let cleaned = raw.trim().trim_matches('`').trim();
    if let Some(rest) = cleaned.strip_prefix("protected:") {
        let glob = rest.trim().replace('\\', "/");
        if glob.is_empty() {
            return Err(StoreError::InvalidVision(
                "protected rule cannot be empty".to_string(),
            ));
        }
        return Ok(StructuralRule::ProtectedPath(glob));
    }
    if let Some(rest) = cleaned.strip_prefix("forbid_import:") {
        let Some((from, to)) = rest.split_once("->") else {
            return Err(StoreError::InvalidVision(format!(
                "forbid_import rule missing '->': {cleaned}"
            )));
        };
        let from = from.trim().replace('\\', "/");
        let to = to.trim().replace('\\', "/");
        if from.is_empty() || to.is_empty() {
            return Err(StoreError::InvalidVision(format!(
                "forbid_import rule has empty pattern: {cleaned}"
            )));
        }
        return Ok(StructuralRule::ForbidImport { from, to });
    }
    if let Some(rest) = cleaned.strip_prefix("max_complexity:") {
        let val: u32 = rest.trim().parse().map_err(|_| {
            StoreError::InvalidVision(format!("invalid max_complexity value: {cleaned}"))
        })?;
        return Ok(StructuralRule::MaxComplexity(val));
    }

    Err(StoreError::InvalidVision(format!(
        "unrecognized structural rule: {cleaned}"
    )))
}

/// Render a `VisionDoc` to canonical markdown.
pub fn render_vision_markdown(doc: &VisionDoc) -> String {
    let mut out = String::new();
    out.push_str("# Product Vision\n\n## Vision\n");
    out.push_str(doc.summary.trim());
    out.push_str("\n\n## Goals\n");
    for goal in &doc.goals {
        let _ = writeln!(&mut out, "- {}", goal.trim());
    }
    out.push_str("\n## Non-Goals\n");
    for non_goal in &doc.non_goals {
        let _ = writeln!(&mut out, "- {}", non_goal.trim());
    }
    out.push_str("\n## Key Decisions\n");
    for decision in &doc.decisions {
        let _ = writeln!(&mut out, "- {}", decision.trim());
    }
    out.push_str("\n## Structural Rules\n");
    for rule in &doc.rules {
        match rule {
            StructuralRule::ProtectedPath(glob) => {
                let _ = writeln!(&mut out, "- protected: {glob}");
            }
            StructuralRule::ForbidImport { from, to } => {
                let _ = writeln!(&mut out, "- forbid_import: {from} -> {to}");
            }
            StructuralRule::MaxComplexity(max) => {
                let _ = writeln!(&mut out, "- max_complexity: {max}");
            }
        }
    }
    out
}

impl SqliteStore {
    /// Ensure a repository record exists in SQLite.
    pub fn ensure_repository(&self, repo_id: &str, root_path: &str) -> Result<()> {
        let conn = self.lock_conn();
        let now = chrono::Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO repositories (id, root_path, created_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO NOTHING",
            params![repo_id, root_path, now],
        )?;
        Ok(())
    }

    /// Ensure `.ultron/vision.md` exists (creating a clean starter contract if absent) and sync SQLite.
    /// Returns `Ok(true)` if a new starter file was created, `Ok(false)` if an existing file was synced.
    pub fn ensure_starter_vision(&self, repo_id: &str, repo_root: &Path) -> Result<bool> {
        let vp = repo_root.join(".ultron").join("vision.md");
        if vp.is_file() {
            let _ = self.sync_and_verify_vision(repo_id, &vp)?;
            return Ok(false);
        }
        let repo_name = repo_root
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("repository");
        let starter = VisionDoc {
            summary: format!(
                "Keep {repo_name} clean, understandable, and safe to change step by step."
            ),
            goals: vec!["Make targeted changes without breaking existing callers".to_string()],
            non_goals: vec!["Unplanned rewrites outside the approved step".to_string()],
            decisions: vec!["Review every AI change before accepting it".to_string()],
            rules: Vec::new(),
            locked: false,
            dirty: false,
            content_hash: String::new(),
        };
        self.save_vision_atomic(repo_id, &vp, &starter, None)?;
        Ok(true)
    }

    /// Parse `.ultron/vision.md` and verify against the stored lock hash (fail-closed on tamper).
    pub fn sync_and_verify_vision(&self, repo_id: &str, vision_path: &Path) -> Result<VisionDoc> {
        let md = fs::read_to_string(vision_path)?;
        let parsed = match parse_vision_markdown(&md) {
            Ok(doc) => doc,
            Err(err) => {
                self.force_unlock_if_locked(repo_id)?;
                return Err(err);
            }
        };

        let conn = self.lock_conn();
        let stored: Option<(i64, String)> = conn
            .query_row(
                "SELECT locked, content_hash FROM visions WHERE repo_id = ?1",
                [repo_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        match stored {
            Some((locked_int, stored_hash)) => {
                let was_locked = locked_int != 0;
                let hash_matches = stored_hash == parsed.content_hash;
                if was_locked && !hash_matches {
                    let now = chrono::Utc::now().to_rfc3339();
                    conn.execute(
                        "UPDATE visions SET locked = 0, updated_at = ?2 WHERE repo_id = ?1",
                        params![repo_id, now],
                    )?;
                    Ok(VisionDoc {
                        locked: false,
                        dirty: true,
                        ..parsed
                    })
                } else {
                    Ok(VisionDoc {
                        locked: was_locked,
                        dirty: !hash_matches,
                        ..parsed
                    })
                }
            }
            None => Ok(parsed),
        }
    }

    /// Lock the current `.ultron/vision.md` content in SQLite.
    pub fn lock_vision(&self, repo_id: &str, vision_path: &Path) -> Result<VisionDoc> {
        let md = fs::read_to_string(vision_path)?;
        let mut doc = parse_vision_markdown(&md)?;
        doc.locked = true;
        doc.dirty = false;
        self.upsert_vision_row(repo_id, &doc)?;
        Ok(doc)
    }

    /// Unlock the vision for `repo_id`.
    pub fn unlock_vision(&self, repo_id: &str) -> Result<()> {
        let conn = self.lock_conn();
        let now = chrono::Utc::now().to_rfc3339();
        conn.execute(
            "UPDATE visions SET locked = 0, updated_at = ?2 WHERE repo_id = ?1",
            params![repo_id, now],
        )?;
        Ok(())
    }

    /// Atomically write `.ultron/vision.md` and update SQLite, enforcing optimistic concurrency via `expected_hash`.
    pub fn save_vision_atomic(
        &self,
        repo_id: &str,
        vision_path: &Path,
        doc: &VisionDoc,
        expected_hash: Option<&str>,
    ) -> Result<VisionDoc> {
        if let Some(expected) = expected_hash {
            let current_hash = if vision_path.exists() {
                hash_vision_markdown(&fs::read_to_string(vision_path)?)
            } else {
                let conn = self.lock_conn();
                conn.query_row(
                    "SELECT content_hash FROM visions WHERE repo_id = ?1",
                    [repo_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
                .unwrap_or_default()
            };

            if current_hash != expected {
                return Err(StoreError::VisionConflict {
                    expected: expected.to_string(),
                    actual: current_hash,
                });
            }
        }

        let rendered = render_vision_markdown(doc);
        let mut parsed = parse_vision_markdown(&rendered)?;
        parsed.locked = doc.locked;
        parsed.dirty = false;

        if let Some(parent) = vision_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp_name = format!(
            ".vision.{}.{}.tmp",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        );
        let tmp_path = vision_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(tmp_name);
        fs::write(&tmp_path, &rendered)?;
        if let Err(err) = fs::rename(&tmp_path, vision_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }

        self.upsert_vision_row(repo_id, &parsed)?;
        Ok(parsed)
    }

    fn force_unlock_if_locked(&self, repo_id: &str) -> Result<()> {
        let conn = self.lock_conn();
        let now = chrono::Utc::now().to_rfc3339();
        conn.execute(
            "UPDATE visions SET locked = 0, updated_at = ?2 WHERE repo_id = ?1 AND locked != 0",
            params![repo_id, now],
        )?;
        Ok(())
    }

    fn upsert_vision_row(&self, repo_id: &str, doc: &VisionDoc) -> Result<()> {
        let conn = self.lock_conn();
        let now = chrono::Utc::now().to_rfc3339();
        conn.execute(
            r#"INSERT INTO visions (
                repo_id, summary, goals_json, non_goals_json, decisions_json, rules_json,
                locked, content_hash, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            ON CONFLICT(repo_id) DO UPDATE SET
                summary = excluded.summary,
                goals_json = excluded.goals_json,
                non_goals_json = excluded.non_goals_json,
                decisions_json = excluded.decisions_json,
                rules_json = excluded.rules_json,
                locked = excluded.locked,
                content_hash = excluded.content_hash,
                updated_at = excluded.updated_at"#,
            params![
                repo_id,
                doc.summary,
                serde_json::to_string(&doc.goals)?,
                serde_json::to_string(&doc.non_goals)?,
                serde_json::to_string(&doc.decisions)?,
                serde_json::to_string(&doc.rules)?,
                if doc.locked { 1_i64 } else { 0_i64 },
                doc.content_hash,
                now,
            ],
        )?;
        Ok(())
    }
}

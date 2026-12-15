//! SQLite v6 persistence for Single-Prompt Cockpit chat history, Focus pins, and settings.

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use ultron_core::PosixPath;

use crate::error::{Result, StoreError};
use crate::SqliteStore;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: i64,
    pub repo_id: String,
    pub role: String,
    pub posture: String,
    pub content: String,
    pub step_id: Option<String>,
    pub metadata_json: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewChatMessage {
    pub role: String,
    pub posture: String,
    pub content: String,
    pub step_id: Option<String>,
    pub metadata_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FocusPin {
    pub repo_id: String,
    pub path: String,
    pub kind: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CockpitSettings {
    pub repo_id: String,
    pub posture: String,
    pub strict_gate: bool,
    pub updated_at: String,
}

pub fn validate_posture(raw: &str) -> Result<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "challenge" => Ok("challenge"),
        "plan" => Ok("plan"),
        "build" => Ok("build"),
        other => Err(StoreError::InvalidVision(format!(
            "Invalid posture '{other}': expected 'challenge', 'plan', or 'build'"
        ))),
    }
}

pub fn validate_pin_kind(raw: &str) -> Result<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "file" => Ok("file"),
        "doc" => Ok("doc"),
        other => Err(StoreError::InvalidVision(format!(
            "Invalid focus pin kind '{other}': expected 'file' or 'doc'"
        ))),
    }
}

impl SqliteStore {
    pub fn append_chat_message(&self, repo_id: &str, msg: NewChatMessage) -> Result<ChatMessage> {
        let content = msg.content.trim().to_string();
        if content.is_empty() {
            return Err(StoreError::InvalidVision(
                "Chat message content cannot be empty".to_string(),
            ));
        }
        let posture = validate_posture(&msg.posture)?;
        let role = msg.role.trim();
        if role.is_empty() {
            return Err(StoreError::InvalidVision(
                "Chat message role cannot be empty".to_string(),
            ));
        }
        let now = chrono::Utc::now().to_rfc3339();
        let meta = if msg.metadata_json.trim().is_empty() {
            "{}".to_string()
        } else {
            msg.metadata_json
        };

        let conn = self.lock_conn();
        conn.execute(
            r#"INSERT INTO chat_messages (repo_id, role, posture, content, step_id, metadata_json, created_at)
               VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"#,
            params![repo_id, role, posture, content, msg.step_id, meta, now],
        )?;
        let id = conn.last_insert_rowid();
        Ok(ChatMessage {
            id,
            repo_id: repo_id.to_string(),
            role: role.to_string(),
            posture: posture.to_string(),
            content,
            step_id: msg.step_id,
            metadata_json: meta,
            created_at: now,
        })
    }

    pub fn list_chat_messages(&self, repo_id: &str) -> Result<Vec<ChatMessage>> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT id, repo_id, role, posture, content, step_id, metadata_json, created_at
             FROM chat_messages WHERE repo_id = ?1 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([repo_id], |row| {
            Ok(ChatMessage {
                id: row.get(0)?,
                repo_id: row.get(1)?,
                role: row.get(2)?,
                posture: row.get(3)?,
                content: row.get(4)?,
                step_id: row.get(5)?,
                metadata_json: row.get(6)?,
                created_at: row.get(7)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn delete_chat_message(&self, repo_id: &str, msg_id: i64) -> Result<()> {
        let conn = self.lock_conn();
        let changed = conn.execute(
            "DELETE FROM chat_messages WHERE id = ?1 AND repo_id = ?2",
            params![msg_id, repo_id],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound(format!(
                "Chat message {msg_id} not found for repository '{repo_id}'"
            )));
        }
        Ok(())
    }

    pub fn clear_chat_messages(&self, repo_id: &str) -> Result<()> {
        let conn = self.lock_conn();
        conn.execute("DELETE FROM chat_messages WHERE repo_id = ?1", [repo_id])?;
        Ok(())
    }

    pub fn list_focus_pins(&self, repo_id: &str) -> Result<Vec<FocusPin>> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare(
            "SELECT repo_id, path, kind, created_at
             FROM focus_pins WHERE repo_id = ?1 ORDER BY kind ASC, path ASC",
        )?;
        let rows = stmt.query_map([repo_id], |row| {
            Ok(FocusPin {
                repo_id: row.get(0)?,
                path: row.get(1)?,
                kind: row.get(2)?,
                created_at: row.get(3)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn set_focus_pin(
        &self,
        repo_id: &str,
        raw_path: &str,
        kind: &str,
        pinned: bool,
    ) -> Result<Vec<FocusPin>> {
        let valid_kind = validate_pin_kind(kind)?;
        let norm_path = PosixPath::new(raw_path.trim()).as_str().to_string();
        if norm_path.is_empty() {
            return Err(StoreError::InvalidVision(
                "Focus pin path cannot be empty".to_string(),
            ));
        }

        {
            let conn = self.lock_conn();
            if pinned {
                let now = chrono::Utc::now().to_rfc3339();
                conn.execute(
                    r#"INSERT INTO focus_pins (repo_id, path, kind, created_at)
                       VALUES (?1, ?2, ?3, ?4)
                       ON CONFLICT(repo_id, path) DO UPDATE SET kind = excluded.kind, created_at = excluded.created_at"#,
                    params![repo_id, norm_path, valid_kind, now],
                )?;
            } else {
                conn.execute(
                    "DELETE FROM focus_pins WHERE repo_id = ?1 AND path = ?2",
                    params![repo_id, norm_path],
                )?;
            }
        }
        self.list_focus_pins(repo_id)
    }

    pub fn get_cockpit_settings(&self, repo_id: &str) -> Result<CockpitSettings> {
        let conn = self.lock_conn();
        let row = conn
            .query_row(
                "SELECT repo_id, posture, strict_gate, updated_at FROM cockpit_settings WHERE repo_id = ?1",
                [repo_id],
                |r| {
                    let strict: i64 = r.get(2)?;
                    Ok(CockpitSettings {
                        repo_id: r.get(0)?,
                        posture: r.get(1)?,
                        strict_gate: strict != 0,
                        updated_at: r.get(3)?,
                    })
                },
            )
            .optional()?;
        Ok(row.unwrap_or_else(|| CockpitSettings {
            repo_id: repo_id.to_string(),
            posture: "plan".to_string(),
            strict_gate: false,
            updated_at: String::new(),
        }))
    }

    pub fn update_cockpit_settings(
        &self,
        repo_id: &str,
        posture: &str,
        strict_gate: bool,
    ) -> Result<CockpitSettings> {
        let valid_posture = validate_posture(posture)?;
        let now = chrono::Utc::now().to_rfc3339();
        let conn = self.lock_conn();
        conn.execute(
            r#"INSERT INTO cockpit_settings (repo_id, posture, strict_gate, updated_at)
               VALUES (?1, ?2, ?3, ?4)
               ON CONFLICT(repo_id) DO UPDATE SET
                   posture = excluded.posture,
                   strict_gate = excluded.strict_gate,
                   updated_at = excluded.updated_at"#,
            params![repo_id, valid_posture, i64::from(strict_gate), now],
        )?;
        Ok(CockpitSettings {
            repo_id: repo_id.to_string(),
            posture: valid_posture.to_string(),
            strict_gate,
            updated_at: now,
        })
    }
}

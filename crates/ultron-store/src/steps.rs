//! Sequential plan step persistence, single-active-step enforcement, and abort recovery.

use rusqlite::{params, ErrorCode, OptionalExtension, Row};
use ultron_core::{ExecutionMode, GateVerdict, PlanStep, PosixPath, StepStatus};

use crate::error::{Result, StoreError};
use crate::SqliteStore;

/// Input payload for creating a new draft `PlanStep`.
#[derive(Debug, Clone)]
pub struct NewStep {
    pub id: Option<String>,
    pub title: String,
    pub intent: String,
    pub allowed_files: Vec<String>,
    pub forbidden_files: Vec<String>,
    pub acceptance_criteria: Vec<String>,
    pub verify_cmd: Option<String>,
    pub token_budget: usize,
}

const STEP_SELECT_COLS: &str = r#"
    id, seq, title, intent, allowed_files_json, forbidden_files_json,
    acceptance_criteria_json, verify_cmd, token_budget, status, execution_mode,
    worktree_branch, worktree_path, runner_pid, started_at, last_gate_json,
    agent_summary, human_feedback, created_at, updated_at
"#;

fn normalize_glob_list(items: Vec<String>) -> Vec<String> {
    items
        .into_iter()
        .map(|item| PosixPath::new(item.trim()).as_str().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn map_step_row(row: &Row<'_>) -> rusqlite::Result<PlanStep> {
    let allowed_json: String = row.get(4)?;
    let forbidden_json: String = row.get(5)?;
    let criteria_json: String = row.get(6)?;
    let token_budget_i64: i64 = row.get(8)?;
    let status_str: String = row.get(9)?;
    let mode_str: String = row.get(10)?;
    let runner_pid_i64: Option<i64> = row.get(13)?;
    let last_gate_json: Option<String> = row.get(15)?;

    let allowed_files = serde_json::from_str(&allowed_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let forbidden_files = serde_json::from_str(&forbidden_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let acceptance_criteria = serde_json::from_str(&criteria_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let status = StepStatus::parse(&status_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(9, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let execution_mode = ExecutionMode::parse(&mode_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(10, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let last_gate = match last_gate_json {
        Some(raw) => Some(serde_json::from_str::<GateVerdict>(&raw).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(15, rusqlite::types::Type::Text, Box::new(e))
        })?),
        None => None,
    };

    Ok(PlanStep {
        id: row.get(0)?,
        seq: row.get(1)?,
        title: row.get(2)?,
        intent: row.get(3)?,
        allowed_files,
        forbidden_files,
        acceptance_criteria,
        verify_cmd: row.get(7)?,
        token_budget: token_budget_i64.max(0) as usize,
        status,
        execution_mode,
        worktree_branch: row.get(11)?,
        worktree_path: row.get(12)?,
        runner_pid: runner_pid_i64.map(|p| p as u32),
        started_at: row.get(14)?,
        last_gate,
        agent_summary: row.get(16)?,
        human_feedback: row.get(17)?,
        created_at: row.get(18)?,
        updated_at: row.get(19)?,
    })
}

impl SqliteStore {
    /// Create a new `Draft` plan step for `repo_id`.
    pub fn create_step(&self, repo_id: &str, input: NewStep) -> Result<PlanStep> {
        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;

        let next_seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM steps WHERE repo_id = ?1",
            [repo_id],
            |row| row.get(0),
        )?;

        let id = input.id.unwrap_or_else(|| format!("step-{next_seq}"));
        let allowed_files = normalize_glob_list(input.allowed_files);
        let forbidden_files = normalize_glob_list(input.forbidden_files);
        let now = chrono::Utc::now().to_rfc3339();

        let step = PlanStep {
            id: id.clone(),
            seq: next_seq,
            title: input.title,
            intent: input.intent,
            allowed_files,
            forbidden_files,
            acceptance_criteria: input.acceptance_criteria,
            verify_cmd: input.verify_cmd,
            token_budget: input.token_budget,
            status: StepStatus::Draft,
            execution_mode: ExecutionMode::Worktree,
            worktree_branch: None,
            worktree_path: None,
            runner_pid: None,
            started_at: None,
            last_gate: None,
            agent_summary: None,
            human_feedback: None,
            created_at: now.clone(),
            updated_at: now,
        };

        tx.execute(
            r#"INSERT INTO steps (
                id, repo_id, seq, title, intent, allowed_files_json, forbidden_files_json,
                acceptance_criteria_json, verify_cmd, token_budget, status, execution_mode,
                worktree_branch, worktree_path, runner_pid, started_at, last_gate_json,
                agent_summary, human_feedback, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, NULL, NULL, NULL, NULL, NULL, NULL, ?13, ?14)"#,
            params![
                step.id,
                repo_id,
                step.seq,
                step.title,
                step.intent,
                serde_json::to_string(&step.allowed_files)?,
                serde_json::to_string(&step.forbidden_files)?,
                serde_json::to_string(&step.acceptance_criteria)?,
                step.verify_cmd,
                step.token_budget as i64,
                step.status.as_str(),
                step.execution_mode.as_str(),
                step.created_at,
                step.updated_at,
            ],
        )?;

        tx.commit()?;
        Ok(step)
    }

    /// List all plan steps for `repo_id` ordered by sequence number.
    pub fn list_steps(&self, repo_id: &str) -> Result<Vec<PlanStep>> {
        let conn = self.lock_conn();
        let sql = format!(
            "SELECT {STEP_SELECT_COLS} FROM steps WHERE repo_id = ?1 ORDER BY seq ASC, created_at ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([repo_id], map_step_row)?;
        let mut steps = Vec::new();
        for row in rows {
            steps.push(row?);
        }
        Ok(steps)
    }

    /// Fetch a step by ID.
    pub fn get_step(&self, step_id: &str) -> Result<Option<PlanStep>> {
        let conn = self.lock_conn();
        let sql = format!("SELECT {STEP_SELECT_COLS} FROM steps WHERE id = ?1");
        let step = conn.query_row(&sql, [step_id], map_step_row).optional()?;
        Ok(step)
    }

    /// Fetch a step by `(repo_id, step_id)` using a direct indexed query.
    pub fn get_step_for_repo(&self, repo_id: &str, step_id: &str) -> Result<Option<PlanStep>> {
        let conn = self.lock_conn();
        let sql = format!("SELECT {STEP_SELECT_COLS} FROM steps WHERE id = ?1 AND repo_id = ?2");
        let step = conn
            .query_row(&sql, params![step_id, repo_id], map_step_row)
            .optional()?;
        Ok(step)
    }

    /// Fetch the single active (`running` or `gated`) step for `repo_id`, if any.
    pub fn get_active_step(&self, repo_id: &str) -> Result<Option<PlanStep>> {
        let conn = self.lock_conn();
        let sql = format!(
            "SELECT {STEP_SELECT_COLS} FROM steps WHERE repo_id = ?1 AND status IN ('running', 'gated') LIMIT 1"
        );
        let step = conn.query_row(&sql, [repo_id], map_step_row).optional()?;
        Ok(step)
    }

    /// Transition `Draft -> Approved`.
    pub fn approve_step_plan(&self, step_id: &str) -> Result<PlanStep> {
        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;
        let step = fetch_step_by_id(&tx, step_id)?;
        if step.status != StepStatus::Draft {
            return Err(StoreError::InvalidStepTransition(format!(
                "cannot approve step '{}' from status '{}'",
                step_id,
                step.status.as_str()
            )));
        }

        let now = chrono::Utc::now().to_rfc3339();
        tx.execute(
            "UPDATE steps SET status = ?1, updated_at = ?2 WHERE id = ?3",
            params![StepStatus::Approved.as_str(), now, step_id],
        )?;
        let updated = fetch_step_by_id(&tx, step_id)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Transition `Approved | Gated -> Running` (preserving `last_gate`, enforced by DB single-active index).
    pub fn start_step(
        &self,
        repo_id: &str,
        step_id: &str,
        mode: ExecutionMode,
        branch: Option<&str>,
        worktree_path: Option<&str>,
        runner_pid: Option<u32>,
    ) -> Result<PlanStep> {
        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;
        let step = fetch_step_for_repo(&tx, repo_id, step_id)?;
        let can_rerun_feedback = step.status == StepStatus::Running
            && step.runner_pid.is_none()
            && step.human_feedback.is_some();
        if !matches!(step.status, StepStatus::Approved | StepStatus::Gated) && !can_rerun_feedback {
            return Err(StoreError::InvalidStepTransition(format!(
                "cannot start step '{}' from status '{}'",
                step_id,
                step.status.as_str()
            )));
        }

        let now = chrono::Utc::now().to_rfc3339();
        let norm_worktree = worktree_path.map(|p| PosixPath::new(p).as_str().to_string());
        let update_res = tx.execute(
            r#"UPDATE steps
               SET status = ?1,
                   execution_mode = ?2,
                   worktree_branch = ?3,
                   worktree_path = ?4,
                   runner_pid = ?5,
                   started_at = ?6,
                   updated_at = ?6
               WHERE id = ?7 AND repo_id = ?8"#,
            params![
                StepStatus::Running.as_str(),
                mode.as_str(),
                branch,
                norm_worktree,
                runner_pid.map(i64::from),
                now,
                step_id,
                repo_id,
            ],
        );

        if let Err(err) = update_res {
            if matches!(
                err,
                rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error {
                        code: ErrorCode::ConstraintViolation,
                        ..
                    },
                    _
                )
            ) {
                return Err(StoreError::ActiveStepExists(repo_id.to_string()));
            }
            return Err(err.into());
        }

        let updated = fetch_step_for_repo(&tx, repo_id, step_id)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Update the live child runner PID for an active `Running` step.
    pub fn update_step_runner_pid(
        &self,
        repo_id: &str,
        step_id: &str,
        runner_pid: Option<u32>,
    ) -> Result<()> {
        let conn = self.lock_conn();
        let now = chrono::Utc::now().to_rfc3339();
        conn.execute(
            "UPDATE steps SET runner_pid = ?1, updated_at = ?2 WHERE id = ?3 AND repo_id = ?4",
            params![runner_pid.map(i64::from), now, step_id, repo_id],
        )?;
        Ok(())
    }

    /// Transition `Running | Gated -> Gated` with persisted `GateVerdict`.
    pub fn mark_step_gated(&self, step_id: &str, verdict: &GateVerdict) -> Result<PlanStep> {
        self.mark_step_gated_with_summary(step_id, verdict, None)
    }

    /// Transition `Running | Gated -> Gated` with persisted `GateVerdict` and optional agent summary.
    pub fn mark_step_gated_with_summary(
        &self,
        step_id: &str,
        verdict: &GateVerdict,
        agent_summary: Option<&str>,
    ) -> Result<PlanStep> {
        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;
        let step = fetch_step_by_id(&tx, step_id)?;
        if !matches!(step.status, StepStatus::Running | StepStatus::Gated) {
            return Err(StoreError::InvalidStepTransition(format!(
                "cannot mark step '{}' gated from status '{}'",
                step_id,
                step.status.as_str()
            )));
        }

        let now = chrono::Utc::now().to_rfc3339();
        let verdict_json = serde_json::to_string(verdict)?;
        let cleaned_summary = agent_summary
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or(step.agent_summary);
        // Clear previous human_feedback when a fresh gated submission arrives.
        tx.execute(
            r#"UPDATE steps
               SET status = ?1,
                   last_gate_json = ?2,
                   agent_summary = ?3,
                   human_feedback = NULL,
                   runner_pid = NULL,
                   updated_at = ?4
               WHERE id = ?5"#,
            params![
                StepStatus::Gated.as_str(),
                verdict_json,
                cleaned_summary,
                now,
                step_id
            ],
        )?;
        let updated = fetch_step_by_id(&tx, step_id)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Persist human review feedback on an active (`Gated` or `Running`) step and move it to
    /// `Running` so the coding agent receives the requested changes on its next MCP call.
    pub fn request_step_changes(
        &self,
        repo_id: &str,
        step_id: &str,
        feedback: &str,
    ) -> Result<PlanStep> {
        let trimmed = feedback.trim();
        if trimmed.is_empty() {
            return Err(StoreError::InvalidStepTransition(
                "feedback cannot be empty when requesting changes".to_string(),
            ));
        }

        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;
        let step = fetch_step_for_repo(&tx, repo_id, step_id)?;
        if !matches!(step.status, StepStatus::Gated | StepStatus::Running) {
            return Err(StoreError::InvalidStepTransition(format!(
                "cannot request changes on step '{}' from status '{}' (expected 'gated' or 'running')",
                step_id,
                step.status.as_str()
            )));
        }

        let now = chrono::Utc::now().to_rfc3339();
        tx.execute(
            r#"UPDATE steps
               SET status = ?1,
                   human_feedback = ?2,
                   runner_pid = NULL,
                   updated_at = ?3
               WHERE id = ?4 AND repo_id = ?5"#,
            params![StepStatus::Running.as_str(), trimmed, now, step_id, repo_id],
        )?;
        let updated = fetch_step_for_repo(&tx, repo_id, step_id)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Transition `Gated -> Merged`.
    pub fn mark_step_merged(&self, step_id: &str) -> Result<PlanStep> {
        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;
        let step = fetch_step_by_id(&tx, step_id)?;
        if step.status != StepStatus::Gated {
            return Err(StoreError::InvalidStepTransition(format!(
                "cannot merge step '{}' from status '{}'",
                step_id,
                step.status.as_str()
            )));
        }

        let now = chrono::Utc::now().to_rfc3339();
        tx.execute(
            "UPDATE steps SET status = ?1, runner_pid = NULL, human_feedback = NULL, updated_at = ?2 WHERE id = ?3",
            params![StepStatus::Merged.as_str(), now, step_id],
        )?;
        let updated = fetch_step_by_id(&tx, step_id)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Transition `Gated | Running -> RolledBack` and clear worktree/runner metadata.
    pub fn mark_step_rolled_back(&self, step_id: &str) -> Result<PlanStep> {
        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;
        let step = fetch_step_by_id(&tx, step_id)?;
        if !matches!(step.status, StepStatus::Gated | StepStatus::Running) {
            return Err(StoreError::InvalidStepTransition(format!(
                "cannot rollback step '{}' from status '{}'",
                step_id,
                step.status.as_str()
            )));
        }

        let now = chrono::Utc::now().to_rfc3339();
        tx.execute(
            r#"UPDATE steps
               SET status = ?1,
                   runner_pid = NULL,
                   worktree_branch = NULL,
                   worktree_path = NULL,
                   human_feedback = NULL,
                   updated_at = ?2
               WHERE id = ?3"#,
            params![StepStatus::RolledBack.as_str(), now, step_id],
        )?;
        let updated = fetch_step_by_id(&tx, step_id)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Recover a stuck/crashed `Running` step back to `Approved`, clearing runtime metadata.
    pub fn abort_active_step(&self, repo_id: &str, step_id: Option<&str>) -> Result<PlanStep> {
        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;

        let target = match step_id {
            Some(id) => fetch_step_for_repo(&tx, repo_id, id)?,
            None => {
                let sql = format!(
                    "SELECT {STEP_SELECT_COLS} FROM steps WHERE repo_id = ?1 AND status IN ('running', 'gated') LIMIT 1"
                );
                tx.query_row(&sql, [repo_id], map_step_row)
                    .optional()?
                    .ok_or_else(|| {
                        StoreError::StepNotFound(format!("no active step for repo '{repo_id}'"))
                    })?
            }
        };

        if target.status != StepStatus::Running {
            return Err(StoreError::InvalidStepTransition(format!(
                "cannot abort step '{}' from status '{}' (expected 'running')",
                target.id,
                target.status.as_str()
            )));
        }

        let now = chrono::Utc::now().to_rfc3339();
        tx.execute(
            r#"UPDATE steps
               SET status = ?1,
                   runner_pid = NULL,
                   started_at = NULL,
                   worktree_branch = NULL,
                   worktree_path = NULL,
                   updated_at = ?2
               WHERE id = ?3 AND repo_id = ?4"#,
            params![StepStatus::Approved.as_str(), now, target.id, repo_id],
        )?;
        let updated = fetch_step_for_repo(&tx, repo_id, &target.id)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Update fields of an existing `Draft` step for `repo_id`.
    #[allow(clippy::too_many_arguments)]
    pub fn update_draft_step(
        &self,
        repo_id: &str,
        step_id: &str,
        title: String,
        intent: String,
        allowed_files: Vec<String>,
        forbidden_files: Vec<String>,
        verify_cmd: Option<String>,
    ) -> Result<PlanStep> {
        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;
        let step = fetch_step_for_repo(&tx, repo_id, step_id)?;
        if step.status != StepStatus::Draft {
            return Err(StoreError::InvalidStepTransition(format!(
                "cannot edit step '{}' while status is '{}' (only 'draft' steps can be edited)",
                step_id,
                step.status.as_str()
            )));
        }

        let norm_allowed = normalize_glob_list(allowed_files);
        let norm_forbidden = normalize_glob_list(forbidden_files);
        let now = chrono::Utc::now().to_rfc3339();
        tx.execute(
            r#"UPDATE steps
               SET title = ?1,
                   intent = ?2,
                   allowed_files_json = ?3,
                   forbidden_files_json = ?4,
                   verify_cmd = ?5,
                   updated_at = ?6
               WHERE id = ?7 AND repo_id = ?8"#,
            params![
                title,
                intent,
                serde_json::to_string(&norm_allowed)?,
                serde_json::to_string(&norm_forbidden)?,
                verify_cmd,
                now,
                step_id,
                repo_id,
            ],
        )?;
        let updated = fetch_step_for_repo(&tx, repo_id, step_id)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Delete an existing `Draft` step for `repo_id`.
    pub fn delete_draft_step(&self, repo_id: &str, step_id: &str) -> Result<()> {
        let mut conn = self.lock_conn();
        let tx = conn.transaction()?;
        let step = fetch_step_for_repo(&tx, repo_id, step_id)?;
        if step.status != StepStatus::Draft {
            return Err(StoreError::InvalidStepTransition(format!(
                "cannot delete step '{}' while status is '{}' (only 'draft' steps can be deleted)",
                step_id,
                step.status.as_str()
            )));
        }

        tx.execute(
            "DELETE FROM steps WHERE id = ?1 AND repo_id = ?2",
            params![step_id, repo_id],
        )?;
        tx.commit()?;
        Ok(())
    }
}

fn fetch_step_by_id(conn: &rusqlite::Connection, step_id: &str) -> Result<PlanStep> {
    let sql = format!("SELECT {STEP_SELECT_COLS} FROM steps WHERE id = ?1");
    conn.query_row(&sql, [step_id], map_step_row)
        .optional()?
        .ok_or_else(|| StoreError::StepNotFound(step_id.to_string()))
}

fn fetch_step_for_repo(
    conn: &rusqlite::Connection,
    repo_id: &str,
    step_id: &str,
) -> Result<PlanStep> {
    let sql = format!("SELECT {STEP_SELECT_COLS} FROM steps WHERE id = ?1 AND repo_id = ?2");
    conn.query_row(&sql, params![step_id, repo_id], map_step_row)
        .optional()?
        .ok_or_else(|| StoreError::StepNotFound(step_id.to_string()))
}

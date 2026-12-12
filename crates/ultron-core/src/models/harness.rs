//! Harness domain models for vision lock, sequential steps, gate verdicts, and telemetry.

use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::ids::PosixPath;

/// Machine-enforceable architectural rule declared in `.ultron/vision.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StructuralRule {
    ProtectedPath(String),
    ForbidImport { from: String, to: String },
    MaxComplexity(u32),
}

/// Product vision contract synced from `.ultron/vision.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisionDoc {
    pub summary: String,
    pub goals: Vec<String>,
    pub non_goals: Vec<String>,
    pub decisions: Vec<String>,
    pub rules: Vec<StructuralRule>,
    pub locked: bool,
    pub dirty: bool,
    pub content_hash: String,
}

impl VisionDoc {
    /// Construct an empty, unlocked `VisionDoc` fallback for uninitialized repositories.
    pub fn empty() -> Self {
        Self {
            summary: String::new(),
            goals: Vec::new(),
            non_goals: Vec::new(),
            decisions: Vec::new(),
            rules: Vec::new(),
            locked: false,
            dirty: false,
            content_hash: String::new(),
        }
    }
}

/// Lifecycle state of a sequential plan step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StepStatus {
    Draft,
    Approved,
    Running,
    Gated,
    Merged,
    RolledBack,
}

impl StepStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Approved => "approved",
            Self::Running => "running",
            Self::Gated => "gated",
            Self::Merged => "merged",
            Self::RolledBack => "rolled_back",
        }
    }

    pub fn parse(s: &str) -> crate::Result<Self> {
        s.parse()
    }
}

impl FromStr for StepStatus {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "draft" => Ok(Self::Draft),
            "approved" => Ok(Self::Approved),
            "running" => Ok(Self::Running),
            "gated" => Ok(Self::Gated),
            "merged" => Ok(Self::Merged),
            "rolled_back" | "rolledback" => Ok(Self::RolledBack),
            other => Err(CoreError::InvalidConfiguration(format!(
                "unknown step status: {other}"
            ))),
        }
    }
}

/// Execution isolation mode for a plan step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExecutionMode {
    Worktree,
    Direct,
}

impl ExecutionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Worktree => "worktree",
            Self::Direct => "direct",
        }
    }

    pub fn parse(s: &str) -> crate::Result<Self> {
        s.parse()
    }
}

impl FromStr for ExecutionMode {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "worktree" => Ok(Self::Worktree),
            "direct" => Ok(Self::Direct),
            other => Err(CoreError::InvalidConfiguration(format!(
                "unknown execution mode: {other}"
            ))),
        }
    }
}

/// Deterministic verification outcome for a candidate diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateVerdict {
    pub passed: bool,
    pub blocking_reasons: Vec<String>,
    pub warnings: Vec<String>,
    pub touched_files: Vec<PosixPath>,
    pub verify_exit_code: Option<i32>,
    pub verify_output_tail: String,
    pub remediation_advice: String,
}

/// Sequential implementation step tracked in the harness store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    pub id: String,
    pub seq: i64,
    pub title: String,
    pub intent: String,
    pub allowed_files: Vec<String>,
    pub forbidden_files: Vec<String>,
    pub acceptance_criteria: Vec<String>,
    pub verify_cmd: Option<String>,
    pub token_budget: usize,
    pub status: StepStatus,
    pub execution_mode: ExecutionMode,
    pub worktree_branch: Option<String>,
    pub worktree_path: Option<String>,
    pub runner_pid: Option<u32>,
    pub started_at: Option<String>,
    pub last_gate: Option<GateVerdict>,
    #[serde(default)]
    pub agent_summary: Option<String>,
    #[serde(default)]
    pub human_feedback: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl PlanStep {
    /// Construct an ephemeral ad-hoc step for one-off context compilation or diff validation.
    pub fn ad_hoc(allowed_files: Vec<String>, budget: usize) -> Self {
        Self {
            id: "ad-hoc".to_string(),
            seq: 0,
            title: "Ad-hoc context".to_string(),
            intent: "Inspect surgical context".to_string(),
            allowed_files: allowed_files
                .into_iter()
                .map(|p| PosixPath::new(p).as_str().to_string())
                .collect(),
            forbidden_files: Vec::new(),
            acceptance_criteria: Vec::new(),
            verify_cmd: None,
            token_budget: budget,
            status: StepStatus::Draft,
            execution_mode: ExecutionMode::Direct,
            worktree_branch: None,
            worktree_path: None,
            runner_pid: None,
            started_at: None,
            last_gate: None,
            agent_summary: None,
            human_feedback: None,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }
}

/// Measured context compression and gate outcome event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryEvent {
    pub step_id: Option<String>,
    pub actor: String,
    pub packet_tokens: usize,
    pub neighborhood_baseline_tokens: usize,
    pub gate_passed: bool,
    pub blocked_count: usize,
    pub created_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_step_status_and_execution_mode_roundtrip() {
        let statuses = [
            StepStatus::Draft,
            StepStatus::Approved,
            StepStatus::Running,
            StepStatus::Gated,
            StepStatus::Merged,
            StepStatus::RolledBack,
        ];
        for status in statuses {
            let s = status.as_str();
            assert_eq!(StepStatus::parse(s).unwrap(), status);
            assert_eq!(s.parse::<StepStatus>().unwrap(), status);
        }
        assert_eq!(
            StepStatus::parse("RolledBack").unwrap(),
            StepStatus::RolledBack
        );
        assert!(StepStatus::parse("bogus").is_err());

        for mode in [ExecutionMode::Worktree, ExecutionMode::Direct] {
            let s = mode.as_str();
            assert_eq!(ExecutionMode::parse(s).unwrap(), mode);
            assert_eq!(s.parse::<ExecutionMode>().unwrap(), mode);
        }
        assert!(ExecutionMode::parse("invalid").is_err());
    }

    #[test]
    fn test_harness_models_serde_roundtrip() {
        let vision = VisionDoc {
            summary: "Anti-drift coding harness".into(),
            goals: vec!["Lock vision".into()],
            non_goals: vec!["Cloud sync".into()],
            decisions: vec!["SQLite WAL".into()],
            rules: vec![
                StructuralRule::ProtectedPath("src/auth/**".into()),
                StructuralRule::ForbidImport {
                    from: "ui/**".into(),
                    to: "db/**".into(),
                },
                StructuralRule::MaxComplexity(12),
            ],
            locked: true,
            dirty: false,
            content_hash: "abc123".into(),
        };
        let decoded_vision: VisionDoc =
            serde_json::from_str(&serde_json::to_string(&vision).unwrap()).unwrap();
        assert_eq!(decoded_vision, vision);

        let verdict = GateVerdict {
            passed: false,
            blocking_reasons: vec!["Out of scope".into()],
            warnings: vec!["Missing doc".into()],
            touched_files: vec![PosixPath::new("src/lib.rs")],
            verify_exit_code: Some(1),
            verify_output_tail: "test failed".into(),
            remediation_advice: "Revert src/other.rs".into(),
        };
        let step = PlanStep {
            id: "step-1".into(),
            seq: 1,
            title: "Add parser".into(),
            intent: "Extract signatures".into(),
            allowed_files: vec!["src/lib.rs".into()],
            forbidden_files: vec![],
            acceptance_criteria: vec!["Tests pass".into()],
            verify_cmd: Some("cargo test".into()),
            token_budget: 1200,
            status: StepStatus::Gated,
            execution_mode: ExecutionMode::Worktree,
            worktree_branch: Some("ultron/step-1".into()),
            worktree_path: Some(".ultron/worktrees/step-1".into()),
            runner_pid: Some(4242),
            started_at: Some("2026-12-08T00:00:00Z".into()),
            last_gate: Some(verdict),
            agent_summary: Some("Extracted signatures".into()),
            human_feedback: None,
            created_at: "2026-12-08T00:00:00Z".into(),
            updated_at: "2026-12-08T00:01:00Z".into(),
        };
        let decoded_step: PlanStep =
            serde_json::from_str(&serde_json::to_string(&step).unwrap()).unwrap();
        assert_eq!(decoded_step, step);

        let event = TelemetryEvent {
            step_id: Some("step-1".into()),
            actor: "mcp".into(),
            packet_tokens: 450,
            neighborhood_baseline_tokens: 1800,
            gate_passed: true,
            blocked_count: 0,
            created_at: "2026-12-08T00:02:00Z".into(),
        };
        let decoded_event: TelemetryEvent =
            serde_json::from_str(&serde_json::to_string(&event).unwrap()).unwrap();
        assert_eq!(decoded_event, event);
    }
}

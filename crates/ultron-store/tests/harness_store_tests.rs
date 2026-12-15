use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use ultron_core::{
    ExecutionMode, GateVerdict, PosixPath, StepStatus, StructuralRule, TelemetryEvent, VisionDoc,
};
use ultron_store::{
    hash_vision_markdown, parse_vision_markdown, render_vision_markdown, NewChatMessage, NewStep,
    SqliteStore, StoreError,
};

static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("ultron-store-{prefix}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn sample_vision_md() -> &'static str {
    r#"# Product Vision

## Vision
Build a deterministic anti-drift coding harness in Rust.

## Goals
- Lock product vision before editing code
- Enforce step boundaries and structural invariants

## Non-Goals
- Cloud sync
- Parallel step worktrees

## Key Decisions
- SQLite WAL storage in .ultron/harness.db

## Structural Rules
- protected: src/auth/**
- forbid_import: ui/** -> db/**
- max_complexity: 12
"#
}

#[test]
fn test_migrations_v1_through_v4_idempotent() {
    let dir = TempDir::new("migrations");
    let db_path = dir.path.join("harness.db");

    {
        let _store1 = SqliteStore::open(&db_path).unwrap();
    }
    let store2 = SqliteStore::open(&db_path).unwrap();

    let versions = store2.applied_migration_versions().unwrap();
    assert_eq!(versions, vec![1, 2, 3, 4, 5, 6]);

    assert!(store2.table_exists("repositories").unwrap());
    assert!(store2.table_exists("visions").unwrap());
    assert!(store2.table_exists("steps").unwrap());
    assert!(store2.table_exists("telemetry_events").unwrap());
    assert!(store2.table_exists("chat_messages").unwrap());
    assert!(store2.table_exists("focus_pins").unwrap());
    assert!(store2.table_exists("cockpit_settings").unwrap());
    assert!(!store2.table_exists("lore_entities").unwrap());
}

#[test]
fn test_vision_lock_roundtrip_and_structural_rules_parsing() {
    let dir = TempDir::new("vision-roundtrip");
    let db_path = dir.path.join("harness.db");
    let vision_path = dir.path.join(".ultron").join("vision.md");
    fs::create_dir_all(vision_path.parent().unwrap()).unwrap();
    fs::write(&vision_path, sample_vision_md()).unwrap();

    let store = SqliteStore::open(&db_path).unwrap();
    store
        .ensure_repository("repo-1", &dir.path.to_string_lossy())
        .unwrap();

    let locked_doc = store.lock_vision("repo-1", &vision_path).unwrap();
    assert!(locked_doc.locked);
    assert!(!locked_doc.dirty);
    assert_eq!(
        locked_doc.summary,
        "Build a deterministic anti-drift coding harness in Rust."
    );
    assert_eq!(locked_doc.goals.len(), 2);
    assert_eq!(locked_doc.non_goals.len(), 2);
    assert_eq!(locked_doc.decisions.len(), 1);
    assert_eq!(
        locked_doc.rules,
        vec![
            StructuralRule::ProtectedPath("src/auth/**".into()),
            StructuralRule::ForbidImport {
                from: "ui/**".into(),
                to: "db/**".into(),
            },
            StructuralRule::MaxComplexity(12),
        ]
    );

    // Windows CRLF and Unix LF must produce identical SHA-256 hashes.
    let lf = sample_vision_md().replace("\r\n", "\n");
    let crlf = lf.replace('\n', "\r\n");
    assert_eq!(hash_vision_markdown(&lf), hash_vision_markdown(&crlf));

    let synced = store
        .sync_and_verify_vision("repo-1", &vision_path)
        .unwrap();
    assert!(synced.locked);
    assert!(!synced.dirty);
    assert_eq!(synced.content_hash, locked_doc.content_hash);

    // Render and re-parse preserves all structured fields.
    let rendered = render_vision_markdown(&synced);
    let reparsed = parse_vision_markdown(&rendered).unwrap();
    assert_eq!(reparsed.summary, synced.summary);
    assert_eq!(reparsed.goals, synced.goals);
    assert_eq!(reparsed.non_goals, synced.non_goals);
    assert_eq!(reparsed.decisions, synced.decisions);
    assert_eq!(reparsed.rules, synced.rules);

    store.unlock_vision("repo-1").unwrap();
    let unlocked = store
        .sync_and_verify_vision("repo-1", &vision_path)
        .unwrap();
    assert!(!unlocked.locked);
    assert!(!unlocked.dirty);
}

#[test]
fn test_vision_tamper_fails_closed_and_malformed_md_errors_cleanly() {
    let dir = TempDir::new("vision-tamper");
    let vision_path = dir.path.join("vision.md");
    fs::write(&vision_path, sample_vision_md()).unwrap();

    let store = SqliteStore::in_memory().unwrap();
    store
        .ensure_repository("repo-1", &dir.path.to_string_lossy())
        .unwrap();
    store.lock_vision("repo-1", &vision_path).unwrap();

    // Tamper with vision.md on disk while locked.
    let tampered = sample_vision_md().replace("Cloud sync", "Silent auto-merge");
    fs::write(&vision_path, tampered).unwrap();

    let verified = store
        .sync_and_verify_vision("repo-1", &vision_path)
        .unwrap();
    assert!(!verified.locked);
    assert!(verified.dirty);

    // Subsequent sync still reports unlocked & dirty (fail closed).
    let verified_again = store
        .sync_and_verify_vision("repo-1", &vision_path)
        .unwrap();
    assert!(!verified_again.locked);
    assert!(verified_again.dirty);

    // Empty markdown and missing ## Vision must return StoreError::InvalidVision.
    assert!(matches!(
        parse_vision_markdown("   \n  "),
        Err(StoreError::InvalidVision(_))
    ));
    assert!(matches!(
        parse_vision_markdown("## Goals\n- Only goals\n"),
        Err(StoreError::InvalidVision(_))
    ));

    fs::write(&vision_path, "").unwrap();
    assert!(matches!(
        store.sync_and_verify_vision("repo-1", &vision_path),
        Err(StoreError::InvalidVision(_))
    ));
}

#[test]
fn test_save_vision_atomic_rejects_stale_expected_hash() {
    let dir = TempDir::new("vision-conflict");
    let vision_path = dir.path.join("vision.md");
    fs::write(&vision_path, sample_vision_md()).unwrap();

    let store = SqliteStore::in_memory().unwrap();
    store
        .ensure_repository("repo-1", &dir.path.to_string_lossy())
        .unwrap();
    let initial = store.lock_vision("repo-1", &vision_path).unwrap();

    let mut updated = VisionDoc {
        summary: "Updated product vision summary.".into(),
        ..initial.clone()
    };

    let err = store
        .save_vision_atomic("repo-1", &vision_path, &updated, Some("stale-hash"))
        .unwrap_err();
    assert!(matches!(err, StoreError::VisionConflict { .. }));

    updated.locked = false;
    let saved = store
        .save_vision_atomic(
            "repo-1",
            &vision_path,
            &updated,
            Some(&initial.content_hash),
        )
        .unwrap();
    assert_ne!(saved.content_hash, initial.content_hash);
    assert!(!saved.dirty);
    let on_disk = fs::read_to_string(&vision_path).unwrap();
    assert!(on_disk.contains("Updated product vision summary."));
}

#[test]
fn test_single_active_step_enforced_by_db() {
    let store = SqliteStore::in_memory().unwrap();
    store.ensure_repository("repo-1", "/tmp/repo-1").unwrap();

    let s1 = store
        .create_step(
            "repo-1",
            NewStep {
                id: None,
                title: "Step one".into(),
                intent: "Edit auth".into(),
                allowed_files: vec![r"src\auth.rs".into()],
                forbidden_files: vec![r"src\db.rs".into()],
                acceptance_criteria: vec!["cargo test passes".into()],
                verify_cmd: Some("cargo test".into()),
                token_budget: 1500,
            },
        )
        .unwrap();
    assert_eq!(s1.id, "step-1");
    assert_eq!(s1.seq, 1);
    assert_eq!(s1.status, StepStatus::Draft);
    assert_eq!(s1.allowed_files, vec!["src/auth.rs"]);
    assert_eq!(s1.forbidden_files, vec!["src/db.rs"]);

    let s2 = store
        .create_step(
            "repo-1",
            NewStep {
                id: None,
                title: "Step two".into(),
                intent: "Edit api".into(),
                allowed_files: vec!["src/api.rs".into()],
                forbidden_files: vec![],
                acceptance_criteria: vec![],
                verify_cmd: None,
                token_budget: 1200,
            },
        )
        .unwrap();
    assert_eq!(s2.id, "step-2");
    assert_eq!(s2.seq, 2);

    store.approve_step_plan(&s1.id).unwrap();
    store.approve_step_plan(&s2.id).unwrap();

    let running = store
        .start_step(
            "repo-1",
            &s1.id,
            ExecutionMode::Worktree,
            Some("ultron/step-1"),
            Some(".ultron/worktrees/step-1"),
            Some(12345),
        )
        .unwrap();
    assert_eq!(running.status, StepStatus::Running);
    assert_eq!(running.runner_pid, Some(12345));

    // Second running step on same repo must fail with ActiveStepExists.
    let err = store
        .start_step("repo-1", &s2.id, ExecutionMode::Direct, None, None, None)
        .unwrap_err();
    assert!(matches!(err, StoreError::ActiveStepExists(_)));

    // Transitioning Step 1 to Gated still blocks Step 2.
    let verdict = GateVerdict {
        passed: true,
        blocking_reasons: vec![],
        warnings: vec![],
        touched_files: vec![PosixPath::new("src/auth.rs")],
        verify_exit_code: Some(0),
        verify_output_tail: "ok".into(),
        remediation_advice: String::new(),
    };
    let gated = store.mark_step_gated(&s1.id, &verdict).unwrap();
    assert_eq!(gated.status, StepStatus::Gated);

    let err_gated = store
        .start_step("repo-1", &s2.id, ExecutionMode::Direct, None, None, None)
        .unwrap_err();
    assert!(matches!(err_gated, StoreError::ActiveStepExists(_)));

    // Merging Step 1 frees the active slot for Step 2.
    let merged = store.mark_step_merged(&s1.id).unwrap();
    assert_eq!(merged.status, StepStatus::Merged);
    assert!(store.get_active_step("repo-1").unwrap().is_none());

    let s2_running = store
        .start_step("repo-1", &s2.id, ExecutionMode::Direct, None, None, None)
        .unwrap();
    assert_eq!(s2_running.status, StepStatus::Running);
}

#[test]
fn test_abort_recovers_stuck_running_step() {
    let store = SqliteStore::in_memory().unwrap();
    store.ensure_repository("repo-1", "/tmp/repo-1").unwrap();

    let s1 = store
        .create_step(
            "repo-1",
            NewStep {
                id: None,
                title: "Stuck step".into(),
                intent: "Recover after crash".into(),
                allowed_files: vec!["src/lib.rs".into()],
                forbidden_files: vec![],
                acceptance_criteria: vec![],
                verify_cmd: None,
                token_budget: 1000,
            },
        )
        .unwrap();
    let s2 = store
        .create_step(
            "repo-1",
            NewStep {
                id: None,
                title: "Next step".into(),
                intent: "Should run after abort".into(),
                allowed_files: vec!["src/main.rs".into()],
                forbidden_files: vec![],
                acceptance_criteria: vec![],
                verify_cmd: None,
                token_budget: 1000,
            },
        )
        .unwrap();

    store.approve_step_plan(&s1.id).unwrap();
    store.approve_step_plan(&s2.id).unwrap();

    let started = store
        .start_step(
            "repo-1",
            &s1.id,
            ExecutionMode::Worktree,
            Some("ultron/step-1"),
            Some(".ultron/worktrees/step-1"),
            Some(999_999),
        )
        .unwrap();
    assert_eq!(started.runner_pid, Some(999_999));
    assert!(started.started_at.is_some());

    let aborted = store.abort_active_step("repo-1", None).unwrap();
    assert_eq!(aborted.id, s1.id);
    assert_eq!(aborted.status, StepStatus::Approved);
    assert_eq!(aborted.runner_pid, None);
    assert_eq!(aborted.started_at, None);
    assert_eq!(aborted.worktree_branch, None);
    assert_eq!(aborted.worktree_path, None);
    assert!(store.get_active_step("repo-1").unwrap().is_none());

    let started_s2 = store
        .start_step("repo-1", &s2.id, ExecutionMode::Direct, None, None, None)
        .unwrap();
    assert_eq!(started_s2.status, StepStatus::Running);
}

#[test]
fn test_gated_failed_step_can_reenter_running() {
    let store = SqliteStore::in_memory().unwrap();
    store.ensure_repository("repo-1", "/tmp/repo-1").unwrap();

    let s1 = store
        .create_step(
            "repo-1",
            NewStep {
                id: None,
                title: "Iterative fix".into(),
                intent: "Fix test".into(),
                allowed_files: vec!["src/lib.rs".into()],
                forbidden_files: vec![],
                acceptance_criteria: vec![],
                verify_cmd: Some("cargo test".into()),
                token_budget: 1500,
            },
        )
        .unwrap();
    store.approve_step_plan(&s1.id).unwrap();
    store
        .start_step("repo-1", &s1.id, ExecutionMode::Worktree, None, None, None)
        .unwrap();

    let failed_verdict = GateVerdict {
        passed: false,
        blocking_reasons: vec!["cargo test failed".into()],
        warnings: vec![],
        touched_files: vec![PosixPath::new("src/lib.rs")],
        verify_exit_code: Some(101),
        verify_output_tail: "assertion failed".into(),
        remediation_advice: "Fix failing unit test in src/lib.rs".into(),
    };
    let gated = store.mark_step_gated(&s1.id, &failed_verdict).unwrap();
    assert_eq!(gated.status, StepStatus::Gated);
    assert_eq!(gated.last_gate.as_ref(), Some(&failed_verdict));

    let reentered = store
        .start_step(
            "repo-1",
            &s1.id,
            ExecutionMode::Worktree,
            Some("ultron/step-1"),
            Some(".ultron/worktrees/step-1"),
            Some(42),
        )
        .unwrap();
    assert_eq!(reentered.status, StepStatus::Running);
    assert_eq!(reentered.last_gate, Some(failed_verdict));
}

#[test]
fn test_record_telemetry_and_summary() {
    let store = SqliteStore::in_memory().unwrap();
    store.ensure_repository("repo-1", "/tmp/repo-1").unwrap();

    store
        .record_telemetry(
            "repo-1",
            &TelemetryEvent {
                step_id: Some("step-1".into()),
                actor: "cli".into(),
                packet_tokens: 500,
                neighborhood_baseline_tokens: 2000,
                gate_passed: true,
                blocked_count: 0,
                created_at: "2026-12-08T10:00:00Z".into(),
            },
        )
        .unwrap();
    store
        .record_telemetry(
            "repo-1",
            &TelemetryEvent {
                step_id: Some("step-2".into()),
                actor: "mcp".into(),
                packet_tokens: 500,
                neighborhood_baseline_tokens: 2000,
                gate_passed: false,
                blocked_count: 2,
                created_at: "2026-12-08T10:05:00Z".into(),
            },
        )
        .unwrap();

    let summary = store.telemetry_summary("repo-1").unwrap();
    assert_eq!(summary.total_events, 2);
    assert_eq!(summary.total_packet_tokens, 1000);
    assert_eq!(summary.total_baseline_tokens, 4000);
    assert!((summary.avg_compression_pct - 75.0).abs() < 1e-6);
    assert_eq!(summary.gate_pass_count, 1);
    assert_eq!(summary.gate_fail_count, 1);
    assert_eq!(summary.total_blocked_count, 2);
}

#[test]
fn test_cockpit_v6_chat_focus_settings_and_revision_invalidation() {
    let store = SqliteStore::in_memory().unwrap();
    store.ensure_repository("repo-1", "/tmp/repo-1").unwrap();

    // Invalid posture / kind rejected cleanly
    assert!(matches!(
        store.update_cockpit_settings("repo-1", "yolo", false),
        Err(StoreError::InvalidVision(_))
    ));
    assert!(matches!(
        store.set_focus_pin("repo-1", "src/lib.rs", "unknown", true),
        Err(StoreError::InvalidVision(_))
    ));
    assert!(matches!(
        store.delete_chat_message("repo-1", 999),
        Err(StoreError::NotFound(_))
    ));

    // Append 3 messages, delete NON-latest (m1) -> revision MUST change
    let m1 = store
        .append_chat_message(
            "repo-1",
            NewChatMessage {
                role: "user".into(),
                posture: "plan".into(),
                content: "First".into(),
                step_id: None,
                metadata_json: "{}".into(),
            },
        )
        .unwrap();
    let _m2 = store
        .append_chat_message(
            "repo-1",
            NewChatMessage {
                role: "assistant".into(),
                posture: "plan".into(),
                content: "Second".into(),
                step_id: None,
                metadata_json: "{}".into(),
            },
        )
        .unwrap();
    let rev_before_cut = store.state_revision("repo-1").unwrap();
    store.delete_chat_message("repo-1", m1.id).unwrap();
    let rev_after_cut = store.state_revision("repo-1").unwrap();
    assert_ne!(rev_before_cut, rev_after_cut);
    assert_eq!(store.list_chat_messages("repo-1").unwrap().len(), 1);

    // Pin swap changes revision deterministically
    store
        .set_focus_pin("repo-1", "src/a.rs", "file", true)
        .unwrap();
    let rev_pin_a = store.state_revision("repo-1").unwrap();
    store
        .set_focus_pin("repo-1", "src/a.rs", "file", false)
        .unwrap();
    store
        .set_focus_pin("repo-1", "src/b.rs", "file", true)
        .unwrap();
    let rev_pin_b = store.state_revision("repo-1").unwrap();
    assert_ne!(rev_pin_a, rev_pin_b);

    // Running + human_feedback re-run transition allowed when runner_pid is None
    let step = store
        .create_step(
            "repo-1",
            NewStep {
                id: None,
                title: "S1".into(),
                intent: "Work".into(),
                allowed_files: vec!["src/b.rs".into()],
                forbidden_files: vec![],
                acceptance_criteria: vec![],
                verify_cmd: None,
                token_budget: 0,
            },
        )
        .unwrap();
    store.approve_step_plan(&step.id).unwrap();
    store
        .start_step(
            "repo-1",
            &step.id,
            ExecutionMode::Worktree,
            Some("ultron/s1"),
            Some(".ultron/worktrees/s1"),
            None,
        )
        .unwrap();
    let verdict = GateVerdict {
        passed: true,
        blocking_reasons: vec![],
        warnings: vec![],
        touched_files: vec![PosixPath::new("src/b.rs")],
        verify_exit_code: Some(0),
        verify_output_tail: String::new(),
        remediation_advice: String::new(),
    };
    store.mark_step_gated(&step.id, &verdict).unwrap();
    store
        .request_step_changes("repo-1", &step.id, "Flatten wrapper")
        .unwrap();
    let rerun = store
        .start_step(
            "repo-1",
            &step.id,
            ExecutionMode::Worktree,
            Some("ultron/s1"),
            Some(".ultron/worktrees/s1"),
            None,
        )
        .unwrap();
    assert_eq!(rerun.status, StepStatus::Running);
    assert_eq!(rerun.human_feedback.as_deref(), Some("Flatten wrapper"));
}

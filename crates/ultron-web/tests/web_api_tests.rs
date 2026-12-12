use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use reqwest::StatusCode;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use ultron_core::{PlanStep, StepStatus, VisionDoc};
use ultron_mcp::repo_id_for_root;
use ultron_store::{SqliteStore, TelemetrySummary};
use ultron_web::assets::FrontendAssets;
use ultron_web::{create_router, WebAppState};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct TempRepo {
    path: PathBuf,
}

impl TempRepo {
    fn new(prefix: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ultron-web-test-{prefix}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn git(repo: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .expect("git command should execute");
    assert!(
        out.status.success(),
        "git {:?} failed:\nstdout: {}\nstderr: {}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn init_rust_git_repo(repo: &Path) {
    git(repo, &["init"]);
    git(repo, &["config", "user.name", "Ultron Web Test"]);
    git(repo, &["config", "user.email", "ultron-web@example.com"]);

    fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"web_sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(repo.join(".gitignore"), "/target\n.ultron/\n").unwrap();
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(
        repo.join("src/lib.rs"),
        "pub fn greet() -> i32 {\n    42\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn test_greet() {\n        assert_eq!(super::greet(), 42);\n    }\n}\n",
    )
    .unwrap();

    git(repo, &["add", "Cargo.toml", ".gitignore", "src/lib.rs"]);
    git(repo, &["commit", "-m", "initial commit"]);
}

fn write_starter_vision(repo: &Path) {
    fs::create_dir_all(repo.join(".ultron")).unwrap();
    let md = "# Product Vision\n\n## Vision\nKeep web sample clean and bounded.\n\n## Goals\n- Ship tested helpers\n\n## Non-Goals\n- Touch unrelated files\n\n## Key Decisions\n- Strict worktree isolation\n\n## Structural Rules\n- protected: Cargo.toml\n";
    fs::write(repo.join(".ultron/vision.md"), md).unwrap();
}

async fn spawn_test_server(repo: &Path) -> (String, tokio::task::JoinHandle<()>) {
    let state = Arc::new(WebAppState::open_repo(repo.to_path_buf()).unwrap());
    let router = create_router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (format!("http://{addr}"), handle)
}

#[tokio::test]
async fn test_web_vision_lock_and_stale_409_conflict() {
    let temp = TempRepo::new("vision");
    let repo = temp.path();
    init_rust_git_repo(repo);
    write_starter_vision(repo);

    let (base, server) = spawn_test_server(repo).await;
    let client = reqwest::Client::new();

    // 1. GET /api/v1/vision returns real VisionDoc synced from .ultron/vision.md + DB
    let resp = client
        .get(format!("{base}/api/v1/vision"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let initial: VisionDoc = resp.json().await.unwrap();
    assert_eq!(initial.summary, "Keep web sample clean and bounded.");
    assert!(!initial.locked);
    assert!(!initial.dirty);
    assert!(!initial.content_hash.is_empty());

    // 2. PUT /api/v1/vision with stale expected_hash returns 409 Conflict
    let stale_resp = client
        .put(format!("{base}/api/v1/vision"))
        .json(&json!({
            "summary": "Attempt overwrite with stale hash",
            "goals": ["Ship tested helpers"],
            "non_goals": [],
            "decisions": [],
            "rules": [],
            "locked": false,
            "expected_hash": "0000stale0000"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(stale_resp.status(), StatusCode::CONFLICT);

    // 3. PUT /api/v1/vision with current hash updates .ultron/vision.md + DB (200 OK)
    let update_resp = client
        .put(format!("{base}/api/v1/vision"))
        .json(&json!({
            "summary": "Updated vision summary from Control Room.",
            "goals": ["Ship tested helpers", "Verify diffs"],
            "non_goals": ["No fake state"],
            "decisions": ["Use SQLite WAL"],
            "rules": [{ "ProtectedPath": "Cargo.toml" }],
            "locked": false,
            "expected_hash": initial.content_hash
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(update_resp.status(), StatusCode::OK);
    let updated: VisionDoc = update_resp.json().await.unwrap();
    assert_eq!(updated.summary, "Updated vision summary from Control Room.");
    assert_ne!(updated.content_hash, initial.content_hash);

    let disk_md = fs::read_to_string(repo.join(".ultron/vision.md")).unwrap();
    assert!(disk_md.contains("Updated vision summary from Control Room."));

    // 4. POST /api/v1/vision/lock locks it cleanly
    let lock_resp = client
        .post(format!("{base}/api/v1/vision/lock"))
        .send()
        .await
        .unwrap();
    assert_eq!(lock_resp.status(), StatusCode::OK);
    let locked_doc: VisionDoc = lock_resp.json().await.unwrap();
    assert!(locked_doc.locked);
    assert!(!locked_doc.dirty);

    let get_again: VisionDoc = client
        .get(format!("{base}/api/v1/vision"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(get_again.locked);
    assert_eq!(get_again.content_hash, locked_doc.content_hash);

    server.abort();
}

#[tokio::test]
async fn test_web_steps_real_diff_gate_merge_and_zero_fake_state() {
    let temp = TempRepo::new("steps");
    let repo = temp.path();
    init_rust_git_repo(repo);
    write_starter_vision(repo);

    // Configure an opted-in custom_mock runner in .ultron/config.toml
    let config_toml = if cfg!(windows) {
        r#"[runners.custom_mock]
command = "powershell"
args = ["-NoProfile", "-Command", "Add-Content -Path 'src/lib.rs' -Value 'pub fn added_via_web() -> i32 { 7 }'"]
allow_auto_edit = true
"#
    } else {
        r#"[runners.custom_mock]
command = "sh"
args = ["-c", "printf '\npub fn added_via_web() -> i32 { 7 }\n' >> src/lib.rs"]
allow_auto_edit = true
"#
    };
    fs::write(repo.join(".ultron/config.toml"), config_toml).unwrap();

    let (base, server) = spawn_test_server(repo).await;
    let client = reqwest::Client::new();

    // 1. Fresh repo -> GET /api/v1/steps returns [] (zero fake missions!)
    let steps_resp = client
        .get(format!("{base}/api/v1/steps"))
        .send()
        .await
        .unwrap();
    assert_eq!(steps_resp.status(), StatusCode::OK);
    let empty_steps: Vec<PlanStep> = steps_resp.json().await.unwrap();
    assert!(
        empty_steps.is_empty(),
        "expected zero fake steps on fresh repo, got: {empty_steps:?}"
    );

    // Verify SPA static fallback serves index.html, style.css, app.js
    let spa_html = client.get(format!("{base}/")).send().await.unwrap();
    assert_eq!(spa_html.status(), StatusCode::OK);
    assert!(spa_html.text().await.unwrap().contains("Ultron"));
    assert_eq!(
        client
            .get(format!("{base}/style.css"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .get(format!("{base}/app.js"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );

    // 2. Create step via POST /api/v1/steps, approve via POST /api/v1/steps/:id/approve-plan
    let ok_verify = if cfg!(windows) {
        "cmd /C echo verify-ok"
    } else {
        "echo verify-ok"
    };
    let create_resp = client
        .post(format!("{base}/api/v1/steps"))
        .json(&json!({
            "title": "Add web helper",
            "intent": "Append added_via_web() in src/lib.rs",
            "allowed_files": ["src/lib.rs"],
            "forbidden_files": [],
            "acceptance_criteria": ["verify command passes"],
            "verify_cmd": ok_verify,
            "token_budget": 1200
        }))
        .send()
        .await
        .unwrap();
    assert!(create_resp.status().is_success());
    let created: PlanStep = create_resp.json().await.unwrap();
    assert_eq!(created.id, "step-1");
    assert_eq!(created.status, StepStatus::Draft);

    let approve_resp = client
        .post(format!("{base}/api/v1/steps/step-1/approve-plan"))
        .send()
        .await
        .unwrap();
    assert_eq!(approve_resp.status(), StatusCode::OK);
    let approved: PlanStep = approve_resp.json().await.unwrap();
    assert_eq!(approved.status, StepStatus::Approved);

    // Fail-closed: running a step while vision is unlocked returns 409 Conflict
    let unlocked_run = client
        .post(format!("{base}/api/v1/steps/step-1/run"))
        .json(&json!({ "runner": "packet" }))
        .send()
        .await
        .unwrap();
    assert_eq!(unlocked_run.status(), StatusCode::CONFLICT);

    // Lock vision before running steps
    let lock_resp = client
        .post(format!("{base}/api/v1/vision/lock"))
        .send()
        .await
        .unwrap();
    assert_eq!(lock_resp.status(), StatusCode::OK);

    // 3. POST /api/v1/steps/:id/run with {"runner": "claude"} (allow_auto_edit = false) rejects with 400 Bad Request
    let claude_reject = client
        .post(format!("{base}/api/v1/steps/step-1/run"))
        .json(&json!({ "runner": "claude" }))
        .send()
        .await
        .unwrap();
    assert_eq!(claude_reject.status(), StatusCode::BAD_REQUEST);

    // 4. POST /api/v1/steps/:id/run with {"runner": "packet"} compiles context & logs telemetry
    let packet_resp = client
        .post(format!("{base}/api/v1/steps/step-1/run"))
        .json(&json!({ "runner": "packet" }))
        .send()
        .await
        .unwrap();
    assert_eq!(packet_resp.status(), StatusCode::OK);
    let packet_json: Value = packet_resp.json().await.unwrap();
    assert_eq!(packet_json["runner"], "packet");
    assert!(
        packet_json["rendered"]
            .as_str()
            .unwrap_or("")
            .contains("Add web helper")
            || packet_json["rendered"]
                .as_str()
                .unwrap_or("")
                .contains("step-1")
    );

    let telemetry: TelemetrySummary = client
        .get(format!("{base}/api/v1/telemetry"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(telemetry.total_events >= 1);
    assert!(telemetry.total_packet_tokens > 0);
    assert!(telemetry.total_baseline_tokens > 0);

    // 5. Run opted-in custom_mock runner in worktree -> fetch diff -> gate -> merge
    let custom_resp = client
        .post(format!("{base}/api/v1/steps/step-1/run"))
        .json(&json!({ "runner": "custom_mock" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        custom_resp.status(),
        StatusCode::OK,
        "custom_mock run failed: {:?}",
        custom_resp.text().await
    );

    let diff_resp = client
        .get(format!("{base}/api/v1/steps/step-1/diff"))
        .send()
        .await
        .unwrap();
    assert_eq!(diff_resp.status(), StatusCode::OK);
    let diff_json: Value = diff_resp.json().await.unwrap();
    let diff_text = diff_json["diff"].as_str().unwrap_or("");
    assert!(
        diff_text.contains("added_via_web"),
        "expected real worktree diff to contain added_via_web, got:\n{diff_text}"
    );

    let gate_resp = client
        .post(format!("{base}/api/v1/steps/step-1/gate"))
        .json(&json!({ "run_verify_cmd": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(gate_resp.status(), StatusCode::OK);
    let gate_json: Value = gate_resp.json().await.unwrap();
    assert_eq!(
        gate_json["verdict"]["passed"], true,
        "gate verdict failed: {gate_json}"
    );

    let merge_resp = client
        .post(format!("{base}/api/v1/steps/step-1/merge"))
        .send()
        .await
        .unwrap();
    assert_eq!(merge_resp.status(), StatusCode::OK);
    let merged_step: PlanStep = merge_resp.json().await.unwrap();
    assert_eq!(merged_step.status, StepStatus::Merged);

    let main_lib = fs::read_to_string(repo.join("src/lib.rs")).unwrap();
    assert!(main_lib.contains("added_via_web"));

    // 6. Separate step: test rollback & abort
    let create_s2: PlanStep = client
        .post(format!("{base}/api/v1/steps"))
        .json(&json!({
            "title": "Rollback and abort test",
            "intent": "Exercise abort and rollback endpoints",
            "allowed_files": ["src/lib.rs"],
            "verify_cmd": ok_verify
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(create_s2.id, "step-2");

    client
        .post(format!("{base}/api/v1/steps/step-2/approve-plan"))
        .send()
        .await
        .unwrap();

    // Simulate stuck running step in DB to verify POST /api/v1/steps/step-2/abort
    {
        let store = SqliteStore::open(repo.join(".ultron/harness.db")).unwrap();
        let rid = repo_id_for_root(repo);
        store
            .start_step(
                &rid,
                "step-2",
                ultron_core::ExecutionMode::Direct,
                None,
                None,
                Some(999_999),
            )
            .unwrap();
    }

    let abort_resp = client
        .post(format!("{base}/api/v1/steps/step-2/abort"))
        .send()
        .await
        .unwrap();
    assert_eq!(abort_resp.status(), StatusCode::OK);
    let aborted: PlanStep = abort_resp.json().await.unwrap();
    assert_eq!(aborted.status, StepStatus::Approved);

    // Run step-2 in worktree, then roll back instead of merging
    let run_s2 = client
        .post(format!("{base}/api/v1/steps/step-2/run"))
        .json(&json!({ "runner": "custom_mock" }))
        .send()
        .await
        .unwrap();
    assert_eq!(run_s2.status(), StatusCode::OK);

    let rollback_resp = client
        .post(format!("{base}/api/v1/steps/step-2/rollback"))
        .send()
        .await
        .unwrap();
    assert_eq!(rollback_resp.status(), StatusCode::OK);
    let rolled: PlanStep = rollback_resp.json().await.unwrap();
    assert_eq!(rolled.status, StepStatus::RolledBack);
    assert!(!repo.join(".ultron/worktrees/step-2").exists());

    server.abort();
}

#[tokio::test]
async fn test_web_codebase_overview_and_propose_plan_flow() {
    let temp = TempRepo::new("codebase-propose");
    let repo = temp.path();
    init_rust_git_repo(repo);
    fs::write(
        repo.join("src/main.rs"),
        "use crate::lib;\nfn main() {\n    let _ = lib::greet();\n}\n",
    )
    .unwrap();
    git(repo, &["add", "src/main.rs"]);
    git(repo, &["commit", "-m", "add caller"]);

    let (base, server) = spawn_test_server(repo).await;
    let client = reqwest::Client::new();

    // Auto-starter vision should already exist on fresh repo
    let cb_resp = client
        .get(format!("{base}/api/v1/codebase"))
        .send()
        .await
        .unwrap();
    assert_eq!(cb_resp.status(), StatusCode::OK);
    let cb: Value = cb_resp.json().await.unwrap();
    assert_eq!(cb["total_files"].as_u64(), Some(2));
    let lib_card = cb["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "src/lib.rs")
        .expect("missing src/lib.rs card");
    assert_eq!(lib_card["caller_count"].as_u64(), Some(1));

    // Propose plan from plain-English goal -> persists Draft step(s) with token_budget == 0
    let propose_resp = client
        .post(format!("{base}/api/v1/plan/propose"))
        .json(&json!({ "goal": "update greet in lib" }))
        .send()
        .await
        .unwrap();
    assert_eq!(propose_resp.status(), StatusCode::CREATED);
    let proposed: Value = propose_resp.json().await.unwrap();
    let created_steps = proposed["steps"].as_array().unwrap();
    assert!(!created_steps.is_empty());
    assert_eq!(created_steps[0]["status"], "Draft");
    assert_eq!(created_steps[0]["token_budget"].as_u64(), Some(0));
    assert!(created_steps[0]["allowed_files"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f == "src/lib.rs"));

    server.abort();
}

#[tokio::test]
async fn test_web_protect_file_toggle_preserves_lock_and_draft_step_crud() {
    let temp = TempRepo::new("protect-crud");
    let repo = temp.path();
    init_rust_git_repo(repo);
    write_starter_vision(repo);

    let (base, server) = spawn_test_server(repo).await;
    let client = reqwest::Client::new();

    // Lock vision first
    let locked: VisionDoc = client
        .post(format!("{base}/api/v1/vision/lock"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(locked.locked && !locked.dirty);

    // 1-click protect src/lib.rs while locked -> preserves locked == true && dirty == false
    let protect_resp = client
        .post(format!("{base}/api/v1/rules/protect"))
        .json(&json!({ "path": "src/lib.rs", "protected": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(protect_resp.status(), StatusCode::OK);
    let protected_doc: VisionDoc = protect_resp.json().await.unwrap();
    assert!(protected_doc.locked);
    assert!(!protected_doc.dirty);

    let cb: Value = client
        .get(format!("{base}/api/v1/codebase"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let lib_card = cb["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "src/lib.rs")
        .unwrap();
    assert_eq!(lib_card["is_protected"], true);

    // Create Draft step -> edit via PUT -> delete via DELETE
    let draft: PlanStep = client
        .post(format!("{base}/api/v1/steps"))
        .json(&json!({
            "title": "Initial title",
            "intent": "Initial intent",
            "allowed_files": ["src/lib.rs"]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(draft.token_budget, 0);

    let edit_resp = client
        .put(format!("{base}/api/v1/steps/{}", draft.id))
        .json(&json!({
            "title": "Edited draft title",
            "intent": "Edited intent",
            "allowed_files": ["src/main.rs"],
            "forbidden_files": ["src/lib.rs"],
            "verify_cmd": "cargo check"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(edit_resp.status(), StatusCode::OK);
    let edited: PlanStep = edit_resp.json().await.unwrap();
    assert_eq!(edited.title, "Edited draft title");
    assert_eq!(edited.allowed_files, vec!["src/main.rs"]);

    let del_resp = client
        .delete(format!("{base}/api/v1/steps/{}", draft.id))
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);

    // Non-Draft step (Approved) must reject PUT and DELETE with 409 Conflict
    let step2: PlanStep = client
        .post(format!("{base}/api/v1/steps"))
        .json(&json!({
            "title": "Locked step",
            "allowed_files": ["src/lib.rs"]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        client
            .post(format!("{base}/api/v1/steps/{}/approve-plan", step2.id))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );

    let conflict_put = client
        .put(format!("{base}/api/v1/steps/{}", step2.id))
        .json(&json!({
            "title": "Cannot edit approved",
            "allowed_files": ["src/lib.rs"]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict_put.status(), StatusCode::CONFLICT);

    let conflict_del = client
        .delete(format!("{base}/api/v1/steps/{}", step2.id))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict_del.status(), StatusCode::CONFLICT);

    server.abort();
}

#[tokio::test]
async fn test_web_diff_includes_plain_change_summary_and_hook_connect_endpoints() {
    let temp = TempRepo::new("diff-integrations");
    let repo = temp.path();
    init_rust_git_repo(repo);
    write_starter_vision(repo);

    let config_toml = if cfg!(windows) {
        r#"[runners.custom_mock]
command = "powershell"
args = ["-NoProfile", "-Command", "Add-Content -Path 'src/lib.rs' -Value 'pub fn plain_summary_fn() -> i32 { 9 }'"]
allow_auto_edit = true
"#
    } else {
        r#"[runners.custom_mock]
command = "sh"
args = ["-c", "printf '\npub fn plain_summary_fn() -> i32 { 9 }\n' >> src/lib.rs"]
allow_auto_edit = true
"#
    };
    fs::write(repo.join(".ultron/config.toml"), config_toml).unwrap();

    let (base, server) = spawn_test_server(repo).await;
    let client = reqwest::Client::new();

    client
        .post(format!("{base}/api/v1/vision/lock"))
        .send()
        .await
        .unwrap();

    let ok_verify = if cfg!(windows) {
        "cmd /C echo ok"
    } else {
        "echo ok"
    };
    let step: PlanStep = client
        .post(format!("{base}/api/v1/steps"))
        .json(&json!({
            "title": "Add helper fn",
            "allowed_files": ["src/lib.rs"],
            "verify_cmd": ok_verify
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    client
        .post(format!("{base}/api/v1/steps/{}/approve-plan", step.id))
        .send()
        .await
        .unwrap();
    let run_resp = client
        .post(format!("{base}/api/v1/steps/{}/run", step.id))
        .json(&json!({ "runner": "custom_mock" }))
        .send()
        .await
        .unwrap();
    assert_eq!(run_resp.status(), StatusCode::OK);

    let diff_json: Value = client
        .get(format!("{base}/api/v1/steps/{}/diff", step.id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let summaries = diff_json["change_summary"].as_array().unwrap();
    assert_eq!(summaries.len(), 1);
    assert!(summaries[0]["added_symbols"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s == "plain_summary_fn"));
    let checks = diff_json["plain_checks"].as_array().unwrap();
    assert_eq!(checks.len(), 4);
    assert!(checks.iter().all(|c| c["passed"] == true));
    assert!(!diff_json["agent_prompt"].as_str().unwrap_or("").is_empty());

    // Integrations, git pre-commit hook toggle, and repo-local MCP connect
    let int_before: Value = client
        .get(format!("{base}/api/v1/integrations"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(int_before["hook_status"], "not_installed");
    assert!(!int_before["starter_prompt"]
        .as_str()
        .unwrap_or("")
        .is_empty());

    let hook_on: Value = client
        .post(format!("{base}/api/v1/hook"))
        .json(&json!({ "enabled": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hook_on["hook_status"], "installed");

    let connect_cursor = client
        .post(format!("{base}/api/v1/connect"))
        .json(&json!({ "client": "cursor", "global": false, "sync_instructions": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(connect_cursor.status(), StatusCode::OK);
    assert!(repo.join(".cursor/mcp.json").is_file());
    assert!(repo.join(".ultron/HARNESS_INSTRUCTIONS.md").is_file());

    let hook_off: Value = client
        .post(format!("{base}/api/v1/hook"))
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hook_off["hook_status"], "not_installed");

    server.abort();
}

#[test]
fn test_embedded_spa_lean_zero_jargon_and_zero_game_assets() {
    let files = ["index.html", "style.css", "app.js"];
    let mut total_lines = 0usize;

    for name in files {
        let asset = FrontendAssets::get(name)
            .unwrap_or_else(|| panic!("missing embedded SPA asset: {name}"));
        let content = std::str::from_utf8(asset.data.as_ref())
            .unwrap_or_else(|_| panic!("asset {name} is not valid UTF-8"));
        let lines = content.lines().count();
        assert!(lines > 1, "asset {name} should not be an empty stub");
        total_lines += lines;

        let lower = content.to_ascii_lowercase();
        for forbidden in ["simulator", "audio.js", "questline", "playtest"] {
            assert!(
                !lower.contains(forbidden),
                "asset {name} contains forbidden legacy token '{forbidden}'"
            );
        }
        for jargon in [
            "worktree diff",
            "guardrail gate",
            "neighborhood baseline",
            "token budget",
            "surgical packet",
        ] {
            assert!(
                !lower.contains(jargon),
                "asset {name} contains internal jargon '{jargon}'"
            );
        }
        if name == "index.html" {
            for tab in ["Understand", "Plan", "Review", "Rules"] {
                assert!(
                    content.contains(tab),
                    "index.html must expose human tab '{tab}'"
                );
            }
        }
    }

    assert!(
        total_lines < 1200,
        "embedded SPA total line count ({total_lines}) must be strictly < 1200"
    );
}

#[tokio::test]
async fn test_web_revision_feedback_and_honest_direct_mode_accept_discard() {
    let temp = TempRepo::new("direct-feedback");
    let repo = temp.path();
    init_rust_git_repo(repo);
    write_starter_vision(repo);

    let (base, server) = spawn_test_server(repo).await;
    let client = reqwest::Client::new();

    // Lock vision
    let lock_resp = client
        .post(format!("{base}/api/v1/vision/lock"))
        .send()
        .await
        .unwrap();
    assert_eq!(lock_resp.status(), StatusCode::OK);

    let rev_before: Value = client
        .get(format!("{base}/api/v1/revision"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    // Create & approve a step
    let created: PlanStep = client
        .post(format!("{base}/api/v1/steps"))
        .json(&json!({
            "id": "step-direct",
            "title": "Update greet directly",
            "intent": "Return 99 from greet()",
            "allowed_files": ["src/lib.rs"],
            "verify_cmd": ""
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    client
        .post(format!("{base}/api/v1/steps/{}/approve-plan", created.id))
        .send()
        .await
        .unwrap();

    let rev_after: Value = client
        .get(format!("{base}/api/v1/revision"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_ne!(rev_before["revision"], rev_after["revision"]);

    // Simulate MCP Direct-mode claim + edit + gate
    {
        let store = SqliteStore::open(repo.join(".ultron/harness.db")).unwrap();
        let rid = repo_id_for_root(repo);
        store
            .start_step(
                &rid,
                &created.id,
                ultron_core::ExecutionMode::Direct,
                None,
                None,
                None,
            )
            .unwrap();
    }
    fs::write(
        repo.join("src/lib.rs"),
        "pub fn greet() -> i32 {\n    99\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn test_greet() {\n        assert_eq!(super::greet(), 99);\n    }\n}\n",
    )
    .unwrap();
    // Unrelated untracked user file that must NEVER be touched by direct-mode rollback/merge
    fs::write(repo.join("NOTES.txt"), "user personal notes\n").unwrap();

    let gate_resp = client
        .post(format!("{base}/api/v1/steps/{}/gate", created.id))
        .json(&json!({ "run_verify_cmd": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(gate_resp.status(), StatusCode::OK);

    // Human requests changes via feedback endpoint
    let fb_resp = client
        .post(format!("{base}/api/v1/steps/{}/feedback", created.id))
        .json(&json!({ "feedback": "Keep return value at 42 instead" }))
        .send()
        .await
        .unwrap();
    assert_eq!(fb_resp.status(), StatusCode::OK);
    let fb_step: PlanStep = fb_resp.json().await.unwrap();
    assert_eq!(fb_step.status, StepStatus::Running);
    assert_eq!(
        fb_step.human_feedback.as_deref(),
        Some("Keep return value at 42 instead")
    );

    // Direct-mode Discard honestly reverts src/lib.rs back to HEAD without touching NOTES.txt
    let rb_resp = client
        .post(format!("{base}/api/v1/steps/{}/rollback", created.id))
        .send()
        .await
        .unwrap();
    assert_eq!(rb_resp.status(), StatusCode::OK);
    let restored = fs::read_to_string(repo.join("src/lib.rs")).unwrap();
    assert!(restored.contains("42"));
    assert!(!restored.contains("99"));
    assert_eq!(
        fs::read_to_string(repo.join("NOTES.txt")).unwrap(),
        "user personal notes\n"
    );

    server.abort();
}

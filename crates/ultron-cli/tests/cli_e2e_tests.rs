use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use ultron_core::{ExecutionMode, StepStatus};
use ultron_mcp::repo_id_for_root;
use ultron_store::SqliteStore;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct TempRepo {
    path: PathBuf,
}

impl TempRepo {
    fn new(prefix: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ultron-cli-e2e-{prefix}-{}-{id}",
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

fn git(repo: &Path, args: &[&str]) -> String {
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
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn ultron(repo: &Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ultron"));
    cmd.current_dir(repo).args(args);
    #[cfg(all(windows, target_env = "gnu"))]
    {
        cmd.env("CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER", "rust-lld");
    }
    cmd.output().expect("ultron binary should execute")
}

fn combined_output(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn init_rust_git_repo(repo: &Path) {
    git(repo, &["init"]);
    git(repo, &["config", "user.name", "Ultron E2E"]);
    git(repo, &["config", "user.email", "ultron-e2e@example.com"]);

    fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"sample_app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(repo.join(".gitignore"), "/target\n").unwrap();
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(
        repo.join("src/lib.rs"),
        "pub fn hello() -> i32 {\n    1\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn test_hello() {\n        assert_eq!(super::hello(), 1);\n    }\n}\n",
    )
    .unwrap();

    git(repo, &["add", "Cargo.toml", ".gitignore", "src/lib.rs"]);
    git(repo, &["commit", "-m", "initial commit"]);
}

#[test]
fn test_full_harness_cli_lifecycle_e2e() {
    let temp = TempRepo::new("lifecycle");
    let repo = temp.path();
    init_rust_git_repo(repo);

    // 1. ultron init creates .ultron/harness.db and .ultron/vision.md, detects verify_cmd
    let init_out = ultron(repo, &["init"]);
    assert!(
        init_out.status.success(),
        "ultron init failed:\n{}",
        combined_output(&init_out)
    );
    assert!(repo.join(".ultron/harness.db").is_file());
    assert!(repo.join(".ultron/vision.md").is_file());
    let init_text = combined_output(&init_out);
    assert!(
        init_text.contains("cargo test"),
        "expected detected verify_cmd in init output:\n{init_text}"
    );

    // 2. ultron plan add creates draft step-1; ultron run fails loudly while vision unlocked & step draft
    let plan_add = ultron(
        repo,
        &[
            "plan",
            "add",
            "--title",
            "Add helper",
            "--intent",
            "add add() fn",
            "--allow",
            "src/lib.rs",
        ],
    );
    assert!(
        plan_add.status.success(),
        "plan add failed:\n{}",
        combined_output(&plan_add)
    );
    assert!(combined_output(&plan_add).contains("step-1"));

    let fail_run = ultron(repo, &["run", "step-1", "--runner", "packet"]);
    assert!(
        !fail_run.status.success(),
        "expected ultron run to fail when vision is unlocked / step is draft:\n{}",
        combined_output(&fail_run)
    );

    // 3. ultron vision lock + ultron plan approve step-1
    let lock_out = ultron(repo, &["vision", "lock"]);
    assert!(
        lock_out.status.success(),
        "vision lock failed:\n{}",
        combined_output(&lock_out)
    );

    let approve_plan = ultron(repo, &["plan", "approve", "step-1"]);
    assert!(
        approve_plan.status.success(),
        "plan approve failed:\n{}",
        combined_output(&approve_plan)
    );

    // 4. ultron context step-1 --format markdown --budget 1200
    let ctx_out = ultron(
        repo,
        &[
            "context", "step-1", "--format", "markdown", "--budget", "1200",
        ],
    );
    assert!(
        ctx_out.status.success(),
        "ultron context failed:\n{}",
        combined_output(&ctx_out)
    );
    let ctx_stdout = String::from_utf8_lossy(&ctx_out.stdout);
    assert!(
        ctx_stdout.contains("## Vision"),
        "expected Vision section in context packet:\n{ctx_stdout}"
    );
    assert!(
        ctx_stdout.contains("hello"),
        "expected target signature in context packet:\n{ctx_stdout}"
    );
    assert!(
        ctx_stdout.contains("baseline") && ctx_stdout.contains("tokens"),
        "expected neighborhood compression stats in context output:\n{ctx_stdout}"
    );

    // 5. Configure custom_mock runner in .ultron/config.toml and run step-1
    let config_toml = if cfg!(windows) {
        r#"[runners.custom_mock]
command = "powershell"
args = ["-NoProfile", "-Command", "Add-Content -Path 'src/lib.rs' -Value 'pub fn add(a: i32, b: i32) -> i32 { a + b }'"]
allow_auto_edit = true
"#
    } else {
        r#"[runners.custom_mock]
command = "sh"
args = ["-c", "printf '\npub fn add(a: i32, b: i32) -> i32 { a + b }\n' >> src/lib.rs"]
allow_auto_edit = true
"#
    };
    fs::write(repo.join(".ultron/config.toml"), config_toml).unwrap();

    let run_out = ultron(
        repo,
        &["run", "step-1", "--runner", "custom_mock", "--auto-edit"],
    );
    assert!(
        run_out.status.success(),
        "ultron run custom_mock failed:\n{}",
        combined_output(&run_out)
    );

    let store = SqliteStore::open(repo.join(".ultron/harness.db")).unwrap();
    let step = store.get_step("step-1").unwrap().unwrap();
    assert_eq!(step.status, StepStatus::Gated);
    assert!(
        step.last_gate.as_ref().is_some_and(|g| g.passed),
        "expected step-1 gate verdict passed = true, got: {:?}",
        step.last_gate
    );

    // 6. ultron status reports locked vision, active gated step, and compression telemetry
    let status_out = ultron(repo, &["status"]);
    assert!(
        status_out.status.success(),
        "ultron status failed:\n{}",
        combined_output(&status_out)
    );
    let status_text = String::from_utf8_lossy(&status_out.stdout);
    let status_lower = status_text.to_ascii_lowercase();
    assert!(
        status_lower.contains("locked"),
        "expected locked vision in status:\n{status_text}"
    );
    assert!(
        status_text.contains("step-1") && status_lower.contains("gated"),
        "expected active gated step-1 in status:\n{status_text}"
    );
    assert!(
        status_lower.contains("compression") || status_lower.contains("baseline"),
        "expected compression telemetry in status:\n{status_text}"
    );

    // 7. ultron approve step-1 atomically merges to main branch and cleans up worktree
    let merge_out = ultron(repo, &["approve", "step-1"]);
    assert!(
        merge_out.status.success(),
        "ultron approve step-1 failed:\n{}",
        combined_output(&merge_out)
    );

    let merged_lib = fs::read_to_string(repo.join("src/lib.rs")).unwrap();
    assert!(
        merged_lib.contains("pub fn add(a: i32, b: i32) -> i32"),
        "expected add() merged into main src/lib.rs:\n{merged_lib}"
    );
    assert!(
        !repo.join(".ultron/worktrees/step-1").exists(),
        "expected worktree to be cleaned up after approve"
    );
    let merged_step = store.get_step("step-1").unwrap().unwrap();
    assert_eq!(merged_step.status, StepStatus::Merged);
}

#[test]
fn test_cli_staged_gate_blocks_out_of_scope_commit_and_abort_recovers_stuck_step() {
    let temp = TempRepo::new("gate-and-abort");
    let repo = temp.path();
    init_rust_git_repo(repo);

    assert!(ultron(repo, &["init"]).status.success());
    assert!(ultron(repo, &["vision", "lock"]).status.success());
    assert!(ultron(
        repo,
        &[
            "plan",
            "add",
            "--title",
            "Scoped edit",
            "--intent",
            "edit src/lib.rs only",
            "--allow",
            "src/lib.rs",
        ]
    )
    .status
    .success());
    assert!(ultron(repo, &["plan", "approve", "step-1"])
        .status
        .success());

    // 1. Stage an out-of-scope file src/other.rs -> ultron gate --staged exits 1 with blocking message
    fs::write(repo.join("src/other.rs"), "pub fn other() -> i32 { 2 }\n").unwrap();
    git(repo, &["add", "src/other.rs"]);

    let gate_out = ultron(repo, &["gate", "--staged"]);
    assert_eq!(
        gate_out.status.code(),
        Some(1),
        "expected exit code 1 from gate --staged:\n{}",
        combined_output(&gate_out)
    );
    let gate_text = combined_output(&gate_out);
    assert!(
        gate_text.contains("src/other.rs") && gate_text.contains("allowed_files"),
        "expected actionable blocking message naming src/other.rs and allowed_files:\n{gate_text}"
    );

    // Clean up staged file
    git(repo, &["reset", "HEAD", "src/other.rs"]);
    let _ = fs::remove_file(repo.join("src/other.rs"));

    // 2. Simulate stuck running step with dead PID -> status flags it, abort recovers back to approved
    let repo_id = repo_id_for_root(repo);
    let store = SqliteStore::open(repo.join(".ultron/harness.db")).unwrap();
    store
        .start_step(
            &repo_id,
            "step-1",
            ExecutionMode::Worktree,
            Some("ultron/step-1"),
            None,
            Some(999_999),
        )
        .unwrap();

    let status_out = ultron(repo, &["status"]);
    assert!(
        status_out.status.success(),
        "ultron status failed:\n{}",
        combined_output(&status_out)
    );
    let status_text = combined_output(&status_out);
    assert!(
        status_text.contains("step-1") && status_text.contains("ultron abort"),
        "expected status to flag stuck running step with abort recovery hint:\n{status_text}"
    );

    let abort_out = ultron(repo, &["abort"]);
    assert!(
        abort_out.status.success(),
        "ultron abort failed:\n{}",
        combined_output(&abort_out)
    );

    let recovered = store.get_step("step-1").unwrap().unwrap();
    assert_eq!(recovered.status, StepStatus::Approved);
    assert_eq!(recovered.runner_pid, None);
}

#[test]
fn test_cli_run_api_runner_end_to_end() {
    let temp = TempRepo::new("api-runner-e2e");
    let repo = temp.path();
    init_rust_git_repo(repo);

    assert!(ultron(repo, &["init"]).status.success());
    assert!(ultron(repo, &["vision", "lock"]).status.success());
    assert!(ultron(
        repo,
        &[
            "plan",
            "add",
            "--title",
            "Update hello",
            "--intent",
            "return 2 from hello()",
            "--allow",
            "src/lib.rs",
            "--verify",
            "cargo check",
        ]
    )
    .status
    .success());
    assert!(ultron(repo, &["plan", "approve", "step-1"])
        .status
        .success());

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 8192];
        let _ = stream.read(&mut buf);

        let diff = "```diff\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,3 +1,3 @@\n pub fn hello() -> i32 {\n-    1\n+    2\n }\n```";
        let json_body = serde_json::json!({
            "id": "chatcmpl-cli-e2e",
            "object": "chat.completion",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": diff },
                "finish_reason": "stop"
            }]
        })
        .to_string();
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            json_body.len(),
            json_body
        );
        stream.write_all(resp.as_bytes()).unwrap();
    });

    let config_toml = format!(
        "[api]\napi_base = \"http://{addr}/v1\"\napi_key = \"cli-e2e-key\"\nmodel = \"mock-gpt\"\nmax_retries = 1\n"
    );
    fs::write(repo.join(".ultron/config.toml"), config_toml).unwrap();

    let run_out = ultron(repo, &["run", "step-1", "--runner", "api"]);
    server.join().unwrap();
    assert!(
        run_out.status.success(),
        "ultron run --runner api failed:\n{}",
        combined_output(&run_out)
    );

    let store = SqliteStore::open(repo.join(".ultron/harness.db")).unwrap();
    let step = store.get_step("step-1").unwrap().unwrap();
    assert_eq!(step.status, StepStatus::Gated);
    assert!(step.last_gate.as_ref().is_some_and(|g| g.passed));

    let approve_out = ultron(repo, &["approve", "step-1"]);
    assert!(
        approve_out.status.success(),
        "ultron approve step-1 failed:\n{}",
        combined_output(&approve_out)
    );
    let merged = fs::read_to_string(repo.join("src/lib.rs")).unwrap();
    assert!(
        merged.contains("2"),
        "expected updated hello() in src/lib.rs:\n{merged}"
    );
}

#[test]
fn test_bare_ultron_auto_inits_and_picks_free_port() {
    let temp = TempRepo::new("auto-init-free-port");
    let repo = temp.path();

    // Uninitialized non-git directory with one source file
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(
        repo.join("src/app.py"),
        "def calculate_total(price: float) -> float:\n    return price\n",
    )
    .unwrap();

    // Auto-init via WebAppState::open_repo (used by bare `ultron` and `ultron ui`)
    let state = ultron_web::WebAppState::open_repo(repo.to_path_buf())
        .expect("open_repo should auto-init uninitialized folder cleanly");
    assert!(repo.join(".ultron/harness.db").is_file());
    assert!(repo.join(".ultron/vision.md").is_file());

    let vision = state
        .store
        .sync_and_verify_vision(&state.repo_id, &repo.join(".ultron/vision.md"))
        .expect("starter vision should sync cleanly");
    assert!(!vision.dirty);
    assert!(!vision.summary.trim().is_empty());

    // Port fallback: occupy a port and verify bind_available_port skips it cleanly
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let occupied_port = occupied.local_addr().unwrap().port();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (_listener, chosen_port) = rt
        .block_on(ultron_web::bind_available_port(occupied_port))
        .expect("should fall back to an available port");
    assert_ne!(chosen_port, occupied_port);
    assert!(chosen_port > occupied_port && chosen_port <= occupied_port.saturating_add(20));
}

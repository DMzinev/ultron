use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use ultron_core::StructuralRule;
use ultron_harness::{
    execute_runner, install_pre_commit_hook, parse_unified_diff, pre_commit_hook_status,
    uninstall_pre_commit_hook, HarnessConfig, HarnessError, HookStatus, RunnerRequest,
    SurgicalPacket, WorktreeManager,
};

static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ultron-harness-t5-{prefix}-{}-{id}",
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

impl Drop for TempDir {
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
        "git {:?} failed: stdout={}, stderr={}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn init_git_repo_with_commit(repo: &Path) {
    git(repo, &["init"]);
    git(repo, &["config", "user.name", "Ultron Test"]);
    git(repo, &["config", "user.email", "ultron-test@example.com"]);
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(
        repo.join("src/lib.rs"),
        "pub fn hello() -> i32 {\n    1\n}\n",
    )
    .unwrap();
    git(repo, &["add", "src/lib.rs"]);
    git(repo, &["commit", "-m", "initial commit"]);
}

fn sample_packet(step_id: &str) -> SurgicalPacket {
    SurgicalPacket {
        step_id: step_id.to_string(),
        step_title: "Update hello helper".to_string(),
        step_intent: "Return 42 from hello()".to_string(),
        vision_summary: "Keep module boundaries strict.".to_string(),
        non_goals: vec!["Cloud sync".to_string()],
        structural_rules: vec![StructuralRule::MaxComplexity(10)],
        allowed_files: vec!["src/lib.rs".to_string()],
        forbidden_files: vec![".ultron/vision.md".to_string()],
        acceptance_criteria: vec!["hello returns 42".to_string()],
        verify_cmd: Some("cargo test".to_string()),
        prior_remediation: None,
        human_feedback: None,
        pinned_files: Vec::new(),
        doc_slices: Vec::new(),
        target_signatures: vec!["src/lib.rs: pub fn hello() -> i32".to_string()],
        caller_signatures: Vec::new(),
        dependency_signatures: Vec::new(),
        packet_tokens: 48,
        neighborhood_baseline_tokens: 120,
        compression_pct: 60.0,
    }
}

#[test]
fn test_worktree_spawn_diff_merge_and_rollback_in_temp_git_repo() {
    let repo = TempDir::new("worktree-lifecycle");
    init_git_repo_with_commit(repo.path());

    let mut mgr = WorktreeManager::new(repo.path().to_path_buf());
    let wt = mgr
        .spawn_step_worktree("step-1")
        .expect("spawn_step_worktree should succeed");

    assert_eq!(wt.step_id, "step-1");
    assert_eq!(wt.branch, "ultron/step-1");
    assert_eq!(
        wt.path,
        repo.path().join(".ultron").join("worktrees").join("step-1")
    );
    assert!(wt.path.is_dir());

    // Re-spawning an active step worktree reuses it cleanly.
    let wt_reused = mgr
        .spawn_step_worktree("step-1")
        .expect("reusing step worktree should succeed");
    assert_eq!(wt_reused.path, wt.path);

    // Modify tracked file, add untracked file, and write .ultron/.active_packet.md inside worktree.
    fs::write(
        wt.path.join("src/lib.rs"),
        "pub fn hello() -> i32 {\n    42\n}\n",
    )
    .unwrap();
    fs::write(
        wt.path.join("src/new_helper.rs"),
        "pub fn added() -> bool {\n    true\n}\n",
    )
    .unwrap();
    fs::create_dir_all(wt.path.join(".ultron")).unwrap();
    fs::write(
        wt.path.join(".ultron/.active_packet.md"),
        "# Surgical Packet\n",
    )
    .unwrap();

    let diff = WorktreeManager::capture_worktree_diff(&wt.path)
        .expect("capture_worktree_diff should succeed");
    let parsed = parse_unified_diff(&diff);

    assert!(
        parsed
            .touched_files
            .iter()
            .any(|p| p.as_str() == "src/lib.rs"),
        "diff must include tracked modified file src/lib.rs; diff:\n{diff}"
    );
    assert!(
        parsed
            .touched_files
            .iter()
            .any(|p| p.as_str() == "src/new_helper.rs"),
        "diff must include untracked file src/new_helper.rs; diff:\n{diff}"
    );
    assert!(
        !parsed
            .touched_files
            .iter()
            .any(|p| p.as_str().contains(".ultron")),
        "diff must exclude .ultron/ files; diff:\n{diff}"
    );

    // Dirty main working tree guard must block merge.
    fs::write(repo.path().join("DIRTY.txt"), "uncommitted\n").unwrap();
    let dirty_err = mgr
        .atomic_squash_merge("step-1", "feat: step-1")
        .expect_err("dirty main tree must block atomic_squash_merge");
    assert!(
        matches!(dirty_err, HarnessError::DirtyWorkingTree),
        "expected DirtyWorkingTree, got {dirty_err:?}"
    );
    fs::remove_file(repo.path().join("DIRTY.txt")).unwrap();

    // Clean main working tree allows atomic squash merge and cleans up worktree + branch.
    mgr.atomic_squash_merge("step-1", "feat: step-1")
        .expect("atomic_squash_merge on clean main tree should succeed");

    let main_lib = fs::read_to_string(repo.path().join("src/lib.rs")).unwrap();
    assert!(main_lib.contains("42"));
    assert!(repo.path().join("src/new_helper.rs").is_file());
    assert!(
        !wt.path.exists(),
        "worktree dir should be removed after merge"
    );

    let branches = git(repo.path(), &["branch", "--list", "ultron/step-1"]);
    assert!(
        branches.trim().is_empty(),
        "step branch should be deleted after merge, got: {branches}"
    );

    // Rollback test: spawn step-2, mutate, then remove_worktree cleans up branch & directory.
    let wt2 = mgr
        .spawn_step_worktree("step-2")
        .expect("spawn step-2 should succeed");
    fs::write(
        wt2.path.join("src/lib.rs"),
        "pub fn hello() -> i32 {\n    99\n}\n",
    )
    .unwrap();

    mgr.remove_worktree("step-2")
        .expect("remove_worktree rollback should succeed");
    assert!(
        !wt2.path.exists(),
        "worktree dir should be removed on rollback"
    );
    let branches2 = git(repo.path(), &["branch", "--list", "ultron/step-2"]);
    assert!(
        branches2.trim().is_empty(),
        "step-2 branch should be deleted on rollback, got: {branches2}"
    );
    let main_lib_after = fs::read_to_string(repo.path().join("src/lib.rs")).unwrap();
    assert!(main_lib_after.contains("42"));
}

#[test]
fn test_worktree_and_hook_fail_cleanly_on_non_git_or_unborn_head() {
    let non_git = TempDir::new("non-git");
    let mut mgr_non_git = WorktreeManager::new(non_git.path().to_path_buf());
    let err = mgr_non_git
        .spawn_step_worktree("step-1")
        .expect_err("non-git dir must fail");
    assert!(
        matches!(err, HarnessError::NotAGitRepository),
        "expected NotAGitRepository, got {err:?}"
    );
    assert!(
        !non_git.path().join(".ultron").join("worktrees").exists(),
        "must not leave .ultron/worktrees debris on non-git dir"
    );

    let hook_status_err =
        pre_commit_hook_status(non_git.path()).expect_err("hook status on non-git dir must fail");
    assert!(matches!(hook_status_err, HarnessError::NotAGitRepository));

    let hook_install_err = install_pre_commit_hook(non_git.path(), Path::new("ultron"))
        .expect_err("hook install on non-git dir must fail");
    assert!(matches!(hook_install_err, HarnessError::NotAGitRepository));

    // Unborn HEAD (git init with 0 commits)
    let unborn = TempDir::new("unborn-head");
    git(unborn.path(), &["init"]);
    let mut mgr_unborn = WorktreeManager::new(unborn.path().to_path_buf());
    let unborn_err = mgr_unborn
        .spawn_step_worktree("step-1")
        .expect_err("unborn HEAD must fail");
    assert!(
        matches!(unborn_err, HarnessError::UnbornHead),
        "expected UnbornHead, got {unborn_err:?}"
    );
    assert!(
        !unborn.path().join(".ultron").join("worktrees").exists(),
        "must not leave .ultron/worktrees debris on unborn HEAD"
    );
}

#[test]
fn test_pre_commit_hook_install_status_and_uninstall_preserves_foreign_hook() {
    let repo = TempDir::new("pre-commit-hook");
    init_git_repo_with_commit(repo.path());

    assert_eq!(
        pre_commit_hook_status(repo.path()).unwrap(),
        HookStatus::NotInstalled
    );

    let hook_path = install_pre_commit_hook(repo.path(), Path::new("ultron"))
        .expect("hook installation should succeed");
    assert_eq!(
        pre_commit_hook_status(repo.path()).unwrap(),
        HookStatus::Installed
    );

    let content = fs::read_to_string(&hook_path).unwrap();
    assert!(content.contains("# ULTRON-MANAGED-HOOK"));
    assert!(content.contains("ultron"));
    assert!(content.contains("gate --staged"));

    assert!(uninstall_pre_commit_hook(repo.path()).unwrap());
    assert_eq!(
        pre_commit_hook_status(repo.path()).unwrap(),
        HookStatus::NotInstalled
    );
    assert!(!hook_path.exists());

    // Foreign hook must not be overwritten.
    let foreign_body = "#!/bin/sh\necho foreign-hook\n";
    fs::create_dir_all(hook_path.parent().unwrap()).unwrap();
    fs::write(&hook_path, foreign_body).unwrap();

    assert_eq!(
        pre_commit_hook_status(repo.path()).unwrap(),
        HookStatus::ForeignHook
    );

    let conflict = install_pre_commit_hook(repo.path(), Path::new("ultron"))
        .expect_err("installing over foreign hook must return HookConflict");
    assert!(
        matches!(conflict, HarnessError::HookConflict(_)),
        "expected HookConflict, got {conflict:?}"
    );
    assert_eq!(fs::read_to_string(&hook_path).unwrap(), foreign_body);

    let uninstall_conflict = uninstall_pre_commit_hook(repo.path())
        .expect_err("uninstalling foreign hook must refuse cleanly");
    assert!(matches!(uninstall_conflict, HarnessError::HookConflict(_)));
    assert_eq!(fs::read_to_string(&hook_path).unwrap(), foreign_body);
}

#[test]
fn test_cli_runner_blocks_auto_edit_without_opt_in_and_runs_mock_command_with_opt_in() {
    let repo = TempDir::new("runner");
    init_git_repo_with_commit(repo.path());

    let mut mgr = WorktreeManager::new(repo.path().to_path_buf());
    let wt = mgr.spawn_step_worktree("step-1").unwrap();
    let packet = sample_packet("step-1");

    // Default config without .ultron/config.toml
    let default_cfg = HarnessConfig::load(repo.path()).expect("default config should load");
    assert_eq!(default_cfg.default_runner, "packet");

    // 1. External CLI runner blocked when allow_auto_edit is false everywhere.
    let blocked_req = RunnerRequest {
        runner: "claude".to_string(),
        allow_auto_edit_flag: false,
        packet: packet.clone(),
        worktree_path: wt.path.clone(),
        timeout_secs: 10,
    };
    let blocked_err = execute_runner(&blocked_req, &default_cfg)
        .expect_err("claude without opt-in must be rejected");
    assert!(
        matches!(blocked_err, HarnessError::AutoEditOptInRequired(ref r) if r == "claude"),
        "expected AutoEditOptInRequired(claude), got {blocked_err:?}"
    );

    // 2. Packet runner works offline without spawning a subprocess.
    let packet_req = RunnerRequest {
        runner: "packet".to_string(),
        allow_auto_edit_flag: false,
        packet: packet.clone(),
        worktree_path: wt.path.clone(),
        timeout_secs: 10,
    };
    let packet_out =
        execute_runner(&packet_req, &default_cfg).expect("packet runner should succeed");
    assert_eq!(packet_out.exit_code, Some(0));
    assert!(packet_out.pid.is_none());
    let rendered = packet_out
        .packet_only_output
        .expect("packet runner must return rendered packet");
    assert!(rendered.contains("step-1"));
    assert!(rendered.contains("Keep module boundaries strict."));

    // 3. Custom mock command configured in .ultron/config.toml with allow_auto_edit = true.
    let config_toml = if cfg!(windows) {
        r#"
default_runner = "mock_agent"
timeout_secs = 30

[runners.mock_agent]
command = "cmd"
args = ["/C", "findstr step-1 {packet_file} >nul && echo // mocked>> src\\lib.rs"]
allow_auto_edit = true
"#
    } else {
        r#"
default_runner = "mock_agent"
timeout_secs = 30

[runners.mock_agent]
command = "sh"
args = ["-c", "test -f \"$1\" && echo '// mocked' >> src/lib.rs", "sh", "{packet_file}"]
allow_auto_edit = true
"#
    };
    fs::create_dir_all(repo.path().join(".ultron")).unwrap();
    fs::write(repo.path().join(".ultron/config.toml"), config_toml).unwrap();

    let cfg = HarnessConfig::load(repo.path()).expect("custom config should load");
    let mock_req = RunnerRequest {
        runner: "mock_agent".to_string(),
        allow_auto_edit_flag: false,
        packet,
        worktree_path: wt.path.clone(),
        timeout_secs: 15,
    };
    let outcome = execute_runner(&mock_req, &cfg).expect("mock_agent should run and succeed");
    assert_eq!(outcome.exit_code, Some(0));
    assert!(outcome.pid.is_some());
    assert!(outcome.packet_only_output.is_none());
    assert!(wt.path.join(".ultron/.active_packet.md").is_file());

    let edited = fs::read_to_string(wt.path.join("src/lib.rs")).unwrap();
    assert!(
        edited.contains("// mocked"),
        "expected mock runner to edit src/lib.rs, got:\n{edited}"
    );
}

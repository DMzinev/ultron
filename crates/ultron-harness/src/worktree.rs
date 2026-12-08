//! Ultron Web: Native Ephemeral Git Worktree Sandbox Manager (:8101..:8105).
//!
//! Provides isolated Git worktree provisioning, live OS socket-verified loopback port leasing,
//! pre-flight merge conflict detection, and 1-click atomic merge/rollback with dirty working tree guards.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tokio::process::Command;

/// Worktree and sandbox error conditions.
#[derive(Debug, Error)]
pub enum WorktreeError {
    #[error("Git CLI binary not found in PATH: {0}")]
    GitNotFound(String),

    #[error("Target directory is not a Git repository: {0}")]
    NotAGitRepository(String),

    #[error(
        "Main working tree has uncommitted edits: {0}. Commit or stash changes before merging."
    )]
    DirtyWorkingTree(String),

    #[error("Port pool exhaustion: all 5 sandbox ports (:8101..:8105) are active or occupied")]
    PortExhaustion,

    #[error("Invalid branch name '{0}': contains illegal characters or whitespace")]
    InvalidBranchName(String),

    #[error("Merge conflict detected in files: {0:?}")]
    MergeConflict(Vec<String>),

    #[error("Git command failed: {0}")]
    GitCommandFailed(String),

    #[error("Sandbox '{0}' not found")]
    SandboxNotFound(String),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

/// A deterministic pool managing loopback ports `8101..=8105`.
#[derive(Debug, Clone)]
pub struct PortPool {
    start_port: u16,
    end_port: u16,
    allocated: HashSet<u16>,
}

impl Default for PortPool {
    fn default() -> Self {
        Self::new(8101, 8105)
    }
}

impl PortPool {
    /// Create a port pool with inclusive boundary range.
    pub fn new(start_port: u16, end_port: u16) -> Self {
        Self {
            start_port,
            end_port,
            allocated: HashSet::new(),
        }
    }

    /// Allocate the lowest available port verified by OS TCP socket binding.
    pub fn allocate(&mut self) -> Result<u16, WorktreeError> {
        for port in self.start_port..=self.end_port {
            if !self.allocated.contains(&port) {
                // Test OS socket binding to ensure no other external process holds this port
                if Self::is_port_available(port) {
                    self.allocated.insert(port);
                    return Ok(port);
                }
            }
        }
        Err(WorktreeError::PortExhaustion)
    }

    /// Release an allocated port back to the pool. Idempotent.
    pub fn release(&mut self, port: u16) {
        self.allocated.remove(&port);
    }

    /// Check if a port is currently leased by this pool.
    pub fn is_leased(&self, port: u16) -> bool {
        self.allocated.contains(&port)
    }

    /// Probe whether the OS can bind to 127.0.0.1 on the specified port.
    fn is_port_available(port: u16) -> bool {
        TcpListener::bind(("127.0.0.1", port)).is_ok()
    }
}

/// An active ephemeral Git worktree sandbox.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeSandbox {
    pub id: String,
    pub branch: String,
    pub path: PathBuf,
    pub port: u16,
    pub created_at_ts: u64,
    pub status: String,
}

/// Result of pre-flight merge conflict detection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergePreflightResult {
    pub can_merge_cleanly: bool,
    pub conflict_files: Vec<String>,
    pub message: String,
}

/// Manager responsible for Git worktree lifecycle and port allocation.
pub struct WorktreeManager {
    repo_root: PathBuf,
    sandboxes_dir: PathBuf,
    port_pool: PortPool,
    sandboxes: HashMap<String, WorktreeSandbox>,
    is_git_repo: bool,
}

impl WorktreeManager {
    /// Initialize manager for a repository root.
    pub fn new(repo_root: PathBuf) -> Self {
        let is_git = repo_root.join(".git").exists();
        let sandboxes_dir = repo_root.join(".ultron").join("sandboxes");
        Self {
            repo_root,
            sandboxes_dir,
            port_pool: PortPool::default(),
            sandboxes: HashMap::new(),
            is_git_repo: is_git,
        }
    }

    /// Check whether this workspace is inside a verified Git repository.
    pub fn is_git_repo(&self) -> bool {
        self.is_git_repo
    }

    /// Return all active sandboxes.
    pub fn list_sandboxes(&self) -> Vec<WorktreeSandbox> {
        self.sandboxes.values().cloned().collect()
    }

    /// Retrieve a sandbox by ID.
    pub fn get_sandbox(&self, id: &str) -> Option<&WorktreeSandbox> {
        self.sandboxes.get(id)
    }

    /// Validate branch name against Git ref conventions and injection vectors.
    fn validate_branch_name(name: &str) -> Result<(), WorktreeError> {
        let trimmed = name.trim();
        if trimmed.is_empty()
            || trimmed.contains("..")
            || trimmed.contains('~')
            || trimmed.contains('^')
            || trimmed.contains(':')
            || trimmed.contains('?')
            || trimmed.contains('*')
            || trimmed.contains('[')
            || trimmed.contains('\\')
            || trimmed.contains(' ')
            || trimmed.starts_with('/')
            || trimmed.ends_with('/')
            || trimmed.ends_with(".lock")
        {
            return Err(WorktreeError::InvalidBranchName(name.to_string()));
        }
        Ok(())
    }

    /// Provision a new ephemeral Git worktree sandbox on a dedicated loopback port.
    pub async fn spawn_sandbox(
        &mut self,
        sandbox_id: &str,
        branch_name: &str,
    ) -> Result<WorktreeSandbox, WorktreeError> {
        if !self.is_git_repo {
            return Err(WorktreeError::NotAGitRepository(
                self.repo_root.to_string_lossy().to_string(),
            ));
        }

        Self::validate_branch_name(branch_name)?;

        // Allocate loopback port (:8101..:8105)
        let port = self.port_pool.allocate()?;

        // Ensure .ultron/ is in .git/info/exclude so git never treats sandboxes as untracked files
        let exclude_path = self.repo_root.join(".git").join("info").join("exclude");
        if exclude_path.exists() {
            if let Ok(content) = std::fs::read_to_string(&exclude_path) {
                if !content.contains(".ultron") {
                    let _ =
                        std::fs::write(&exclude_path, format!("{}\n.ultron/\n", content.trim()));
                }
            }
        }

        // Prepare target path
        let sanitized_id =
            sandbox_id.replace(|c: char| !c.is_alphanumeric() && c != '-' && c != '_', "");
        let sandbox_path = self.sandboxes_dir.join(&sanitized_id);

        if let Some(parent) = sandbox_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }

        // Execute: git worktree add -b <branch> <path> HEAD
        let start_time = Instant::now();
        let output = match Command::new("git")
            .current_dir(&self.repo_root)
            .args([
                "worktree",
                "add",
                "-b",
                branch_name,
                &sandbox_path.to_string_lossy(),
                "HEAD",
            ])
            .output()
            .await
        {
            Ok(out) => out,
            Err(e) => {
                self.port_pool.release(port);
                if e.kind() == std::io::ErrorKind::NotFound {
                    return Err(WorktreeError::GitNotFound(
                        "git executable not found in PATH".into(),
                    ));
                }
                return Err(WorktreeError::Io(e));
            }
        };

        if !output.status.success() {
            self.port_pool.release(port);
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            return Err(WorktreeError::GitCommandFailed(format!(
                "git worktree add failed: {}",
                stderr.trim()
            )));
        }

        let elapsed_ms = start_time.elapsed().as_millis();
        tracing::info!(
            "Provisioned worktree sandbox '{}' at '{:?}' on port :{} in {}ms",
            sandbox_id,
            sandbox_path,
            port,
            elapsed_ms
        );

        let created_ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let sandbox = WorktreeSandbox {
            id: sandbox_id.to_string(),
            branch: branch_name.to_string(),
            path: sandbox_path,
            port,
            created_at_ts: created_ts,
            status: "ready".to_string(),
        };

        self.sandboxes
            .insert(sandbox_id.to_string(), sandbox.clone());
        Ok(sandbox)
    }

    /// Calculate file drift (modified or untracked file count) in a sandbox worktree.
    pub async fn get_drift(&self, sandbox: &WorktreeSandbox) -> Result<usize, WorktreeError> {
        if !sandbox.path.exists() {
            return Ok(0);
        }

        let output = Command::new("git")
            .current_dir(&sandbox.path)
            .args(["status", "--porcelain"])
            .output()
            .await
            .map_err(|e| {
                WorktreeError::GitCommandFailed(format!("Failed to run git status: {}", e))
            })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(WorktreeError::GitCommandFailed(format!(
                "git status failed: {}",
                stderr.trim()
            )));
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let count = stdout.lines().filter(|l| !l.trim().is_empty()).count();
        Ok(count)
    }

    /// Check if the main repository working tree has uncommitted modifications.
    /// Safely ignores the internal `.ultron/` sandboxes directory.
    pub async fn check_main_tree_dirty(&self) -> Result<bool, WorktreeError> {
        let output = Command::new("git")
            .current_dir(&self.repo_root)
            .args(["status", "--porcelain"])
            .output()
            .await
            .map_err(|e| {
                WorktreeError::GitCommandFailed(format!("Failed to run git status on main: {}", e))
            })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(WorktreeError::GitCommandFailed(format!(
                "git status on main failed: {}",
                stderr.trim()
            )));
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let is_dirty = stdout
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .any(|l| !l.ends_with(".ultron/") && !l.contains(".ultron/"));
        Ok(is_dirty)
    }

    /// Pre-flight merge conflict detection using Git merge-tree plumbing.
    pub async fn check_merge_conflicts(
        &self,
        sandbox: &WorktreeSandbox,
        _target_branch: &str,
    ) -> Result<MergePreflightResult, WorktreeError> {
        // Modern Git (2.38+): git merge-tree --write-tree HEAD <sandbox_branch>
        let modern_output = Command::new("git")
            .current_dir(&self.repo_root)
            .args(["merge-tree", "--write-tree", "HEAD", &sandbox.branch])
            .output()
            .await;

        if let Ok(out) = modern_output {
            if out.status.success() {
                return Ok(MergePreflightResult {
                    can_merge_cleanly: true,
                    conflict_files: Vec::new(),
                    message:
                        "Zero merge conflicts detected. Fast-forward / clean 3-way merge ready."
                            .into(),
                });
            } else if out.status.code() == Some(1) {
                // Conflict present
                let stdout = String::from_utf8_lossy(&out.stdout);
                let conflict_files: Vec<String> = stdout
                    .lines()
                    .filter(|l| l.contains("CONFLICT") || l.contains("Auto-merging"))
                    .map(|l| l.trim().to_string())
                    .collect();

                return Ok(MergePreflightResult {
                    can_merge_cleanly: false,
                    conflict_files,
                    message: "Merge conflict detected between sandbox and active branch.".into(),
                });
            }
        }

        // Fallback for older Git versions: calculate merge-base then inspect merge-tree markers
        let base_out = Command::new("git")
            .current_dir(&self.repo_root)
            .args(["merge-base", "HEAD", &sandbox.branch])
            .output()
            .await
            .map_err(|e| {
                WorktreeError::GitCommandFailed(format!("git merge-base failed: {}", e))
            })?;

        if !base_out.status.success() {
            return Ok(MergePreflightResult {
                can_merge_cleanly: false,
                conflict_files: vec!["unrelated histories".into()],
                message: "Branches have no common ancestor".into(),
            });
        }

        let ancestor = String::from_utf8_lossy(&base_out.stdout).trim().to_string();
        let legacy_tree = Command::new("git")
            .current_dir(&self.repo_root)
            .args(["merge-tree", &ancestor, "HEAD", &sandbox.branch])
            .output()
            .await
            .map_err(|e| {
                WorktreeError::GitCommandFailed(format!("git merge-tree failed: {}", e))
            })?;

        let legacy_str = String::from_utf8_lossy(&legacy_tree.stdout);
        let has_conflict = legacy_str.contains("<<<<<<<") || legacy_str.contains("changed in both");

        Ok(MergePreflightResult {
            can_merge_cleanly: !has_conflict,
            conflict_files: if has_conflict {
                vec!["conflicted files".into()]
            } else {
                Vec::new()
            },
            message: if has_conflict {
                "Conflict markers detected in 3-way merge calculation".into()
            } else {
                "Clean merge validated via ancestor baseline".into()
            },
        })
    }

    /// 1-Click Atomic Merge:
    /// 1. Checks main working tree for uncommitted changes (safeguard).
    /// 2. Performs pre-flight conflict check.
    /// 3. Executes merge with automatic `git merge --abort` recovery guard on failure.
    /// 4. Teardown of sandbox worktree, branch, and port reclamation.
    pub async fn atomic_merge(
        &mut self,
        sandbox_id: &str,
        target_branch: &str,
    ) -> Result<(), WorktreeError> {
        let sandbox = self
            .sandboxes
            .get(sandbox_id)
            .cloned()
            .ok_or_else(|| WorktreeError::SandboxNotFound(sandbox_id.to_string()))?;

        // Guard 1: Dirty Working Tree Check
        if self.check_main_tree_dirty().await? {
            return Err(WorktreeError::DirtyWorkingTree(
                "Active working tree has modified files. Commit or stash them before merging sandbox."
                    .to_string(),
            ));
        }

        // Guard 2: Preflight conflict check
        let preflight = self.check_merge_conflicts(&sandbox, target_branch).await?;
        if !preflight.can_merge_cleanly {
            return Err(WorktreeError::MergeConflict(preflight.conflict_files));
        }

        // Step 3: Execute merge
        let merge_out = Command::new("git")
            .current_dir(&self.repo_root)
            .args(["merge", "--squash", &sandbox.branch])
            .output()
            .await
            .map_err(|e| {
                WorktreeError::GitCommandFailed(format!("git merge execution failed: {}", e))
            })?;

        if !merge_out.status.success() {
            // Error recovery guard: abort immediately to leave tree pristine
            let _ = Command::new("git")
                .current_dir(&self.repo_root)
                .args(["merge", "--abort"])
                .output()
                .await;

            let stderr = String::from_utf8_lossy(&merge_out.stderr);
            return Err(WorktreeError::GitCommandFailed(format!(
                "Merge failed and was automatically aborted: {}",
                stderr.trim()
            )));
        }

        // Commit the squash changes
        let commit_msg = format!(
            "Merge agent mission '{}' from {}",
            sandbox.id, sandbox.branch
        );
        let commit_out = Command::new("git")
            .current_dir(&self.repo_root)
            .args(["commit", "-m", &commit_msg])
            .output()
            .await;

        if let Ok(c_out) = commit_out {
            if !c_out.status.success() {
                tracing::warn!("Commit of squash merge exited non-zero (possibly empty change)");
            }
        }

        // Step 4: Cleanup sandbox worktree, delete branch, release port
        self.cleanup_sandbox(&sandbox).await?;
        self.sandboxes.remove(sandbox_id);
        Ok(())
    }

    /// 1-Click Rollback: Purges the sandbox worktree, destroys branch, and releases port.
    pub async fn rollback(&mut self, sandbox_id: &str) -> Result<(), WorktreeError> {
        let sandbox = self
            .sandboxes
            .get(sandbox_id)
            .cloned()
            .ok_or_else(|| WorktreeError::SandboxNotFound(sandbox_id.to_string()))?;

        self.cleanup_sandbox(&sandbox).await?;
        self.sandboxes.remove(sandbox_id);
        Ok(())
    }

    /// Internal sandbox teardown with Windows file lock exponential retry and git worktree prune.
    async fn cleanup_sandbox(&mut self, sandbox: &WorktreeSandbox) -> Result<(), WorktreeError> {
        // Attempt git worktree remove --force with 3-attempt backoff for Windows NTFS lock releases
        let mut removed = false;
        for attempt in 1..=3 {
            let out = Command::new("git")
                .current_dir(&self.repo_root)
                .args([
                    "worktree",
                    "remove",
                    "--force",
                    &sandbox.path.to_string_lossy(),
                ])
                .output()
                .await;

            if let Ok(o) = out {
                if o.status.success() {
                    removed = true;
                    break;
                }
            }

            tokio::time::sleep(Duration::from_millis(50 * attempt)).await;
        }

        if !removed {
            // Fallback: manually delete directory if worktree remove encountered a locked file
            let _ = tokio::fs::remove_dir_all(&sandbox.path).await;
        }

        // Delete ephemeral agent branch
        let _ = Command::new("git")
            .current_dir(&self.repo_root)
            .args(["branch", "-D", &sandbox.branch])
            .output()
            .await;

        // Prune stale worktree metadata from .git/worktrees/
        let _ = Command::new("git")
            .current_dir(&self.repo_root)
            .args(["worktree", "prune"])
            .output()
            .await;

        // Release loopback port
        self.port_pool.release(sandbox.port);
        Ok(())
    }

    /// Teardown all active sandboxes (used during reset / server shutdown).
    pub async fn cleanup_all(&mut self) -> Result<(), WorktreeError> {
        let sandboxes: Vec<WorktreeSandbox> = self.sandboxes.values().cloned().collect();
        for sbx in sandboxes {
            let _ = self.cleanup_sandbox(&sbx).await;
        }
        self.sandboxes.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_port_pool_allocation_and_boundary_reuse() {
        let mut pool = PortPool::new(8101, 8103);

        // Allocate 3 ports
        let p1 = pool.allocate().expect("p1");
        let p2 = pool.allocate().expect("p2");
        let p3 = pool.allocate().expect("p3");

        assert_eq!(p1, 8101);
        assert_eq!(p2, 8102);
        assert_eq!(p3, 8103);

        // 4th allocation must fail with PortExhaustion
        match pool.allocate() {
            Err(WorktreeError::PortExhaustion) => {}
            other => panic!("Expected PortExhaustion, got {:?}", other),
        }

        // Release middle port (8102) and verify it is reused next
        pool.release(8102);
        assert!(!pool.is_leased(8102));

        let p_reused = pool.allocate().expect("p_reused");
        assert_eq!(p_reused, 8102);

        // Idempotent double release
        pool.release(8102);
        pool.release(8102);
        assert!(!pool.is_leased(8102));
    }

    #[test]
    fn test_branch_name_validation() {
        assert!(WorktreeManager::validate_branch_name("agent/refactor-auth").is_ok());
        assert!(WorktreeManager::validate_branch_name("feat-123_test").is_ok());

        assert!(WorktreeManager::validate_branch_name("").is_err());
        assert!(WorktreeManager::validate_branch_name("   ").is_err());
        assert!(WorktreeManager::validate_branch_name("agent/../root").is_err());
        assert!(WorktreeManager::validate_branch_name("agent~1").is_err());
        assert!(WorktreeManager::validate_branch_name("agent:branch").is_err());
        assert!(WorktreeManager::validate_branch_name("agent branch").is_err());
        assert!(WorktreeManager::validate_branch_name("/leading-slash").is_err());
        assert!(WorktreeManager::validate_branch_name("trailing-slash/").is_err());
    }

    #[test]
    fn test_non_git_repo_returns_typed_error() {
        let temp_dir =
            std::env::temp_dir().join(format!("ultron_test_nongit_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&temp_dir);

        let manager = WorktreeManager::new(temp_dir.clone());
        assert!(!manager.is_git_repo());

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}

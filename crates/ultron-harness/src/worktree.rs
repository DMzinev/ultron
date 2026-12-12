//! Decoupled Git worktree manager for sequential step isolation and atomic squash merge.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{HarnessError, Result};

/// Provisioned Git worktree for a single active harness step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepWorktree {
    pub step_id: String,
    pub branch: String,
    pub path: PathBuf,
}

/// Manages step worktrees under `.ultron/worktrees/<step-id>` on `ultron/step-*` branches.
pub struct WorktreeManager {
    repo_root: PathBuf,
    worktrees: HashMap<String, StepWorktree>,
}

pub(crate) fn run_git(dir: &Path, args: &[&str]) -> Result<Output> {
    Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                HarnessError::Git("git executable not found in PATH".to_string())
            } else {
                HarnessError::Io(e)
            }
        })
}

pub(crate) fn ensure_git_repo(dir: &Path) -> Result<()> {
    if !dir.exists() {
        return Err(HarnessError::NotAGitRepository);
    }
    let out = run_git(dir, &["rev-parse", "--is-inside-work-tree"])?;
    if !out.status.success() || String::from_utf8_lossy(&out.stdout).trim() != "true" {
        return Err(HarnessError::NotAGitRepository);
    }
    Ok(())
}

fn ensure_head_exists(dir: &Path) -> Result<()> {
    let out = run_git(dir, &["rev-parse", "--verify", "HEAD"])?;
    if !out.status.success() {
        return Err(HarnessError::UnbornHead);
    }
    Ok(())
}

fn sanitize_step_id(step_id: &str) -> Result<String> {
    let sanitized: String = step_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if sanitized.is_empty() {
        return Err(HarnessError::Git(format!("Invalid step id '{step_id}'")));
    }
    Ok(sanitized)
}

fn step_branch_and_path(repo_root: &Path, step_id: &str) -> Result<(String, PathBuf)> {
    let sanitized = sanitize_step_id(step_id)?;
    let branch = if sanitized.starts_with("step-") {
        format!("ultron/{sanitized}")
    } else {
        format!("ultron/step-{sanitized}")
    };
    let path = repo_root.join(".ultron").join("worktrees").join(&sanitized);
    Ok((branch, path))
}

/// Ensure `.ultron/` is listed in `.git/info/exclude` when running inside a git repository.
pub fn ensure_ultron_git_exclude(repo_root: &Path) -> Result<()> {
    let out = run_git(repo_root, &["rev-parse", "--git-path", "info/exclude"])?;
    if !out.status.success() {
        return Ok(());
    }
    let rel = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let exclude_path = if Path::new(&rel).is_absolute() {
        PathBuf::from(rel)
    } else {
        repo_root.join(rel)
    };
    if let Ok(content) = std::fs::read_to_string(&exclude_path) {
        if !content
            .lines()
            .any(|l| l.trim() == ".ultron/" || l.trim() == ".ultron")
        {
            let trimmed = content.trim_end();
            let updated = if trimmed.is_empty() {
                ".ultron/\n".to_string()
            } else {
                format!("{trimmed}\n.ultron/\n")
            };
            std::fs::write(&exclude_path, updated)?;
        }
    }
    Ok(())
}

fn branch_exists(repo_root: &Path, branch: &str) -> Result<bool> {
    let ref_name = format!("refs/heads/{branch}");
    let out = run_git(repo_root, &["show-ref", "--verify", "--quiet", &ref_name])?;
    Ok(out.status.success())
}

fn format_untracked_diff(rel_posix: &str, bytes: &[u8]) -> String {
    if bytes.contains(&0) {
        return format!("Binary files /dev/null and b/{rel_posix} differ\n");
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return format!("Binary files /dev/null and b/{rel_posix} differ\n");
    };

    let normalized = text.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let mut out = String::new();
    let _ = writeln!(out, "diff --git a/{rel_posix} b/{rel_posix}");
    let _ = writeln!(out, "new file mode 100644");
    let _ = writeln!(out, "--- /dev/null");
    let _ = writeln!(out, "+++ b/{rel_posix}");
    if lines.is_empty() {
        let _ = writeln!(out, "@@ -0,0 +0,0 @@");
    } else {
        let _ = writeln!(out, "@@ -0,0 +1,{} @@", lines.len());
        for line in lines {
            let _ = writeln!(out, "+{line}");
        }
    }
    out
}

impl WorktreeManager {
    /// Create a manager anchored at `repo_root`.
    pub fn new(repo_root: PathBuf) -> Self {
        Self {
            repo_root,
            worktrees: HashMap::new(),
        }
    }

    /// Provision or reuse `.ultron/worktrees/<step-id>` on branch `ultron/step-<id>`.
    pub fn spawn_step_worktree(&mut self, step_id: &str) -> Result<StepWorktree> {
        ensure_git_repo(&self.repo_root)?;
        ensure_head_exists(&self.repo_root)?;

        let (branch, path) = step_branch_and_path(&self.repo_root, step_id)?;
        let _ = ensure_ultron_git_exclude(&self.repo_root);

        if path.exists() {
            let valid_wt = run_git(&path, &["rev-parse", "--is-inside-work-tree"]).is_ok_and(|o| {
                o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "true"
            });
            if valid_wt {
                let wt = StepWorktree {
                    step_id: step_id.to_string(),
                    branch,
                    path,
                };
                self.worktrees.insert(step_id.to_string(), wt.clone());
                return Ok(wt);
            }
            let _ = std::fs::remove_dir_all(&path);
            let _ = run_git(&self.repo_root, &["worktree", "prune"]);
        }

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let path_str = path.to_string_lossy().to_string();
        let output = if branch_exists(&self.repo_root, &branch)? {
            run_git(&self.repo_root, &["worktree", "add", &path_str, &branch])?
        } else {
            run_git(
                &self.repo_root,
                &["worktree", "add", "-b", &branch, &path_str, "HEAD"],
            )?
        };

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(HarnessError::Git(format!(
                "git worktree add failed: {}",
                stderr.trim()
            )));
        }

        let wt = StepWorktree {
            step_id: step_id.to_string(),
            branch,
            path,
        };
        self.worktrees.insert(step_id.to_string(), wt.clone());
        Ok(wt)
    }

    /// Capture unified diff for tracked edits (`git diff HEAD`) plus untracked non-ignored files,
    /// explicitly excluding `.ultron/`.
    pub fn capture_worktree_diff(worktree_path: &Path) -> Result<String> {
        ensure_git_repo(worktree_path)?;
        ensure_head_exists(worktree_path)?;

        let tracked_out = run_git(
            worktree_path,
            &["diff", "HEAD", "--", ".", ":(exclude).ultron"],
        )?;
        if !tracked_out.status.success() {
            let stderr = String::from_utf8_lossy(&tracked_out.stderr);
            return Err(HarnessError::Git(format!(
                "git diff HEAD failed: {}",
                stderr.trim()
            )));
        }

        let mut combined = String::from_utf8_lossy(&tracked_out.stdout).to_string();

        let untracked_out = run_git(
            worktree_path,
            &["ls-files", "--others", "--exclude-standard", "-z"],
        )?;
        if !untracked_out.status.success() {
            let stderr = String::from_utf8_lossy(&untracked_out.stderr);
            return Err(HarnessError::Git(format!(
                "git ls-files failed: {}",
                stderr.trim()
            )));
        }

        for raw in untracked_out.stdout.split(|&b| b == 0) {
            if raw.is_empty() {
                continue;
            }
            let rel_posix = String::from_utf8_lossy(raw).replace('\\', "/");
            if rel_posix == ".ultron" || rel_posix.starts_with(".ultron/") {
                continue;
            }
            let abs = worktree_path.join(&rel_posix);
            if !abs.is_file() {
                continue;
            }
            let bytes = std::fs::read(&abs)?;
            if !combined.is_empty() && !combined.ends_with('\n') {
                combined.push('\n');
            }
            combined.push_str(&format_untracked_diff(&rel_posix, &bytes));
        }

        Ok(combined)
    }

    fn is_main_tree_dirty(&self) -> Result<bool> {
        let out = run_git(&self.repo_root, &["status", "--porcelain"])?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(HarnessError::Git(format!(
                "git status failed: {}",
                stderr.trim()
            )));
        }

        let stdout = String::from_utf8_lossy(&out.stdout);
        let dirty = stdout.lines().any(|line| {
            if line.trim().is_empty() {
                return false;
            }
            let path_part = line.get(3..).unwrap_or(line).trim().trim_matches('"');
            path_part != ".ultron" && !path_part.starts_with(".ultron/")
        });
        Ok(dirty)
    }

    fn preflight_conflicts(&self, branch: &str) -> Option<Vec<String>> {
        let out = run_git(
            &self.repo_root,
            &["merge-tree", "--write-tree", "HEAD", branch],
        )
        .ok()?;
        if out.status.code() == Some(1) {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let files: Vec<String> = stdout
                .lines()
                .filter(|l| l.contains("CONFLICT"))
                .map(|l| l.trim().to_string())
                .collect();
            return Some(if files.is_empty() {
                vec!["merge conflict".to_string()]
            } else {
                files
            });
        }
        None
    }

    /// Atomically squash-merge `step_id`'s branch into the current branch and clean up the worktree.
    pub fn atomic_squash_merge(&mut self, step_id: &str, commit_msg: &str) -> Result<()> {
        ensure_git_repo(&self.repo_root)?;
        ensure_head_exists(&self.repo_root)?;

        let (branch, wt_path) = step_branch_and_path(&self.repo_root, step_id)?;
        if !branch_exists(&self.repo_root, &branch)? {
            return Err(HarnessError::Git(format!(
                "Step branch '{branch}' not found"
            )));
        }

        if self.is_main_tree_dirty()? {
            return Err(HarnessError::DirtyWorkingTree);
        }

        // Persist any uncommitted tracked/untracked worktree edits (excluding .ultron/) onto the step branch
        // before squash-merging into the main branch.
        if wt_path.exists() {
            let _ = ensure_ultron_git_exclude(&self.repo_root);
            let add_out = run_git(&wt_path, &["add", "-A"])?;
            if !add_out.status.success() {
                let stderr = String::from_utf8_lossy(&add_out.stderr);
                return Err(HarnessError::Git(format!(
                    "git add in worktree failed: {}",
                    stderr.trim()
                )));
            }
            let _ = run_git(&wt_path, &["reset", "-q", "HEAD", "--", ".ultron"]);
            let staged_wt = run_git(&wt_path, &["diff", "--cached", "--quiet"])?;
            if !staged_wt.status.success() {
                let commit_wt = run_git(&wt_path, &["commit", "-m", commit_msg])?;
                if !commit_wt.status.success() {
                    let stderr = String::from_utf8_lossy(&commit_wt.stderr);
                    return Err(HarnessError::Git(format!(
                        "git commit in worktree failed: {}",
                        stderr.trim()
                    )));
                }
            }
        }

        if let Some(conflicts) = self.preflight_conflicts(&branch) {
            return Err(HarnessError::MergeConflict(conflicts));
        }

        let merge_out = run_git(&self.repo_root, &["merge", "--squash", &branch])?;
        if !merge_out.status.success() {
            let conflicted_out =
                run_git(&self.repo_root, &["diff", "--name-only", "--diff-filter=U"]).ok();
            let _ = run_git(&self.repo_root, &["merge", "--abort"]);
            let _ = run_git(&self.repo_root, &["reset", "--merge"]);

            let conflicts: Vec<String> = conflicted_out
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            if !conflicts.is_empty() {
                return Err(HarnessError::MergeConflict(conflicts));
            }
            let stderr = String::from_utf8_lossy(&merge_out.stderr);
            return Err(HarnessError::Git(format!(
                "git merge --squash failed: {}",
                stderr.trim()
            )));
        }

        let staged_check = run_git(&self.repo_root, &["diff", "--cached", "--quiet"])?;
        if !staged_check.status.success() {
            let commit_out = run_git(&self.repo_root, &["commit", "-m", commit_msg])?;
            if !commit_out.status.success() {
                let _ = run_git(&self.repo_root, &["reset", "--merge"]);
                let stderr = String::from_utf8_lossy(&commit_out.stderr);
                return Err(HarnessError::Git(format!(
                    "git commit failed after squash merge: {}",
                    stderr.trim()
                )));
            }
        }

        self.remove_worktree(step_id)
    }

    /// Remove a step worktree and delete its `ultron/step-*` branch (with Windows NTFS retry).
    pub fn remove_worktree(&mut self, step_id: &str) -> Result<()> {
        ensure_git_repo(&self.repo_root)?;
        let (branch, path) = step_branch_and_path(&self.repo_root, step_id)?;
        self.worktrees.remove(step_id);

        if path.exists() {
            let path_str = path.to_string_lossy().to_string();
            let mut removed = false;
            for attempt in 1..=3u64 {
                if let Ok(out) = run_git(
                    &self.repo_root,
                    &["worktree", "remove", "--force", &path_str],
                ) {
                    if out.status.success() {
                        removed = true;
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(50 * attempt));
            }

            if !removed && path.exists() {
                for attempt in 1..=3u64 {
                    if std::fs::remove_dir_all(&path).is_ok() || !path.exists() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50 * attempt));
                }
            }
        }

        let _ = run_git(&self.repo_root, &["branch", "-D", &branch]);
        let _ = run_git(&self.repo_root, &["worktree", "prune"]);
        Ok(())
    }

    /// Honestly commit only the touched files for a `Direct`-mode step inside a Git repository.
    ///
    /// Returns `Ok(true)` if a commit was created, or `Ok(false)` if the folder is not a Git repo
    /// with a valid `HEAD` or there are no uncommitted changes left for `touched_files`.
    pub fn commit_direct_step_files(
        &self,
        touched_files: &[ultron_core::PosixPath],
        commit_msg: &str,
        no_verify: bool,
    ) -> Result<bool> {
        if touched_files.is_empty()
            || ensure_git_repo(&self.repo_root).is_err()
            || ensure_head_exists(&self.repo_root).is_err()
        {
            return Ok(false);
        }

        let safe_paths: Vec<&str> = touched_files
            .iter()
            .map(ultron_core::PosixPath::as_str)
            .filter(|p| is_safe_repo_rel_path(p))
            .collect();
        if safe_paths.is_empty() {
            return Ok(false);
        }

        let mut add_args = vec!["add", "-A", "--"];
        add_args.extend(safe_paths.iter().copied());
        let add_out = run_git(&self.repo_root, &add_args)?;
        if !add_out.status.success() {
            let stderr = String::from_utf8_lossy(&add_out.stderr);
            return Err(HarnessError::Git(format!(
                "git add for direct step failed: {}",
                stderr.trim()
            )));
        }

        let mut diff_args = vec!["diff", "--cached", "--quiet", "--"];
        diff_args.extend(safe_paths.iter().copied());
        let staged = run_git(&self.repo_root, &diff_args)?;
        if staged.status.success() {
            return Ok(false);
        }

        let mut commit_args = vec!["commit", "-m", commit_msg];
        if no_verify {
            commit_args.push("--no-verify");
        }
        commit_args.push("--");
        commit_args.extend(safe_paths.iter().copied());
        let commit_out = run_git(&self.repo_root, &commit_args)?;
        if !commit_out.status.success() {
            let stderr = String::from_utf8_lossy(&commit_out.stderr);
            return Err(HarnessError::Git(format!(
                "git commit for direct step failed: {}",
                stderr.trim()
            )));
        }
        Ok(true)
    }

    /// Safely revert only the step's touched files in `Direct` mode without affecting unrelated
    /// working tree edits: tracked files are restored from `HEAD` and newly created untracked files
    /// are deleted.
    pub fn revert_direct_step_files(
        &self,
        touched_files: &[ultron_core::PosixPath],
    ) -> Result<usize> {
        if touched_files.is_empty()
            || ensure_git_repo(&self.repo_root).is_err()
            || ensure_head_exists(&self.repo_root).is_err()
        {
            return Ok(0);
        }

        let mut reverted = 0usize;
        for file in touched_files {
            let rel = file.as_str();
            if !is_safe_repo_rel_path(rel) {
                continue;
            }
            let spec = format!("HEAD:{rel}");
            let in_head = run_git(&self.repo_root, &["cat-file", "-e", &spec])
                .is_ok_and(|o| o.status.success());
            if in_head {
                let _ = run_git(&self.repo_root, &["reset", "-q", "HEAD", "--", rel]);
                let out = run_git(&self.repo_root, &["checkout", "HEAD", "--", rel])?;
                if !out.status.success() {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    return Err(HarnessError::Git(format!(
                        "git checkout HEAD -- {rel} failed: {}",
                        stderr.trim()
                    )));
                }
                reverted += 1;
            } else {
                let _ = run_git(&self.repo_root, &["reset", "-q", "HEAD", "--", rel]);
                let abs = self.repo_root.join(file.to_path_buf());
                if abs.is_file() {
                    std::fs::remove_file(&abs)?;
                    reverted += 1;
                }
            }
        }
        Ok(reverted)
    }
}

fn is_safe_repo_rel_path(rel: &str) -> bool {
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.contains('\\')
        || rel == ".ultron"
        || rel.starts_with(".ultron/")
    {
        return false;
    }
    Path::new(rel)
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_step_branch_and_path_mapping() {
        let root = PathBuf::from("/tmp/repo");
        let (b1, p1) = step_branch_and_path(&root, "step-1").unwrap();
        assert_eq!(b1, "ultron/step-1");
        assert_eq!(p1, root.join(".ultron").join("worktrees").join("step-1"));

        let (b2, p2) = step_branch_and_path(&root, "42").unwrap();
        assert_eq!(b2, "ultron/step-42");
        assert_eq!(p2, root.join(".ultron").join("worktrees").join("42"));

        assert!(step_branch_and_path(&root, "///").is_err());
    }
}

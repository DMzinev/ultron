//! Git pre-commit hook management with `# ULTRON-MANAGED-HOOK` sentinel protection.

use std::path::{Path, PathBuf};

use crate::error::{HarnessError, Result};
use crate::worktree::{ensure_git_repo, run_git};

const HOOK_SENTINEL: &str = "# ULTRON-MANAGED-HOOK";

/// Installation state of the repository's `.git/hooks/pre-commit` hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookStatus {
    Installed,
    NotInstalled,
    ForeignHook,
}

fn pre_commit_hook_path(repo_root: &Path) -> Result<PathBuf> {
    ensure_git_repo(repo_root)?;
    let out = run_git(repo_root, &["rev-parse", "--git-path", "hooks"])?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(HarnessError::Git(format!(
            "git rev-parse --git-path hooks failed: {}",
            stderr.trim()
        )));
    }
    let rel = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let hooks_dir = if Path::new(&rel).is_absolute() {
        PathBuf::from(rel)
    } else {
        repo_root.join(rel)
    };
    Ok(hooks_dir.join("pre-commit"))
}

/// Inspect `.git/hooks/pre-commit` status for `repo_root`.
pub fn pre_commit_hook_status(repo_root: &Path) -> Result<HookStatus> {
    let hook_path = pre_commit_hook_path(repo_root)?;
    if !hook_path.exists() {
        return Ok(HookStatus::NotInstalled);
    }
    let content = std::fs::read_to_string(&hook_path)?;
    if content.contains(HOOK_SENTINEL) {
        Ok(HookStatus::Installed)
    } else {
        Ok(HookStatus::ForeignHook)
    }
}

/// Install Ultron's pre-commit hook invoking `<binary_path> gate --staged`, refusing to overwrite foreign hooks.
pub fn install_pre_commit_hook(repo_root: &Path, binary_path: &Path) -> Result<PathBuf> {
    let hook_path = pre_commit_hook_path(repo_root)?;
    if pre_commit_hook_status(repo_root)? == HookStatus::ForeignHook {
        return Err(HarnessError::HookConflict(format!(
            "Existing non-Ultron pre-commit hook at '{}'; refusing to overwrite",
            hook_path.display()
        )));
    }

    if let Some(parent) = hook_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let bin_posix = binary_path
        .to_string_lossy()
        .replace('\\', "/")
        .replace('"', "\\\"");
    let script = format!("#!/bin/sh\n{HOOK_SENTINEL}\nexec \"{bin_posix}\" gate --staged\n");
    std::fs::write(&hook_path, script)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&hook_path)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&hook_path, perms)?;
    }

    Ok(hook_path)
}

/// Uninstall Ultron's pre-commit hook, returning `Ok(false)` when absent and refusing to delete foreign hooks.
pub fn uninstall_pre_commit_hook(repo_root: &Path) -> Result<bool> {
    let hook_path = pre_commit_hook_path(repo_root)?;
    match pre_commit_hook_status(repo_root)? {
        HookStatus::NotInstalled => Ok(false),
        HookStatus::Installed => {
            std::fs::remove_file(&hook_path)?;
            Ok(true)
        }
        HookStatus::ForeignHook => Err(HarnessError::HookConflict(format!(
            "Pre-commit hook at '{}' is not managed by Ultron; leaving untouched",
            hook_path.display()
        ))),
    }
}

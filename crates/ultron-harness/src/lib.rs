//! Ultron Harness: Diff parsing, worktree management, surgical context, and guardrail gates.

pub mod diff;
pub mod error;
pub mod worktree;

pub use diff::{apply_patch_in_memory, parse_unified_diff, DiffHunk, ParsedDiff};
pub use error::{HarnessError, Result};
pub use worktree::{
    MergePreflightResult, PortPool, WorktreeError, WorktreeManager, WorktreeSandbox,
};

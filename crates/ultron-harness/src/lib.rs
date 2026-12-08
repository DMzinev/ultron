//! Ultron Harness: Diff parsing, worktree management, surgical context, and guardrail gates.

pub mod context;
pub mod diff;
pub mod error;
pub mod gate;
pub mod renderers;
pub mod worktree;

pub use context::{compile_surgical_context, detect_verify_command, SurgicalPacket};
pub use diff::{
    apply_patch_in_memory, extract_file_patch, is_file_deleted_in_diff, parse_unified_diff,
    DiffHunk, ParsedDiff,
};
pub use error::{HarnessError, Result};
pub use gate::{evaluate_diff_gate, GateOptions};
pub use renderers::{render_packet, PacketFormat};
pub use worktree::{
    MergePreflightResult, PortPool, WorktreeError, WorktreeManager, WorktreeSandbox,
};

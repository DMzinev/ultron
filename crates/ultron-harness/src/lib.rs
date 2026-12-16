//! Ultron Harness: Diff parsing, worktree management, surgical context, guardrail gates, hooks, and runners.

pub mod abstraction;
pub mod api_runner;
pub mod config;
pub mod context;
pub mod diff;
pub mod docs;
pub mod error;
pub mod gate;
pub mod grounding;
pub mod hook;
pub mod human;
pub mod renderers;
pub mod runner;
pub mod translator;
pub mod workspace;
pub mod worktree;

pub use abstraction::{
    analyze_diff_abstraction, AbstractionFinding, AbstractionLevel, DiffAbstractionReport,
};
pub use api_runner::{
    execute_api_runner, execute_api_runner_with_config, request_challenge_critique,
    request_challenge_critique_with_config, strip_diff_fences, ApiRunResult, ApiRunnerConfig,
};
pub use config::{ApiSectionConfig, HarnessConfig, RunnerProfile};
pub use context::{
    compile_surgical_context, compile_surgical_context_with_focus, detect_verify_command,
    SurgicalPacket,
};
pub use diff::{
    apply_patch_in_memory, extract_file_patch, is_file_deleted_in_diff, parse_unified_diff,
    DiffHunk, ParsedDiff,
};
pub use docs::{
    list_embedded_docs, read_docs_index, slice_docs_for_query, sync_inbox_docs, DocSlice,
    DocStatus, DocsSyncReport, EmbeddedDocRecord, SliceReport,
};
pub use error::{HarnessError, Result};
pub use gate::{evaluate_diff_gate, GateOptions};
pub use grounding::{evaluate_goal_grounding, GoalGroundingReport, GroundingLevel};
pub use hook::{
    install_pre_commit_hook, pre_commit_hook_status, uninstall_pre_commit_hook, HookStatus,
};
pub use human::{
    humanize_gate_verdict, propose_steps_from_goal, propose_steps_with_focus, summarize_codebase,
    summarize_diff_changes, AreaSummary, CodebaseOverview, FileCard, FileChangeSummary, PlainCheck,
    PlainWarning, ProposedStep,
};
pub use renderers::{format_structural_rule, render_packet, PacketFormat};
pub use runner::{
    execute_runner, execute_runner_with_pid_hook, RunnerOutcome, RunnerRequest, BUILTIN_CLI_RUNNERS,
};
pub use translator::{
    refine_intent_with_api, translate_technical_result, translate_user_intent, HumanResultSummary,
    IntentClarity, TranslatedIntent,
};
pub use workspace::{
    read_target_file_contents, step_diff_root, ClaimOutcome, GateStepOutcome, HarnessWorkspace,
};
pub use worktree::{ensure_ultron_git_exclude, StepWorktree, WorktreeManager};

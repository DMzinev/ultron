//! Error types for Ultron Harness engine.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum HarnessError {
    #[error("Malformed diff: {0}")]
    MalformedDiff(String),

    #[error("Invalid glob pattern '{pattern}': {message}")]
    InvalidGlob { pattern: String, message: String },

    #[error("Target directory is not a Git repository (run `git init` first)")]
    NotAGitRepository,

    #[error("Git repository has no commits yet (unborn HEAD); create an initial commit first")]
    UnbornHead,

    #[error("Main working tree has uncommitted edits; commit or stash changes before merging")]
    DirtyWorkingTree,

    #[error("Merge conflict detected in files: {0:?}")]
    MergeConflict(Vec<String>),

    #[error("Hook conflict: {0}")]
    HookConflict(String),

    #[error(
        "Auto-edit opt-in required for runner '{0}': pass --auto-edit or set allow_auto_edit = true in .ultron/config.toml"
    )]
    AutoEditOptInRequired(String),

    #[error("Runner failed: {0}")]
    RunnerFailed(String),

    #[error("Command timed out after {0}s")]
    Timeout(u64),

    #[error("Git command failed: {0}")]
    Git(String),

    #[error("TOML configuration error: {0}")]
    Toml(#[from] toml::de::Error),

    #[error("Store error: {0}")]
    Store(#[from] ultron_store::StoreError),

    #[error("Parser error: {0}")]
    Parser(#[from] ultron_parser::ParserError),

    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, HarnessError>;

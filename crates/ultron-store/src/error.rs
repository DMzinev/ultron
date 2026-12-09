//! Error types for Ultron SQLite Storage engine.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("SQLite database error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Migration error: {0}")]
    Migration(String),

    #[error("Serialization error: {0}")]
    Serialization(String),

    #[error("Record not found: {0}")]
    NotFound(String),

    #[error("Database integrity check failed: {0}")]
    IntegrityCheckFailed(String),

    #[error("Invalid vision markdown: {0}")]
    InvalidVision(String),

    #[error("Vision conflict: expected hash {expected}, got {actual}")]
    VisionConflict { expected: String, actual: String },

    #[error("Active step already exists for repository '{0}'")]
    ActiveStepExists(String),

    #[error("Invalid step transition: {0}")]
    InvalidStepTransition(String),

    #[error("Step not found: {0}")]
    StepNotFound(String),
}

impl From<serde_json::Error> for StoreError {
    fn from(err: serde_json::Error) -> Self {
        Self::Serialization(err.to_string())
    }
}

pub type Result<T> = std::result::Result<T, StoreError>;

//! Error types for Ultron SQLite Storage engine.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("SQLite database error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("Migration error: {0}")]
    Migration(String),

    #[error("Serialization error: {0}")]
    Serialization(String),

    #[error("Record not found: {0}")]
    NotFound(String),

    #[error("Database integrity check failed: {0}")]
    IntegrityCheckFailed(String),
}

pub type Result<T> = std::result::Result<T, StoreError>;

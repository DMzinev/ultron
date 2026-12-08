//! Error types for Ultron Harness engine.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum HarnessError {
    #[error("Malformed diff: {0}")]
    MalformedDiff(String),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, HarnessError>;

//! Error types for Ultron Harness engine.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum HarnessError {
    #[error("Malformed diff: {0}")]
    MalformedDiff(String),

    #[error("Invalid glob pattern '{pattern}': {message}")]
    InvalidGlob { pattern: String, message: String },

    #[error("Parser error: {0}")]
    Parser(#[from] ultron_parser::ParserError),

    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, HarnessError>;

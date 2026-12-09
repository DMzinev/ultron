//! Error types for Ultron MCP engine.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum McpError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("TOML parse error: {0}")]
    TomlDe(#[from] toml::de::Error),

    #[error("TOML serialize error: {0}")]
    TomlSer(#[from] toml::ser::Error),

    #[error("Store error: {0}")]
    Store(#[from] ultron_store::StoreError),

    #[error("Parser error: {0}")]
    Parser(#[from] ultron_parser::ParserError),

    #[error("Harness error: {0}")]
    Harness(#[from] ultron_harness::HarnessError),

    #[error("Protocol error: {0}")]
    Protocol(String),
}

pub type Result<T> = std::result::Result<T, McpError>;

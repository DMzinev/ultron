//! Error types for Ultron Tree-Sitter Parser engine.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ParserError {
    #[error("I/O error reading source file: {0}")]
    Io(#[from] std::io::Error),

    #[error("Tree-sitter language initialization error: {0}")]
    LanguageInit(String),

    #[error("Failed to parse file: {0}")]
    ParseFailure(String),

    #[error("Unsupported language: {0}")]
    UnsupportedLanguage(String),

    #[error("Tree-sitter query execution error: {0}")]
    QueryError(String),
}

pub type Result<T> = std::result::Result<T, ParserError>;

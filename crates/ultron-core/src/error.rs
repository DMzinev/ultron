//! Error types for Ultron Core domain kernel.

use crate::ids::{NodeId, PosixPath, SymbolId};
use thiserror::Error;

/// Core error types for graph, indexing, scoring, and data operations.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("Node not found: {0}")]
    NodeNotFound(NodeId),

    #[error("Symbol not found: {0}")]
    SymbolNotFound(SymbolId),

    #[error("File not found: {0}")]
    FileNotFound(PosixPath),

    #[error("Cyclic dependency detected: {0}")]
    CycleDetected(String),

    #[error("Invalid path: {0}")]
    InvalidPath(String),

    #[error("Graph integrity violation: {0}")]
    GraphIntegrity(String),

    #[error("Serialization / Deserialization error: {0}")]
    Serialization(String),

    #[error("Parse error: {0}")]
    ParseError(String),

    #[error("Algorithm error: {0}")]
    AlgorithmError(String),

    #[error("Invalid configuration or threshold: {0}")]
    InvalidConfiguration(String),
}

/// Result alias for Ultron Core operations.
pub type Result<T> = std::result::Result<T, CoreError>;

//! Dependency edges and relationships between graph nodes.

use crate::ids::PosixPath;
use serde::{Deserialize, Serialize};

/// Type of dependency relationship between two nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EdgeKind {
    /// Static or dynamic module import.
    Imports,
    /// Function or method call.
    Calls,
    /// Class inheritance or trait implementation.
    Implements,
    /// Type reference or usage in signature.
    TypeRef,
    /// Co-change coupling (derived from git history, Jaccard index >= 0.50).
    CoChange,
    /// Game engine asset attachment (Scene -> Script).
    AttachesScript,
    /// Game engine serialized property binding.
    SerializesField,
    /// Game engine node path binding ($Path/To/Node).
    BindsNodePath,
}

/// A directed edge in the repository knowledge graph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DependencyEdge {
    pub source: PosixPath,
    pub target: PosixPath,
    pub kind: EdgeKind,
    pub weight: f64,
    pub call_count: usize,
    pub line_number: Option<u32>,
}

impl DependencyEdge {
    pub fn new(source: PosixPath, target: PosixPath, kind: EdgeKind) -> Self {
        Self {
            source,
            target,
            kind,
            weight: 1.0,
            call_count: 1,
            line_number: None,
        }
    }
}

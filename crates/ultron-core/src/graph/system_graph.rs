//! Petgraph-backed SystemGraph representing the living architecture.

use petgraph::graph::{DiGraph, NodeIndex};
use petgraph::Direction;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::ids::PosixPath;
use crate::models::{DependencyEdge, FileRecord, SymbolRecord};

/// Living architectural knowledge graph.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemGraph {
    /// Graph storing file paths as nodes and dependency edges as weights.
    pub graph: DiGraph<PosixPath, DependencyEdge>,
    /// Fast node lookup by PosixPath.
    pub node_indices: HashMap<PosixPath, NodeIndex>,
    /// Metadata for each file node.
    pub files: HashMap<PosixPath, FileRecord>,
    /// Metadata for symbols mapped to their owning file.
    pub symbols: HashMap<PosixPath, Vec<SymbolRecord>>,
}

impl Default for SystemGraph {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemGraph {
    pub fn new() -> Self {
        Self {
            graph: DiGraph::new(),
            node_indices: HashMap::new(),
            files: HashMap::new(),
            symbols: HashMap::new(),
        }
    }

    /// Add or update a file node in the graph.
    pub fn add_file(&mut self, record: FileRecord) -> NodeIndex {
        let path = record.path.clone();
        self.files.insert(path.clone(), record);

        if let Some(&idx) = self.node_indices.get(&path) {
            idx
        } else {
            let idx = self.graph.add_node(path.clone());
            self.node_indices.insert(path, idx);
            idx
        }
    }

    /// Add a directed dependency edge (source imports/calls target).
    pub fn add_edge(&mut self, edge: DependencyEdge) {
        let src_idx = match self.node_indices.get(&edge.source) {
            Some(&idx) => idx,
            None => {
                let idx = self.graph.add_node(edge.source.clone());
                self.node_indices.insert(edge.source.clone(), idx);
                idx
            }
        };

        let tgt_idx = match self.node_indices.get(&edge.target) {
            Some(&idx) => idx,
            None => {
                let idx = self.graph.add_node(edge.target.clone());
                self.node_indices.insert(edge.target.clone(), idx);
                idx
            }
        };

        self.graph.add_edge(src_idx, tgt_idx, edge);
    }

    /// Attach symbols to a file node.
    pub fn add_symbols(&mut self, file: PosixPath, symbols: Vec<SymbolRecord>) {
        self.symbols.entry(file).or_default().extend(symbols);
    }

    /// Get total node count (prefers indexed files when files have been registered).
    pub fn file_count(&self) -> usize {
        if self.files.is_empty() {
            self.node_indices.len()
        } else {
            self.files.len()
        }
    }

    /// Get total edge count.
    pub fn edge_count(&self) -> usize {
        self.graph.edge_count()
    }

    /// Get immediate inbound callers (files that depend on `path`).
    pub fn immediate_callers(&self, path: &PosixPath) -> Vec<PosixPath> {
        let idx = match self.node_indices.get(path) {
            Some(&i) => i,
            None => return Vec::new(),
        };

        self.graph
            .neighbors_directed(idx, Direction::Incoming)
            .map(|neighbor_idx| self.graph[neighbor_idx].clone())
            .collect()
    }

    /// Get immediate outbound dependencies (files that `path` depends on).
    pub fn immediate_dependencies(&self, path: &PosixPath) -> Vec<PosixPath> {
        let idx = match self.node_indices.get(path) {
            Some(&i) => i,
            None => return Vec::new(),
        };

        self.graph
            .neighbors_directed(idx, Direction::Outgoing)
            .map(|neighbor_idx| self.graph[neighbor_idx].clone())
            .collect()
    }
}

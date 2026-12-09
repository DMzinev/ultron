//! Blast radius calculation and reachability analysis.

use petgraph::visit::Bfs;
use petgraph::Direction;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

use crate::graph::system_graph::SystemGraph;
use crate::ids::PosixPath;

/// Result of a blast radius evaluation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlastRadiusResult {
    pub target: PosixPath,
    pub direct_callers: Vec<PosixPath>,
    pub transitive_callers: Vec<PosixPath>,
    pub downstream_dependents: Vec<PosixPath>,
    pub total_impacted_files: usize,
    pub blast_radius_score: f64,
}

/// Calculate transitive blast radius using BFS.
pub fn calculate_blast_radius(graph: &SystemGraph, target: &PosixPath) -> BlastRadiusResult {
    let direct_callers = graph.immediate_callers(target);
    let _direct_deps = graph.immediate_dependencies(target);

    let target_idx = match graph.node_indices.get(target) {
        Some(&idx) => idx,
        None => {
            return BlastRadiusResult {
                target: target.clone(),
                direct_callers: Vec::new(),
                transitive_callers: Vec::new(),
                downstream_dependents: Vec::new(),
                total_impacted_files: 0,
                blast_radius_score: 0.0,
            };
        }
    };

    // Traverse incoming edges (who calls me transitively)
    // We reverse the graph or use reversed direction BFS
    let mut transitive_callers = Vec::new();
    let mut visited_callers = HashSet::new();
    let mut queue = std::collections::VecDeque::new();

    for caller in &direct_callers {
        if let Some(&c_idx) = graph.node_indices.get(caller) {
            queue.push_back(c_idx);
            visited_callers.insert(c_idx);
            transitive_callers.push(caller.clone());
        }
    }

    while let Some(curr) = queue.pop_front() {
        for neighbor in graph.graph.neighbors_directed(curr, Direction::Incoming) {
            if visited_callers.insert(neighbor) {
                transitive_callers.push(graph.graph[neighbor].clone());
                queue.push_back(neighbor);
            }
        }
    }

    // Traverse outgoing edges (what do I depend on transitively)
    let mut downstream = Vec::new();
    let mut bfs_down = Bfs::new(&graph.graph, target_idx);
    while let Some(nx) = bfs_down.next(&graph.graph) {
        if nx != target_idx {
            downstream.push(graph.graph[nx].clone());
        }
    }

    let total_impacted = transitive_callers.len();
    let blast_score = (transitive_callers.len() as f64 * 1.5) + (downstream.len() as f64 * 0.5);

    BlastRadiusResult {
        target: target.clone(),
        direct_callers,
        transitive_callers,
        downstream_dependents: downstream,
        total_impacted_files: total_impacted,
        blast_radius_score: blast_score,
    }
}

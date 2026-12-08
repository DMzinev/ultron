//! Graph traversal and Tarjan SCC cycle detection.

use petgraph::algo::tarjan_scc;

use crate::graph::system_graph::SystemGraph;
use crate::ids::PosixPath;

/// Detect all strongly connected components with length > 1 (circular dependencies).
pub fn detect_cycles(graph: &SystemGraph) -> Vec<Vec<PosixPath>> {
    let sccs = tarjan_scc(&graph.graph);

    sccs.into_iter()
        .filter(|scc| scc.len() > 1)
        .map(|scc| {
            scc.into_iter()
                .map(|node_idx| graph.graph[node_idx].clone())
                .collect()
        })
        .collect()
}

/// Compute the topological order of files, if acyclic.
pub fn topological_order(graph: &SystemGraph) -> Option<Vec<PosixPath>> {
    match petgraph::algo::toposort(&graph.graph, None) {
        Ok(order) => Some(
            order
                .into_iter()
                .map(|node_idx| graph.graph[node_idx].clone())
                .collect(),
        ),
        Err(_) => None, // Graph contains cycles
    }
}

/// Check if adding an edge from source to target would create a circular dependency.
pub fn would_create_cycle(graph: &SystemGraph, source: &PosixPath, target: &PosixPath) -> bool {
    let mut cloned = graph.clone();
    cloned.add_edge(crate::models::DependencyEdge::new(
        source.clone(),
        target.clone(),
        crate::models::EdgeKind::Imports,
    ));
    !detect_cycles(&cloned).is_empty()
}

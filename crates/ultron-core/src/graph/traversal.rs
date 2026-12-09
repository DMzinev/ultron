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
    if source == target {
        return true;
    }
    match (
        graph.node_indices.get(target),
        graph.node_indices.get(source),
    ) {
        (Some(&target_idx), Some(&source_idx)) => {
            petgraph::algo::has_path_connecting(&graph.graph, target_idx, source_idx, None)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{DependencyEdge, EdgeKind};

    #[test]
    fn test_would_create_cycle_ignores_unrelated_existing_cycle() {
        let mut graph = SystemGraph::new();
        // Pre-existing unrelated cycle: x -> y -> x
        graph.add_edge(DependencyEdge::new(
            PosixPath::new("x.rs"),
            PosixPath::new("y.rs"),
            EdgeKind::Imports,
        ));
        graph.add_edge(DependencyEdge::new(
            PosixPath::new("y.rs"),
            PosixPath::new("x.rs"),
            EdgeKind::Imports,
        ));
        // Unrelated acyclic edge: a -> b
        assert!(!would_create_cycle(
            &graph,
            &PosixPath::new("a.rs"),
            &PosixPath::new("b.rs")
        ));

        // Actual cycle: add a -> b, then test b -> a
        graph.add_edge(DependencyEdge::new(
            PosixPath::new("a.rs"),
            PosixPath::new("b.rs"),
            EdgeKind::Imports,
        ));
        assert!(would_create_cycle(
            &graph,
            &PosixPath::new("b.rs"),
            &PosixPath::new("a.rs")
        ));

        // Self-loop
        assert!(would_create_cycle(
            &graph,
            &PosixPath::new("c.rs"),
            &PosixPath::new("c.rs")
        ));
    }
}

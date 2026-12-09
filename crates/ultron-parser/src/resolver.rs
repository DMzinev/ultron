//! Cross-file reference and call resolver populating living architecture edges.

use std::collections::HashMap;
use ultron_core::{DependencyEdge, PosixPath, SystemGraph};

/// Resolves raw imports and symbol calls into exact file-to-file edges in SystemGraph.
pub struct CrossFileResolver;

impl CrossFileResolver {
    /// Resolve all edges in the graph, canonicalizing import paths and table/symbol references.
    pub fn resolve_graph(graph: &mut SystemGraph) {
        // 1. Build an index of known file stems, basenames, and qualified symbols
        let mut basename_to_file: HashMap<String, PosixPath> = HashMap::new();
        let mut symbol_to_file: HashMap<String, PosixPath> = HashMap::new();

        for file_path in graph.files.keys() {
            let path_str = file_path.as_str();
            let basename = path_str.split('/').next_back().unwrap_or(path_str);
            let stem = basename.split('.').next().unwrap_or(basename);

            basename_to_file.insert(basename.to_string(), file_path.clone());
            basename_to_file.insert(stem.to_string(), file_path.clone());
            basename_to_file.insert(path_str.to_string(), file_path.clone());
        }

        for (file_path, syms) in &graph.symbols {
            for sym in syms {
                symbol_to_file.insert(sym.name.clone(), file_path.clone());
                if let Some(ref qname) = sym.qualified_name {
                    symbol_to_file.insert(qname.clone(), file_path.clone());
                }
            }
        }

        // 2. Scan existing edges in the petgraph and create canonicalized edges
        let mut resolved_edges: Vec<DependencyEdge> = Vec::new();

        for edge_ref in graph.graph.edge_references() {
            let edge = edge_ref.weight();
            let target_str = edge.target.as_str();

            // Already exact match
            if graph.files.contains_key(&edge.target) {
                continue;
            }

            // Case A: Target matches a known file basename or stem
            if let Some(canonical) = basename_to_file.get(target_str) {
                if canonical != &edge.source {
                    resolved_edges.push(DependencyEdge::new(
                        edge.source.clone(),
                        canonical.clone(),
                        edge.kind,
                    ));
                }
                continue;
            }

            // Case B: Target matches an extracted symbol (e.g. SQL table reference or imported struct/function)
            if let Some(canonical) = symbol_to_file.get(target_str) {
                if canonical != &edge.source {
                    resolved_edges.push(DependencyEdge::new(
                        edge.source.clone(),
                        canonical.clone(),
                        edge.kind,
                    ));
                }
                continue;
            }

            // Case C: Target has extension or path suffix match (e.g. "engine/core.h" -> "include/engine/core.h")
            let matching_file = graph
                .files
                .keys()
                .find(|f| f.as_str().ends_with(target_str) || target_str.ends_with(f.as_str()));
            if let Some(canonical) = matching_file {
                if canonical != &edge.source {
                    resolved_edges.push(DependencyEdge::new(
                        edge.source.clone(),
                        canonical.clone(),
                        edge.kind,
                    ));
                }
            }
        }

        // Add newly resolved canonical edges (deduplicating identical (source, target, kind))
        for edge in resolved_edges {
            let already_exists = match (
                graph.node_indices.get(&edge.source),
                graph.node_indices.get(&edge.target),
            ) {
                (Some(&src), Some(&tgt)) => graph
                    .graph
                    .edges_connecting(src, tgt)
                    .any(|e| e.weight().kind == edge.kind),
                _ => false,
            };
            if !already_exists {
                graph.add_edge(edge);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ultron_core::{EdgeKind, FileRecord, Language, SymbolKind, SymbolRecord};

    #[test]
    fn test_cross_file_resolver() {
        let mut graph = SystemGraph::new();

        let file_a = PosixPath::new("src/main.rs");
        let file_b = PosixPath::new("src/database.rs");

        graph.add_file(FileRecord::new(
            file_a.clone(),
            Language::Rust,
            100,
            "hash_a".into(),
        ));
        graph.add_file(FileRecord::new(
            file_b.clone(),
            Language::Rust,
            200,
            "hash_b".into(),
        ));

        // Add a symbol in database.rs
        graph.add_symbols(
            file_b.clone(),
            vec![SymbolRecord::new(
                file_b.clone(),
                "query_users".into(),
                SymbolKind::Function,
                10,
                20,
            )],
        );

        // Add an unresolved raw edge from main.rs pointing to "database"
        graph.add_edge(DependencyEdge::new(
            file_a.clone(),
            PosixPath::new("database"),
            EdgeKind::Imports,
        ));

        // Add an unresolved symbol call to "query_users"
        graph.add_edge(DependencyEdge::new(
            file_a.clone(),
            PosixPath::new("query_users"),
            EdgeKind::Calls,
        ));

        CrossFileResolver::resolve_graph(&mut graph);

        // Assert that main.rs now has direct edges pointing to src/database.rs
        let callers = graph.immediate_callers(&file_b);
        assert!(callers.contains(&file_a));
    }
}

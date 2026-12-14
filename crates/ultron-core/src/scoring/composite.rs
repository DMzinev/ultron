//! Composite repository health scoring (0.0 to 100.0).

use crate::graph::anti_patterns::AntiPattern;
use crate::graph::system_graph::SystemGraph;

/// Compute the overall repository health score from 0.0 to 100.0.
pub fn calculate_health_score(graph: &SystemGraph, anti_patterns: &[AntiPattern]) -> f64 {
    let mut score = 100.0;

    // Deduct for circular dependencies (severe architectural drag)
    for pattern in anti_patterns {
        match pattern {
            AntiPattern::CircularDependency { cycle } => {
                let penalty = (cycle.len() as f64 * 8.0).min(25.0);
                score -= penalty;
            }
            AntiPattern::GodObject { .. } => {
                score -= 4.0;
            }
            AntiPattern::ShotgunSurgery { .. } => {
                score -= 3.0;
            }
        }
    }

    // Deduct for files containing high cyclomatic complexity symbols (> 20)
    let high_cx_files = graph
        .files
        .keys()
        .filter(|path| {
            graph
                .symbols
                .get(*path)
                .is_some_and(|syms| syms.iter().any(|s| s.cyclomatic_complexity > 20))
        })
        .count();
    if high_cx_files > 0 {
        score -= (high_cx_files as f64 * 1.5).min(20.0);
    }

    // Deduct for unbalanced files / high coupling
    let total_files = graph.file_count();
    if total_files > 0 {
        let total_edges = graph.edge_count();
        let coupling_ratio = total_edges as f64 / total_files as f64;
        if coupling_ratio > 4.0 {
            score -= (coupling_ratio - 4.0) * 2.0;
        }
    }

    score.clamp(0.0, 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::PosixPath;
    use crate::models::{FileRecord, Language, SymbolKind, SymbolRecord};

    fn make_graph_with_complexities(complexities: &[u32]) -> SystemGraph {
        let mut graph = SystemGraph::new();
        for (idx, &cx) in complexities.iter().enumerate() {
            let path = PosixPath::new(format!("src/mod_{idx}.rs"));
            graph.add_file(FileRecord::new(
                path.clone(),
                Language::Rust,
                50,
                format!("h{idx}"),
            ));
            let mut sym = SymbolRecord::new(
                path.clone(),
                format!("fn_{idx}"),
                SymbolKind::Function,
                1,
                20,
            );
            sym.cyclomatic_complexity = cx;
            graph.add_symbols(path, vec![sym]);
        }
        graph
    }

    #[test]
    fn test_health_score_empty_graph_is_100() {
        let graph = SystemGraph::new();
        assert_eq!(calculate_health_score(&graph, &[]), 100.0);
    }

    #[test]
    fn test_health_score_complexity_boundary_and_cap() {
        // Boundary: cx == 20 incurs 0 penalty
        let at_limit = make_graph_with_complexities(&[20]);
        assert_eq!(calculate_health_score(&at_limit, &[]), 100.0);

        // Boundary + 1: cx == 21 incurs 1.5 penalty
        let over_limit = make_graph_with_complexities(&[21]);
        assert_eq!(calculate_health_score(&over_limit, &[]), 98.5);

        // Cap: 15 complex files would be 22.5, capped at 20.0 -> 80.0
        let many = make_graph_with_complexities(&[25; 15]);
        assert_eq!(calculate_health_score(&many, &[]), 80.0);
    }
}

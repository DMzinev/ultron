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

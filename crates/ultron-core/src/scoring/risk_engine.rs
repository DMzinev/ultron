//! Risk assessment and plain-English classification engine.

use crate::graph::blast_radius::calculate_blast_radius;
use crate::graph::system_graph::SystemGraph;
use crate::ids::PosixPath;
use crate::models::{ComplexityMetrics, RiskLevel, RiskProfile};

/// Calculate the risk profile and plain-English summary for a specific file.
pub fn evaluate_file_risk(graph: &SystemGraph, path: &PosixPath) -> RiskProfile {
    let callers = graph.immediate_callers(path);
    let deps = graph.immediate_dependencies(path);
    let blast = calculate_blast_radius(graph, path);

    let ca = callers.len();
    let ce = deps.len();
    let instability = if ca + ce > 0 {
        ce as f64 / (ca + ce) as f64
    } else {
        0.0
    };

    let max_complexity = graph
        .symbols
        .get(path)
        .and_then(|syms| syms.iter().map(|s| s.cyclomatic_complexity).max())
        .unwrap_or(1);

    let avg_complexity = graph.symbols.get(path).map_or(1.0, |syms| {
        if syms.is_empty() {
            1.0
        } else {
            syms.iter()
                .map(|s| s.cyclomatic_complexity as f64)
                .sum::<f64>()
                / syms.len() as f64
        }
    });

    let metrics = ComplexityMetrics {
        cyclomatic_complexity_max: max_complexity,
        cyclomatic_complexity_avg: avg_complexity,
        afferent_coupling: ca,
        efferent_coupling: ce,
        instability,
        blast_radius_score: blast.blast_radius_score,
    };

    let is_pillar = ca >= 8;
    let is_hazard = blast.blast_radius_score > 12.0 || max_complexity > 10;

    let risk_level = if ca >= 12 || blast.blast_radius_score > 25.0 || max_complexity > 15 {
        RiskLevel::Critical
    } else if ca >= 6 || blast.blast_radius_score > 10.0 || max_complexity > 8 {
        RiskLevel::High
    } else if ca >= 3 || blast.blast_radius_score > 4.0 {
        RiskLevel::Medium
    } else {
        RiskLevel::Low
    };

    let summary = if is_pillar && is_hazard {
        format!(
            "CRITICAL ARCHITECTURAL PILLAR: {} parts of the app rely on this, and it has high internal branching. Handle with extreme care.",
            ca
        )
    } else if is_pillar {
        format!(
            "LOAD-BEARING PILLAR: {} files import or call this. Changes here cascade across multiple subsystems.",
            ca
        )
    } else if is_hazard {
        format!(
            "HAZARD ZONE: High complexity and wide spillover (blast radius score: {:.1}). Sandbox edits first.",
            blast.blast_radius_score
        )
    } else {
        "STABLE LEAF: Isolated component with low spillover. Safe to modify freely.".to_string()
    };

    RiskProfile {
        metrics,
        risk_level,
        is_load_bearing_pillar: is_pillar,
        is_hazard_zone: is_hazard,
        plain_language_summary: summary,
    }
}

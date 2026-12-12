//! Ultron Core: Pure domain kernel and graph algorithms.

pub mod error;
pub mod graph;
pub mod ids;
pub mod models;
pub mod scoring;

pub use error::{CoreError, Result};
pub use graph::{
    calculate_blast_radius, detect_cycles, scan_anti_patterns, topological_order,
    would_create_cycle, AntiPattern, BlastRadiusResult, SystemGraph,
};
pub use ids::{
    normalize_repo_root, repo_id_for_root, sha256_hex, strip_windows_verbatim, NodeId, PosixPath,
    RunId, SymbolId,
};
pub use models::{
    ComplexityMetrics, DependencyEdge, EdgeKind, ExecutionMode, FileCategory, FileRecord,
    GateVerdict, Language, Parameter, PlanStep, RiskLevel, RiskProfile, Signature, StepStatus,
    StructuralRule, SymbolKind, SymbolRecord, TelemetryEvent, VisionDoc,
};
pub use scoring::{calculate_health_score, evaluate_file_risk};

/// Trait defining the core architectural query capabilities.
pub trait GraphQuery: Send + Sync {
    fn get_file(&self, path: &PosixPath) -> Option<&FileRecord>;
    fn get_symbols(&self, path: &PosixPath) -> Option<&[SymbolRecord]>;
    fn upstream_callers(&self, path: &PosixPath) -> Vec<PosixPath>;
    fn downstream_dependencies(&self, path: &PosixPath) -> Vec<PosixPath>;
    fn calculate_blast_radius(&self, path: &PosixPath) -> BlastRadiusResult;
    fn calculate_health(&self) -> f64;
    fn evaluate_risk(&self, path: &PosixPath) -> RiskProfile;
}

impl GraphQuery for SystemGraph {
    fn get_file(&self, path: &PosixPath) -> Option<&FileRecord> {
        self.files.get(path)
    }

    fn get_symbols(&self, path: &PosixPath) -> Option<&[SymbolRecord]> {
        self.symbols.get(path).map(|v| v.as_slice())
    }

    fn upstream_callers(&self, path: &PosixPath) -> Vec<PosixPath> {
        self.immediate_callers(path)
    }

    fn downstream_dependencies(&self, path: &PosixPath) -> Vec<PosixPath> {
        self.immediate_dependencies(path)
    }

    fn calculate_blast_radius(&self, path: &PosixPath) -> BlastRadiusResult {
        calculate_blast_radius(self, path)
    }

    fn calculate_health(&self) -> f64 {
        let anti_patterns = scan_anti_patterns(self);
        calculate_health_score(self, &anti_patterns)
    }

    fn evaluate_risk(&self, path: &PosixPath) -> RiskProfile {
        evaluate_file_risk(self, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_system_graph_basic() {
        let mut graph = SystemGraph::new();

        let file_a = FileRecord::new(
            PosixPath::new("src/main.rs"),
            Language::Rust,
            100,
            "hash_a".to_string(),
        );
        let file_b = FileRecord::new(
            PosixPath::new("src/lib.rs"),
            Language::Rust,
            50,
            "hash_b".to_string(),
        );

        graph.add_file(file_a);
        graph.add_file(file_b);

        graph.add_edge(DependencyEdge::new(
            PosixPath::new("src/main.rs"),
            PosixPath::new("src/lib.rs"),
            EdgeKind::Imports,
        ));

        assert_eq!(graph.file_count(), 2);
        assert_eq!(graph.edge_count(), 1);

        let callers = graph.immediate_callers(&PosixPath::new("src/lib.rs"));
        assert_eq!(callers, vec![PosixPath::new("src/main.rs")]);

        let deps = graph.immediate_dependencies(&PosixPath::new("src/main.rs"));
        assert_eq!(deps, vec![PosixPath::new("src/lib.rs")]);

        let cycles = detect_cycles(&graph);
        assert!(cycles.is_empty());
    }

    #[test]
    fn test_tarjan_scc_cycle_detection() {
        let mut graph = SystemGraph::new();

        graph.add_edge(DependencyEdge::new(
            PosixPath::new("a.py"),
            PosixPath::new("b.py"),
            EdgeKind::Imports,
        ));
        graph.add_edge(DependencyEdge::new(
            PosixPath::new("b.py"),
            PosixPath::new("c.py"),
            EdgeKind::Imports,
        ));
        graph.add_edge(DependencyEdge::new(
            PosixPath::new("c.py"),
            PosixPath::new("a.py"),
            EdgeKind::Imports,
        ));

        let cycles = detect_cycles(&graph);
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].len(), 3);
    }

    #[test]
    fn test_blast_radius_and_scoring() {
        let mut graph = SystemGraph::new();

        let hub = FileRecord::new(
            PosixPath::new("core/engine.rs"),
            Language::Rust,
            500,
            "hash_core".to_string(),
        );
        graph.add_file(hub);

        for i in 0..10 {
            let caller = PosixPath::new(format!("services/svc_{}.rs", i));
            graph.add_file(FileRecord::new(
                caller.clone(),
                Language::Rust,
                50,
                format!("hash_{}", i),
            ));
            graph.add_edge(DependencyEdge::new(
                caller,
                PosixPath::new("core/engine.rs"),
                EdgeKind::Calls,
            ));
        }

        let blast = graph.calculate_blast_radius(&PosixPath::new("core/engine.rs"));
        assert_eq!(blast.direct_callers.len(), 10);
        assert_eq!(blast.total_impacted_files, 10);

        let risk = graph.evaluate_risk(&PosixPath::new("core/engine.rs"));
        assert!(risk.is_load_bearing_pillar);
        assert_eq!(risk.risk_level, RiskLevel::High);
    }
}

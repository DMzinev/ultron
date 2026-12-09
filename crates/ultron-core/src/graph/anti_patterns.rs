//! Architectural anti-pattern detection (God Object, Circular Dependency, Shotgun Surgery).

use crate::graph::system_graph::SystemGraph;
use crate::graph::traversal::detect_cycles;
use crate::ids::PosixPath;
use serde::{Deserialize, Serialize};

/// Detected architectural smell or flaw.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AntiPattern {
    /// A single module that knows too much or does too much.
    GodObject {
        file: PosixPath,
        line_count: usize,
        outbound_dependencies: usize,
        symbol_count: usize,
    },
    /// A cycle between modules.
    CircularDependency { cycle: Vec<PosixPath> },
    /// A change to this file requires changing many other files.
    ShotgunSurgery {
        file: PosixPath,
        inbound_callers: usize,
    },
}

/// Scan graph for anti-patterns.
pub fn scan_anti_patterns(graph: &SystemGraph) -> Vec<AntiPattern> {
    let mut patterns = Vec::new();

    // 1. Detect cycles
    for cycle in detect_cycles(graph) {
        patterns.push(AntiPattern::CircularDependency { cycle });
    }

    // 2. Detect God Objects & Shotgun Surgery
    for (path, file_rec) in &graph.files {
        let callers = graph.immediate_callers(path).len();
        let deps = graph.immediate_dependencies(path).len();
        let sym_count = graph.symbols.get(path).map(|s| s.len()).unwrap_or(0);

        if file_rec.line_count > 600 && deps > 12 && sym_count > 20 {
            patterns.push(AntiPattern::GodObject {
                file: path.clone(),
                line_count: file_rec.line_count,
                outbound_dependencies: deps,
                symbol_count: sym_count,
            });
        }

        if callers > 15 {
            patterns.push(AntiPattern::ShotgunSurgery {
                file: path.clone(),
                inbound_callers: callers,
            });
        }
    }

    patterns
}

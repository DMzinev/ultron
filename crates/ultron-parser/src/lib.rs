//! Universal Tree-Sitter AST Engine for Ultron.

pub mod cache;
pub mod error;
mod extractors;
pub mod mccabe;
pub mod registry;
pub mod resolver;
pub mod scanner;
pub mod symbol_table;

use std::path::Path;

use petgraph::visit::EdgeRef;
use ultron_core::{
    sha256_hex, DependencyEdge, FileRecord, Language, PosixPath, SymbolRecord, SystemGraph,
};

pub use cache::GraphCache;
pub use error::{ParserError, Result};
pub use mccabe::calculate_node_complexity;
pub use registry::ParserRegistry;
pub use resolver::CrossFileResolver;
pub use scanner::scan_supported_files;
pub use symbol_table::SymbolTable;

/// Container for extracted AST facts for a file.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedFile {
    pub record: FileRecord,
    pub symbols: Vec<SymbolRecord>,
    pub edges: Vec<DependencyEdge>,
}

/// Scan all supported files under `root`, parse AST facts, and resolve cross-file edges.
pub fn build_repo_graph(root: &Path) -> Result<SystemGraph> {
    let mut graph = SystemGraph::new();
    for (posix_path, lang) in scan_supported_files(root) {
        let abs_path = root.join(posix_path.to_path_buf());
        let Ok(content) = std::fs::read_to_string(&abs_path) else {
            continue;
        };
        if let Ok(extracted) = parse_source(&posix_path, &content, lang) {
            graph.add_file(extracted.record);
            graph.add_symbols(posix_path, extracted.symbols);
            for edge in extracted.edges {
                graph.add_edge(edge);
            }
        }
    }
    CrossFileResolver::resolve_graph(&mut graph);
    Ok(graph)
}

/// Incrementally refresh changed (or deleted) files in an existing `SystemGraph` without
/// duplicating symbols or edges, then re-run cross-file resolution.
pub fn refresh_graph_files(
    root: &Path,
    graph: &mut SystemGraph,
    changed: &[PosixPath],
) -> Result<usize> {
    let mut processed = 0usize;

    for path in changed {
        let abs_path = root.join(path.to_path_buf());
        graph.symbols.remove(path);

        if abs_path.is_file() {
            // Clear outgoing edges while keeping the node index so incoming edges stay intact.
            if let Some(&idx) = graph.node_indices.get(path) {
                let outgoing: Vec<_> = graph
                    .graph
                    .edges_directed(idx, petgraph::Direction::Outgoing)
                    .map(|e| e.id())
                    .collect();
                for edge_id in outgoing {
                    graph.graph.remove_edge(edge_id);
                }
            }

            let lang = path
                .extension()
                .map(Language::from_extension)
                .unwrap_or(Language::Unknown);
            if lang == Language::Unknown {
                continue;
            }

            let content = std::fs::read_to_string(&abs_path)?;
            let extracted = parse_source(path, &content, lang)?;
            graph.add_file(extracted.record);
            graph.add_symbols(path.clone(), extracted.symbols);
            for edge in extracted.edges {
                graph.add_edge(edge);
            }
            processed += 1;
        } else {
            let had_file = graph.files.remove(path).is_some();
            if let Some(idx) = graph.node_indices.remove(path) {
                graph.graph.remove_node(idx);
                // DiGraph::remove_node swap-removes the last node into `idx`.
                if let Some(swapped_path) = graph.graph.node_weight(idx).cloned() {
                    graph.node_indices.insert(swapped_path, idx);
                }
                processed += 1;
            } else if had_file {
                processed += 1;
            }
        }
    }

    if processed > 0 {
        CrossFileResolver::resolve_graph(graph);
    }

    Ok(processed)
}

/// Extract symbols and dependencies from a source file using Tree-Sitter or polyglot parsers.
pub fn parse_source(path: &PosixPath, content: &str, language: Language) -> Result<ExtractedFile> {
    if language == Language::Sql {
        return extractors::c_like::parse_sql_source(path, content);
    }

    let mut parser = ParserRegistry::get_parser(language)?;
    let tree = parser
        .parse(content, None)
        .ok_or_else(|| ParserError::ParseFailure(format!("Failed to parse {path}")))?;

    let root = tree.root_node();
    let source_bytes = content.as_bytes();
    let hash = sha256_hex(source_bytes);
    let file_record = FileRecord::new(path.clone(), language, content.lines().count(), hash);

    let mut symbols = Vec::new();
    let mut edges = Vec::new();

    if language == Language::Rust {
        extractors::rust::extract_rust_block(path, root, source_bytes, &mut symbols, &mut edges);
        return Ok(ExtractedFile {
            record: file_record,
            symbols,
            edges,
        });
    }

    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        match language {
            Language::Python => extractors::python::extract_python_node(
                path,
                child,
                source_bytes,
                &mut symbols,
                &mut edges,
            ),
            Language::JavaScript | Language::TypeScript => extractors::ts_js::extract_ts_node(
                path,
                child,
                false,
                source_bytes,
                &mut symbols,
                &mut edges,
            ),
            Language::Go => extractors::c_like::extract_go_node(
                path,
                child,
                source_bytes,
                &mut symbols,
                &mut edges,
            ),
            Language::C | Language::Cpp => extractors::c_like::extract_c_cpp_node(
                path,
                child,
                source_bytes,
                &mut symbols,
                &mut edges,
            ),
            Language::Java => extractors::c_like::extract_java_node(
                path,
                child,
                source_bytes,
                &mut symbols,
                &mut edges,
            ),
            _ => {}
        }
    }

    Ok(ExtractedFile {
        record: file_record,
        symbols,
        edges,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ultron_core::SymbolKind;

    #[test]
    fn test_parse_python_sample() {
        let code = r#"
import os
from math import sqrt

def compute_distance(x, y):
    if x > 0 and y > 0:
        return sqrt(x*x + y*y)
    elif x == 0:
        return y
    else:
        return 0

class PointTracker:
    def __init__(self):
        self.points = []
"#;
        let res = parse_source(&PosixPath::new("geom/calc.py"), code, Language::Python).unwrap();
        assert_eq!(res.symbols.len(), 3);
        assert_eq!(res.symbols[0].name, "compute_distance");
        assert!(res.symbols[0].cyclomatic_complexity >= 3);
        assert!(!res.edges.is_empty());
    }

    #[test]
    fn test_parse_rust_sample() {
        let code = r#"
use crate::models::file;

pub fn execute_command(flag: bool) -> i32 {
    if flag {
        42
    } else {
        0
    }
}

pub struct EngineState {
    pub ticks: u64,
}
"#;
        let res = parse_source(&PosixPath::new("src/runner.rs"), code, Language::Rust).unwrap();
        assert_eq!(res.symbols.len(), 2);
        assert_eq!(res.symbols[0].name, "execute_command");
        assert_eq!(res.symbols[0].cyclomatic_complexity, 2);
    }

    #[test]
    fn test_parse_go_sample() {
        let code = r#"
package engine

import (
    "fmt"
    "net/http"
)

type WorkerPool struct {
    workers int
}

func NewWorkerPool(size int) *WorkerPool {
    if size <= 0 {
        return &WorkerPool{workers: 1}
    }
    return &WorkerPool{workers: size}
}

func (wp *WorkerPool) Process() error {
    return nil
}
"#;
        let res = parse_source(&PosixPath::new("pkg/engine.go"), code, Language::Go).unwrap();
        assert!(res
            .symbols
            .iter()
            .any(|s| s.name == "NewWorkerPool" && s.kind == SymbolKind::Function));
        assert!(res
            .symbols
            .iter()
            .any(|s| s.name == "Process" && s.kind == SymbolKind::Method));
        assert!(res
            .symbols
            .iter()
            .any(|s| s.name == "WorkerPool" && s.kind == SymbolKind::Struct));
        assert!(res.edges.iter().any(|e| e.target.as_str() == "net/http"));
    }

    #[test]
    fn test_parse_c_and_cpp_sample() {
        let code = r#"
#include <stdio.h>
#include "engine/core.h"

int compute_metrics(int a, int b) {
    if (a > b) {
        return a - b;
    } else {
        return b - a;
    }
}

class NeuralProcessor {
public:
    int ticks;
};
"#;
        let res = parse_source(&PosixPath::new("src/metrics.cpp"), code, Language::Cpp).unwrap();
        assert!(res
            .symbols
            .iter()
            .any(|s| s.name == "compute_metrics" && s.kind == SymbolKind::Function));
        assert!(res
            .symbols
            .iter()
            .any(|s| s.name == "NeuralProcessor" && s.kind == SymbolKind::Class));
        assert!(res
            .edges
            .iter()
            .any(|e| e.target.as_str() == "engine/core.h"));
    }

    #[test]
    fn test_parse_java_sample() {
        let code = r#"
package com.ultron.service;

import java.util.List;
import com.ultron.core.Engine;

public class MissionService {
    public void executeMission() {
        if (true) {
            System.out.println("Executing");
        }
    }
}
"#;
        let res = parse_source(
            &PosixPath::new("src/MissionService.java"),
            code,
            Language::Java,
        )
        .unwrap();
        assert!(res
            .symbols
            .iter()
            .any(|s| s.name == "MissionService" && s.kind == SymbolKind::Class));
        assert!(res
            .symbols
            .iter()
            .any(|s| s.name == "executeMission" && s.kind == SymbolKind::Method));
        assert!(res
            .edges
            .iter()
            .any(|e| e.target.as_str() == "com.ultron.core.Engine"));
    }

    #[test]
    fn test_parse_sql_sample() {
        let code = r#"
CREATE TABLE users (
    id INTEGER PRIMARY KEY,
    username TEXT NOT NULL
);

CREATE TABLE orders (
    order_id INTEGER PRIMARY KEY,
    user_id INTEGER,
    amount NUMERIC,
    FOREIGN KEY(user_id) REFERENCES users(id)
);

CREATE VIEW active_orders AS SELECT * FROM orders;
"#;
        let res = parse_source(&PosixPath::new("schema/init.sql"), code, Language::Sql).unwrap();
        assert!(res
            .symbols
            .iter()
            .any(|s| s.name == "users" && s.kind == SymbolKind::Struct));
        assert!(res
            .symbols
            .iter()
            .any(|s| s.name == "orders" && s.kind == SymbolKind::Struct));
        assert!(res
            .symbols
            .iter()
            .any(|s| s.name == "active_orders" && s.kind == SymbolKind::Class));
        assert!(res.edges.iter().any(|e| e.target.as_str() == "users"));
    }
}

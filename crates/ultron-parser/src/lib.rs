//! Universal Tree-Sitter AST Engine for Ultron.

pub mod error;
pub mod mccabe;
pub mod registry;
pub mod resolver;
pub mod scanner;
pub mod symbol_table;

use ultron_core::{
    DependencyEdge, EdgeKind, FileRecord, Language, PosixPath, SymbolKind, SymbolRecord,
};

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

/// Recursively extract the function or method identifier name from a C/C++ declarator AST node.
fn extract_c_cpp_declarator_name<'a>(
    node: &tree_sitter::Node<'a>,
    source: &'a [u8],
) -> Option<&'a str> {
    let mut current = *node;
    loop {
        match current.kind() {
            "identifier" | "field_identifier" | "qualified_identifier" | "type_identifier" => {
                return current.utf8_text(source).ok();
            }
            "function_declarator"
            | "pointer_declarator"
            | "parenthesized_declarator"
            | "reference_declarator" => {
                if let Some(decl) = current.child_by_field_name("declarator") {
                    current = decl;
                } else {
                    current = current.child(0)?;
                }
            }
            _ => {
                if let Some(decl) = current.child_by_field_name("declarator") {
                    current = decl;
                } else if current.child_count() > 0 {
                    current = current.child(0).unwrap();
                } else {
                    return None;
                }
            }
        }
    }
}

/// Extract symbols and dependencies from a source file using Tree-Sitter or polyglot parsers.
pub fn parse_source(path: &PosixPath, content: &str, language: Language) -> Result<ExtractedFile> {
    if language == Language::Sql {
        return parse_sql_source(path, content);
    }

    let mut parser = ParserRegistry::get_parser(language)?;
    let tree = parser
        .parse(content, None)
        .ok_or_else(|| ParserError::ParseFailure(format!("Failed to parse {}", path)))?;

    let root = tree.root_node();
    let source_bytes = content.as_bytes();

    let mut hasher = sha2::Sha256::default();
    sha2::Digest::update(&mut hasher, source_bytes);
    let hash = format!("{:x}", sha2::Digest::finalize(hasher));

    let line_count = content.lines().count();
    let file_record = FileRecord::new(path.clone(), language, line_count, hash);

    let mut symbols = Vec::new();
    let mut edges = Vec::new();

    // Traverse root children
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        match language {
            Language::Python => {
                match child.kind() {
                    "function_definition" => {
                        if let Some(name_node) = child.child_by_field_name("name") {
                            if let Ok(name) = name_node.utf8_text(source_bytes) {
                                let start = child.start_position().row as u32 + 1;
                                let end = child.end_position().row as u32 + 1;
                                let complexity = calculate_node_complexity(&child, source_bytes);
                                let mut sym = SymbolRecord::new(
                                    path.clone(),
                                    name.to_string(),
                                    SymbolKind::Function,
                                    start,
                                    end,
                                );
                                sym.cyclomatic_complexity = complexity;
                                symbols.push(sym);
                            }
                        }
                    }
                    "class_definition" => {
                        if let Some(name_node) = child.child_by_field_name("name") {
                            if let Ok(name) = name_node.utf8_text(source_bytes) {
                                let start = child.start_position().row as u32 + 1;
                                let end = child.end_position().row as u32 + 1;
                                symbols.push(SymbolRecord::new(
                                    path.clone(),
                                    name.to_string(),
                                    SymbolKind::Class,
                                    start,
                                    end,
                                ));
                            }
                        }
                    }
                    "import_statement" | "import_from_statement" => {
                        if let Ok(text) = child.utf8_text(source_bytes) {
                            // Simple heuristic target extraction
                            let target_hint = text
                                .replace("from ", "")
                                .replace("import ", "")
                                .split_whitespace()
                                .next()
                                .unwrap_or("")
                                .replace('.', "/")
                                + ".py";
                            edges.push(DependencyEdge::new(
                                path.clone(),
                                PosixPath::new(target_hint),
                                EdgeKind::Imports,
                            ));
                        }
                    }
                    _ => {}
                }
            }
            Language::Rust => match child.kind() {
                "function_item" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        if let Ok(name) = name_node.utf8_text(source_bytes) {
                            let start = child.start_position().row as u32 + 1;
                            let end = child.end_position().row as u32 + 1;
                            let complexity = calculate_node_complexity(&child, source_bytes);
                            let mut sym = SymbolRecord::new(
                                path.clone(),
                                name.to_string(),
                                SymbolKind::Function,
                                start,
                                end,
                            );
                            sym.cyclomatic_complexity = complexity;
                            symbols.push(sym);
                        }
                    }
                }
                "struct_item" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        if let Ok(name) = name_node.utf8_text(source_bytes) {
                            symbols.push(SymbolRecord::new(
                                path.clone(),
                                name.to_string(),
                                SymbolKind::Struct,
                                child.start_position().row as u32 + 1,
                                child.end_position().row as u32 + 1,
                            ));
                        }
                    }
                }
                "use_declaration" => {
                    if let Ok(text) = child.utf8_text(source_bytes) {
                        let mod_hint = text
                            .replace("use ", "")
                            .replace("crate::", "")
                            .replace(';', "")
                            .replace("::", "/")
                            + ".rs";
                        edges.push(DependencyEdge::new(
                            path.clone(),
                            PosixPath::new(mod_hint),
                            EdgeKind::Imports,
                        ));
                    }
                }
                _ => {}
            },
            Language::JavaScript | Language::TypeScript => match child.kind() {
                "function_declaration" | "method_definition" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        if let Ok(name) = name_node.utf8_text(source_bytes) {
                            let start = child.start_position().row as u32 + 1;
                            let end = child.end_position().row as u32 + 1;
                            symbols.push(SymbolRecord::new(
                                path.clone(),
                                name.to_string(),
                                SymbolKind::Function,
                                start,
                                end,
                            ));
                        }
                    }
                }
                "class_declaration" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        if let Ok(name) = name_node.utf8_text(source_bytes) {
                            symbols.push(SymbolRecord::new(
                                path.clone(),
                                name.to_string(),
                                SymbolKind::Class,
                                child.start_position().row as u32 + 1,
                                child.end_position().row as u32 + 1,
                            ));
                        }
                    }
                }
                "import_statement" => {
                    if let Ok(text) = child.utf8_text(source_bytes) {
                        if let Some(from_idx) = text.find("from") {
                            let raw_target = text[from_idx + 4..]
                                .trim()
                                .trim_matches(&['\'', '"', ';', ' '][..]);
                            edges.push(DependencyEdge::new(
                                path.clone(),
                                PosixPath::new(raw_target),
                                EdgeKind::Imports,
                            ));
                        }
                    }
                }
                _ => {}
            },
            Language::Go => match child.kind() {
                "function_declaration" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        if let Ok(name) = name_node.utf8_text(source_bytes) {
                            let start = child.start_position().row as u32 + 1;
                            let end = child.end_position().row as u32 + 1;
                            let complexity = calculate_node_complexity(&child, source_bytes);
                            let mut sym = SymbolRecord::new(
                                path.clone(),
                                name.to_string(),
                                SymbolKind::Function,
                                start,
                                end,
                            );
                            sym.cyclomatic_complexity = complexity;
                            symbols.push(sym);
                        }
                    }
                }
                "method_declaration" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        if let Ok(name) = name_node.utf8_text(source_bytes) {
                            let start = child.start_position().row as u32 + 1;
                            let end = child.end_position().row as u32 + 1;
                            let complexity = calculate_node_complexity(&child, source_bytes);
                            let mut sym = SymbolRecord::new(
                                path.clone(),
                                name.to_string(),
                                SymbolKind::Method,
                                start,
                                end,
                            );
                            sym.cyclomatic_complexity = complexity;
                            symbols.push(sym);
                        }
                    }
                }
                "type_declaration" => {
                    let mut type_cursor = child.walk();
                    for type_child in child.children(&mut type_cursor) {
                        if type_child.kind() == "type_spec" {
                            if let Some(name_node) = type_child.child_by_field_name("name") {
                                if let Ok(name) = name_node.utf8_text(source_bytes) {
                                    let start = type_child.start_position().row as u32 + 1;
                                    let end = type_child.end_position().row as u32 + 1;
                                    let kind = if let Some(type_body) =
                                        type_child.child_by_field_name("type")
                                    {
                                        if type_body.kind() == "interface_type" {
                                            SymbolKind::Interface
                                        } else {
                                            SymbolKind::Struct
                                        }
                                    } else {
                                        SymbolKind::Struct
                                    };
                                    symbols.push(SymbolRecord::new(
                                        path.clone(),
                                        name.to_string(),
                                        kind,
                                        start,
                                        end,
                                    ));
                                }
                            }
                        }
                    }
                }
                "import_declaration" => {
                    let mut imp_cursor = child.walk();
                    for imp_child in child.children(&mut imp_cursor) {
                        let text_res = imp_child.utf8_text(source_bytes);
                        if let Ok(raw) = text_res {
                            for line in raw.lines() {
                                let trimmed = line.trim().trim_matches(&['"', '\t', ' '][..]);
                                if !trimmed.is_empty()
                                    && !trimmed.starts_with("import")
                                    && !trimmed.starts_with('(')
                                    && !trimmed.starts_with(')')
                                {
                                    edges.push(DependencyEdge::new(
                                        path.clone(),
                                        PosixPath::new(trimmed),
                                        EdgeKind::Imports,
                                    ));
                                }
                            }
                        }
                    }
                }
                _ => {}
            },
            Language::C | Language::Cpp => match child.kind() {
                "function_definition" => {
                    let name_opt = if let Some(decl) = child.child_by_field_name("declarator") {
                        extract_c_cpp_declarator_name(&decl, source_bytes)
                    } else {
                        None
                    };
                    if let Some(name) = name_opt {
                        let start = child.start_position().row as u32 + 1;
                        let end = child.end_position().row as u32 + 1;
                        let complexity = calculate_node_complexity(&child, source_bytes);
                        let kind = if name.contains("::") {
                            SymbolKind::Method
                        } else {
                            SymbolKind::Function
                        };
                        let mut sym =
                            SymbolRecord::new(path.clone(), name.to_string(), kind, start, end);
                        sym.cyclomatic_complexity = complexity;
                        symbols.push(sym);
                    }
                }
                "struct_specifier" | "class_specifier" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        if let Ok(name) = name_node.utf8_text(source_bytes) {
                            let start = child.start_position().row as u32 + 1;
                            let end = child.end_position().row as u32 + 1;
                            let kind = if child.kind() == "class_specifier" {
                                SymbolKind::Class
                            } else {
                                SymbolKind::Struct
                            };
                            symbols.push(SymbolRecord::new(
                                path.clone(),
                                name.to_string(),
                                kind,
                                start,
                                end,
                            ));
                        }
                    }
                }
                "preproc_include" => {
                    if let Some(path_node) = child.child_by_field_name("path") {
                        if let Ok(raw) = path_node.utf8_text(source_bytes) {
                            let clean = raw.trim_matches(&['<', '>', '"'][..]);
                            edges.push(DependencyEdge::new(
                                path.clone(),
                                PosixPath::new(clean),
                                EdgeKind::Imports,
                            ));
                        }
                    }
                }
                _ => {}
            },
            Language::Java => match child.kind() {
                "class_declaration" => {
                    let mut class_name = String::new();
                    if let Some(name_node) = child.child_by_field_name("name") {
                        if let Ok(name) = name_node.utf8_text(source_bytes) {
                            class_name = name.to_string();
                            symbols.push(SymbolRecord::new(
                                path.clone(),
                                name.to_string(),
                                SymbolKind::Class,
                                child.start_position().row as u32 + 1,
                                child.end_position().row as u32 + 1,
                            ));
                        }
                    }
                    if let Some(body) = child.child_by_field_name("body") {
                        let mut body_cursor = body.walk();
                        for member in body.children(&mut body_cursor) {
                            if member.kind() == "method_declaration"
                                || member.kind() == "constructor_declaration"
                            {
                                if let Some(name_node) = member.child_by_field_name("name") {
                                    if let Ok(name) = name_node.utf8_text(source_bytes) {
                                        let start = member.start_position().row as u32 + 1;
                                        let end = member.end_position().row as u32 + 1;
                                        let complexity =
                                            calculate_node_complexity(&member, source_bytes);
                                        let mut sym = SymbolRecord::new(
                                            path.clone(),
                                            name.to_string(),
                                            SymbolKind::Method,
                                            start,
                                            end,
                                        );
                                        if !class_name.is_empty() {
                                            sym = sym.with_qualified_name(format!(
                                                "{}.{}",
                                                class_name, name
                                            ));
                                        }
                                        sym.cyclomatic_complexity = complexity;
                                        symbols.push(sym);
                                    }
                                }
                            }
                        }
                    }
                }
                "interface_declaration" => {
                    let mut iface_name = String::new();
                    if let Some(name_node) = child.child_by_field_name("name") {
                        if let Ok(name) = name_node.utf8_text(source_bytes) {
                            iface_name = name.to_string();
                            symbols.push(SymbolRecord::new(
                                path.clone(),
                                name.to_string(),
                                SymbolKind::Interface,
                                child.start_position().row as u32 + 1,
                                child.end_position().row as u32 + 1,
                            ));
                        }
                    }
                    if let Some(body) = child.child_by_field_name("body") {
                        let mut body_cursor = body.walk();
                        for member in body.children(&mut body_cursor) {
                            if member.kind() == "method_declaration" {
                                if let Some(name_node) = member.child_by_field_name("name") {
                                    if let Ok(name) = name_node.utf8_text(source_bytes) {
                                        let start = member.start_position().row as u32 + 1;
                                        let end = member.end_position().row as u32 + 1;
                                        let mut sym = SymbolRecord::new(
                                            path.clone(),
                                            name.to_string(),
                                            SymbolKind::Method,
                                            start,
                                            end,
                                        );
                                        if !iface_name.is_empty() {
                                            sym = sym.with_qualified_name(format!(
                                                "{}.{}",
                                                iface_name, name
                                            ));
                                        }
                                        symbols.push(sym);
                                    }
                                }
                            }
                        }
                    }
                }
                "enum_declaration" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        if let Ok(name) = name_node.utf8_text(source_bytes) {
                            symbols.push(SymbolRecord::new(
                                path.clone(),
                                name.to_string(),
                                SymbolKind::Enum,
                                child.start_position().row as u32 + 1,
                                child.end_position().row as u32 + 1,
                            ));
                        }
                    }
                }
                "method_declaration" | "constructor_declaration" => {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        if let Ok(name) = name_node.utf8_text(source_bytes) {
                            let start = child.start_position().row as u32 + 1;
                            let end = child.end_position().row as u32 + 1;
                            let complexity = calculate_node_complexity(&child, source_bytes);
                            let mut sym = SymbolRecord::new(
                                path.clone(),
                                name.to_string(),
                                SymbolKind::Method,
                                start,
                                end,
                            );
                            sym.cyclomatic_complexity = complexity;
                            symbols.push(sym);
                        }
                    }
                }
                "import_declaration" => {
                    if let Ok(text) = child.utf8_text(source_bytes) {
                        let clean = text
                            .replace("import ", "")
                            .replace(';', "")
                            .trim()
                            .to_string();
                        edges.push(DependencyEdge::new(
                            path.clone(),
                            PosixPath::new(clean),
                            EdgeKind::Imports,
                        ));
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    Ok(ExtractedFile {
        record: file_record,
        symbols,
        edges,
    })
}

/// Specialized declarative SQL DDL and DML parser extracting tables, views, procedures, and foreign keys.
fn parse_sql_source(path: &PosixPath, content: &str) -> Result<ExtractedFile> {
    let mut hasher = sha2::Sha256::default();
    sha2::Digest::update(&mut hasher, content.as_bytes());
    let hash = format!("{:x}", sha2::Digest::finalize(hasher));
    let line_count = content.lines().count();
    let file_record = FileRecord::new(path.clone(), Language::Sql, line_count, hash);

    let mut symbols = Vec::new();
    let mut edges = Vec::new();

    for (idx, line) in content.lines().enumerate() {
        let line_num = idx as u32 + 1;
        let trimmed = line.trim();
        let upper = trimmed.to_uppercase();

        if upper.starts_with("CREATE TABLE") {
            let remainder = trimmed["CREATE TABLE".len()..].trim();
            let after_if = if remainder.to_uppercase().starts_with("IF NOT EXISTS") {
                remainder["IF NOT EXISTS".len()..].trim()
            } else {
                remainder
            };
            let table_name = after_if
                .split(|c: char| c.is_whitespace() || c == '(')
                .next()
                .unwrap_or("")
                .trim_matches(&['"', '`', '\''][..]);
            if !table_name.is_empty() {
                symbols.push(
                    SymbolRecord::new(
                        path.clone(),
                        table_name.to_string(),
                        SymbolKind::Struct,
                        line_num,
                        line_num,
                    )
                    .with_qualified_name(format!("table.{}", table_name)),
                );
            }
        } else if upper.starts_with("CREATE VIEW") {
            let remainder = trimmed["CREATE VIEW".len()..].trim();
            let view_name = remainder
                .split(|c: char| c.is_whitespace() || c == '(')
                .next()
                .unwrap_or("")
                .trim_matches(&['"', '`', '\''][..]);
            if !view_name.is_empty() {
                symbols.push(
                    SymbolRecord::new(
                        path.clone(),
                        view_name.to_string(),
                        SymbolKind::Class,
                        line_num,
                        line_num,
                    )
                    .with_qualified_name(format!("view.{}", view_name)),
                );
            }
        } else if upper.starts_with("CREATE PROCEDURE") || upper.starts_with("CREATE FUNCTION") {
            let kw_len = if upper.starts_with("CREATE PROCEDURE") {
                "CREATE PROCEDURE".len()
            } else {
                "CREATE FUNCTION".len()
            };
            let remainder = trimmed[kw_len..].trim();
            let proc_name = remainder
                .split(|c: char| c.is_whitespace() || c == '(')
                .next()
                .unwrap_or("")
                .trim_matches(&['"', '`', '\''][..]);
            if !proc_name.is_empty() {
                symbols.push(
                    SymbolRecord::new(
                        path.clone(),
                        proc_name.to_string(),
                        SymbolKind::Function,
                        line_num,
                        line_num,
                    )
                    .with_qualified_name(format!("routine.{}", proc_name)),
                );
            }
        }

        if upper.contains("REFERENCES ") {
            if let Some(pos) = upper.find("REFERENCES ") {
                let rem = trimmed[pos + "REFERENCES ".len()..].trim();
                let ref_table = rem
                    .split(|c: char| c.is_whitespace() || c == '(')
                    .next()
                    .unwrap_or("")
                    .trim_matches(&['"', '`', '\'', ';'][..]);
                if !ref_table.is_empty() {
                    edges.push(DependencyEdge::new(
                        path.clone(),
                        PosixPath::new(ref_table),
                        EdgeKind::Calls,
                    ));
                }
            }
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
        assert_eq!(res.symbols.len(), 2); // compute_distance, PointTracker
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
        assert_eq!(res.symbols.len(), 2); // execute_command, EngineState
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

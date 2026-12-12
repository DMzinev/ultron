//! Go, C/C++, Java, and declarative SQL AST extractors.

use tree_sitter::Node;
use ultron_core::{
    sha256_hex, DependencyEdge, EdgeKind, FileRecord, Language, PosixPath, SymbolKind, SymbolRecord,
};

use crate::mccabe::calculate_node_complexity;
use crate::{ExtractedFile, Result};

use super::{field_text, node_text};

pub(crate) fn extract_go_node(
    path: &PosixPath,
    child: Node<'_>,
    source_bytes: &[u8],
    symbols: &mut Vec<SymbolRecord>,
    edges: &mut Vec<DependencyEdge>,
) {
    match child.kind() {
        "function_declaration" | "method_declaration" => {
            if let Some(name) = field_text(child, "name", source_bytes) {
                let start = child.start_position().row as u32 + 1;
                let end = child.end_position().row as u32 + 1;
                let kind = if child.kind() == "method_declaration" {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                };
                let mut sym = SymbolRecord::new(path.clone(), name, kind, start, end);
                sym.cyclomatic_complexity = calculate_node_complexity(&child, source_bytes);
                symbols.push(sym);
            }
        }
        "type_declaration" => {
            let mut type_cursor = child.walk();
            for type_child in child.children(&mut type_cursor) {
                if type_child.kind() == "type_spec" {
                    if let Some(name) = field_text(type_child, "name", source_bytes) {
                        let start = type_child.start_position().row as u32 + 1;
                        let end = type_child.end_position().row as u32 + 1;
                        let kind = if type_child
                            .child_by_field_name("type")
                            .is_some_and(|b| b.kind() == "interface_type")
                        {
                            SymbolKind::Interface
                        } else {
                            SymbolKind::Struct
                        };
                        symbols.push(SymbolRecord::new(path.clone(), name, kind, start, end));
                    }
                }
            }
        }
        "import_declaration" => {
            let mut imp_cursor = child.walk();
            for imp_child in child.children(&mut imp_cursor) {
                if let Some(raw) = node_text(imp_child, source_bytes) {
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
    }
}

fn extract_c_cpp_declarator_name<'a>(node: &Node<'a>, source: &'a [u8]) -> Option<&'a str> {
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
                } else {
                    current = current.child(0)?;
                }
            }
        }
    }
}

pub(crate) fn extract_c_cpp_node(
    path: &PosixPath,
    child: Node<'_>,
    source_bytes: &[u8],
    symbols: &mut Vec<SymbolRecord>,
    edges: &mut Vec<DependencyEdge>,
) {
    match child.kind() {
        "function_definition" => {
            let name_opt = child
                .child_by_field_name("declarator")
                .and_then(|decl| extract_c_cpp_declarator_name(&decl, source_bytes));
            if let Some(name) = name_opt {
                let start = child.start_position().row as u32 + 1;
                let end = child.end_position().row as u32 + 1;
                let kind = if name.contains("::") {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                };
                let mut sym = SymbolRecord::new(path.clone(), name.to_string(), kind, start, end);
                sym.cyclomatic_complexity = calculate_node_complexity(&child, source_bytes);
                symbols.push(sym);
            }
        }
        "struct_specifier" | "class_specifier" => {
            if let Some(name) = field_text(child, "name", source_bytes) {
                let kind = if child.kind() == "class_specifier" {
                    SymbolKind::Class
                } else {
                    SymbolKind::Struct
                };
                symbols.push(SymbolRecord::new(
                    path.clone(),
                    name,
                    kind,
                    child.start_position().row as u32 + 1,
                    child.end_position().row as u32 + 1,
                ));
            }
        }
        "preproc_include" => {
            if let Some(raw) = field_text(child, "path", source_bytes) {
                let clean = raw.trim_matches(&['<', '>', '"'][..]);
                edges.push(DependencyEdge::new(
                    path.clone(),
                    PosixPath::new(clean),
                    EdgeKind::Imports,
                ));
            }
        }
        _ => {}
    }
}

pub(crate) fn extract_java_node(
    path: &PosixPath,
    child: Node<'_>,
    source_bytes: &[u8],
    symbols: &mut Vec<SymbolRecord>,
    edges: &mut Vec<DependencyEdge>,
) {
    match child.kind() {
        "class_declaration" | "interface_declaration" => {
            let is_class = child.kind() == "class_declaration";
            let type_name = field_text(child, "name", source_bytes).unwrap_or_default();
            if !type_name.is_empty() {
                symbols.push(SymbolRecord::new(
                    path.clone(),
                    type_name.clone(),
                    if is_class {
                        SymbolKind::Class
                    } else {
                        SymbolKind::Interface
                    },
                    child.start_position().row as u32 + 1,
                    child.end_position().row as u32 + 1,
                ));
            }
            if let Some(body) = child.child_by_field_name("body") {
                let mut body_cursor = body.walk();
                for member in body.children(&mut body_cursor) {
                    let is_method = member.kind() == "method_declaration"
                        || (is_class && member.kind() == "constructor_declaration");
                    if is_method {
                        if let Some(name) = field_text(member, "name", source_bytes) {
                            let mut sym = SymbolRecord::new(
                                path.clone(),
                                name.clone(),
                                SymbolKind::Method,
                                member.start_position().row as u32 + 1,
                                member.end_position().row as u32 + 1,
                            );
                            if !type_name.is_empty() {
                                sym = sym.with_qualified_name(format!("{type_name}.{name}"));
                            }
                            if is_class {
                                sym.cyclomatic_complexity =
                                    calculate_node_complexity(&member, source_bytes);
                            }
                            symbols.push(sym);
                        }
                    }
                }
            }
        }
        "enum_declaration" => {
            if let Some(name) = field_text(child, "name", source_bytes) {
                symbols.push(SymbolRecord::new(
                    path.clone(),
                    name,
                    SymbolKind::Enum,
                    child.start_position().row as u32 + 1,
                    child.end_position().row as u32 + 1,
                ));
            }
        }
        "method_declaration" | "constructor_declaration" => {
            if let Some(name) = field_text(child, "name", source_bytes) {
                let mut sym = SymbolRecord::new(
                    path.clone(),
                    name,
                    SymbolKind::Method,
                    child.start_position().row as u32 + 1,
                    child.end_position().row as u32 + 1,
                );
                sym.cyclomatic_complexity = calculate_node_complexity(&child, source_bytes);
                symbols.push(sym);
            }
        }
        "import_declaration" => {
            if let Some(text) = node_text(child, source_bytes) {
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
    }
}

/// Declarative SQL DDL/DML parser extracting tables, views, routines, and foreign keys.
pub(crate) fn parse_sql_source(path: &PosixPath, content: &str) -> Result<ExtractedFile> {
    let hash = sha256_hex(content.as_bytes());
    let file_record = FileRecord::new(path.clone(), Language::Sql, content.lines().count(), hash);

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
            let table_name = extract_sql_ident(after_if);
            if !table_name.is_empty() {
                symbols.push(
                    SymbolRecord::new(
                        path.clone(),
                        table_name.to_string(),
                        SymbolKind::Struct,
                        line_num,
                        line_num,
                    )
                    .with_qualified_name(format!("table.{table_name}")),
                );
            }
        } else if upper.starts_with("CREATE VIEW") {
            let view_name = extract_sql_ident(trimmed["CREATE VIEW".len()..].trim());
            if !view_name.is_empty() {
                symbols.push(
                    SymbolRecord::new(
                        path.clone(),
                        view_name.to_string(),
                        SymbolKind::Class,
                        line_num,
                        line_num,
                    )
                    .with_qualified_name(format!("view.{view_name}")),
                );
            }
        } else if upper.starts_with("CREATE PROCEDURE") || upper.starts_with("CREATE FUNCTION") {
            let kw_len = if upper.starts_with("CREATE PROCEDURE") {
                "CREATE PROCEDURE".len()
            } else {
                "CREATE FUNCTION".len()
            };
            let proc_name = extract_sql_ident(trimmed[kw_len..].trim());
            if !proc_name.is_empty() {
                symbols.push(
                    SymbolRecord::new(
                        path.clone(),
                        proc_name.to_string(),
                        SymbolKind::Function,
                        line_num,
                        line_num,
                    )
                    .with_qualified_name(format!("routine.{proc_name}")),
                );
            }
        }

        if let Some(pos) = upper.find("REFERENCES ") {
            let ref_table = extract_sql_ident(trimmed[pos + "REFERENCES ".len()..].trim());
            if !ref_table.is_empty() {
                edges.push(DependencyEdge::new(
                    path.clone(),
                    PosixPath::new(ref_table),
                    EdgeKind::Calls,
                ));
            }
        }
    }

    Ok(ExtractedFile {
        record: file_record,
        symbols,
        edges,
    })
}

fn extract_sql_ident(raw: &str) -> &str {
    raw.split(|c: char| c.is_whitespace() || c == '(')
        .next()
        .unwrap_or("")
        .trim_matches(&['"', '`', '\'', ';'][..])
}

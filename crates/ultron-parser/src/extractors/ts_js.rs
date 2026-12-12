//! TypeScript and JavaScript Tree-sitter AST symbol and import extractor.

use tree_sitter::Node;
use ultron_core::{
    DependencyEdge, EdgeKind, Parameter, PosixPath, Signature, SymbolKind, SymbolRecord,
};

use super::{build_fn_symbol, build_type_symbol, field_text, has_child_kind, node_text};

fn clean_ts_type(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim_start_matches(':').trim().to_string())
        .filter(|s| !s.is_empty())
}

fn extract_ts_parameters(fn_node: Node<'_>, source: &[u8]) -> Vec<Parameter> {
    let Some(params_node) = fn_node.child_by_field_name("parameters") else {
        return Vec::new();
    };
    let mut params = Vec::new();
    let mut cursor = params_node.walk();
    for child in params_node.children(&mut cursor) {
        match child.kind() {
            "required_parameter" | "optional_parameter" => {
                let pattern = child.child_by_field_name("pattern");
                let is_variadic = pattern.is_some_and(|p| p.kind() == "rest_pattern");
                let name = pattern
                    .and_then(|p| node_text(p, source))
                    .map(|s| s.trim().trim_start_matches("...").to_string())
                    .unwrap_or_default();
                let default_value = field_text(child, "value", source).or_else(|| {
                    if child.kind() == "optional_parameter" {
                        Some("undefined".to_string())
                    } else {
                        None
                    }
                });
                if !name.is_empty() {
                    params.push(Parameter {
                        name,
                        type_annotation: clean_ts_type(field_text(child, "type", source)),
                        default_value,
                        is_variadic,
                    });
                }
            }
            "identifier" => {
                if let Some(name) = node_text(child, source) {
                    params.push(Parameter {
                        name: name.trim().to_string(),
                        type_annotation: None,
                        default_value: None,
                        is_variadic: false,
                    });
                }
            }
            "assignment_pattern" => {
                if let Some(name) = field_text(child, "left", source) {
                    params.push(Parameter {
                        name,
                        type_annotation: None,
                        default_value: field_text(child, "right", source),
                        is_variadic: false,
                    });
                }
            }
            "rest_pattern" => {
                let name = node_text(child, source)
                    .unwrap_or("")
                    .trim()
                    .trim_start_matches("...")
                    .to_string();
                if !name.is_empty() {
                    params.push(Parameter {
                        name,
                        type_annotation: None,
                        default_value: None,
                        is_variadic: true,
                    });
                }
            }
            _ => {}
        }
    }
    params
}

fn is_ts_private(node: Node<'_>, source: &[u8]) -> bool {
    let mut cursor = node.walk();
    let found = node.children(&mut cursor).any(|c| {
        c.kind() == "accessibility_modifier"
            && node_text(c, source).is_some_and(|t| {
                let trimmed = t.trim();
                trimmed == "private" || trimmed == "protected"
            })
    });
    found
}

fn extract_ts_function(
    path: &PosixPath,
    node: Node<'_>,
    name: String,
    kind: SymbolKind,
    qualified_name: Option<String>,
    is_public: bool,
    source: &[u8],
) -> SymbolRecord {
    let is_async = has_child_kind(node, "async");
    let parameters = extract_ts_parameters(node, source);
    let return_type = clean_ts_type(field_text(node, "return_type", source));
    let sig = Signature {
        name: name.clone(),
        parameters,
        return_type,
        is_async,
        is_public,
    };
    build_fn_symbol(path, node, name, kind, qualified_name, sig, source)
}

pub(crate) fn extract_ts_node(
    path: &PosixPath,
    node: Node<'_>,
    exported: bool,
    source: &[u8],
    symbols: &mut Vec<SymbolRecord>,
    edges: &mut Vec<DependencyEdge>,
) {
    match node.kind() {
        "export_statement" => {
            if let Some(decl) = node.child_by_field_name("declaration") {
                extract_ts_node(path, decl, true, source, symbols, edges);
            } else {
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    if matches!(
                        child.kind(),
                        "function_declaration"
                            | "class_declaration"
                            | "lexical_declaration"
                            | "interface_declaration"
                            | "type_alias_declaration"
                            | "enum_declaration"
                    ) {
                        extract_ts_node(path, child, true, source, symbols, edges);
                    }
                }
            }
        }
        "function_declaration" => {
            if let Some(name) = field_text(node, "name", source) {
                symbols.push(extract_ts_function(
                    path,
                    node,
                    name,
                    SymbolKind::Function,
                    None,
                    exported,
                    source,
                ));
            }
        }
        "lexical_declaration" | "variable_declaration" => {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() == "variable_declarator" {
                    if let (Some(name), Some(val)) = (
                        field_text(child, "name", source),
                        child.child_by_field_name("value"),
                    ) {
                        if matches!(
                            val.kind(),
                            "arrow_function" | "function_expression" | "function"
                        ) {
                            symbols.push(extract_ts_function(
                                path,
                                val,
                                name,
                                SymbolKind::Function,
                                None,
                                exported,
                                source,
                            ));
                        }
                    }
                }
            }
        }
        "class_declaration" => {
            if let Some(class_name) = field_text(node, "name", source) {
                symbols.push(build_type_symbol(
                    path,
                    node,
                    class_name.clone(),
                    SymbolKind::Class,
                    exported,
                ));
                if let Some(body) = node.child_by_field_name("body") {
                    let mut bcursor = body.walk();
                    for member in body.children(&mut bcursor) {
                        if member.kind() == "method_definition" {
                            if let Some(method_name) = field_text(member, "name", source) {
                                let is_pub = !is_ts_private(member, source) && exported;
                                let mut sym = extract_ts_function(
                                    path,
                                    member,
                                    method_name.clone(),
                                    SymbolKind::Method,
                                    Some(format!("{class_name}.{method_name}")),
                                    !is_ts_private(member, source),
                                    source,
                                );
                                sym.is_exported = is_pub;
                                symbols.push(sym);
                            }
                        }
                    }
                }
            }
        }
        "interface_declaration" | "type_alias_declaration" | "enum_declaration" => {
            if let Some(name) = field_text(node, "name", source) {
                let kind = match node.kind() {
                    "interface_declaration" => SymbolKind::Interface,
                    "enum_declaration" => SymbolKind::Enum,
                    _ => SymbolKind::TypeAlias,
                };
                symbols.push(build_type_symbol(path, node, name, kind, exported));
            }
        }
        "import_statement" => {
            if let Some(text) = node_text(node, source) {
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
    }
}

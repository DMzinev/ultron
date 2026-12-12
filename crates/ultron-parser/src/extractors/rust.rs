//! Rust Tree-sitter AST symbol and import extractor.

use tree_sitter::Node;
use ultron_core::{
    DependencyEdge, EdgeKind, Parameter, PosixPath, Signature, SymbolKind, SymbolRecord,
};

use super::{build_fn_symbol, build_type_symbol, field_text, has_child_kind, node_text};

fn extract_rust_parameters(fn_node: Node<'_>, source: &[u8]) -> Vec<Parameter> {
    let Some(params_node) = fn_node.child_by_field_name("parameters") else {
        return Vec::new();
    };
    let mut params = Vec::new();
    let mut cursor = params_node.walk();
    for child in params_node.children(&mut cursor) {
        match child.kind() {
            "self_parameter" => {
                if let Some(raw) = node_text(child, source) {
                    params.push(Parameter {
                        name: raw.trim().to_string(),
                        type_annotation: None,
                        default_value: None,
                        is_variadic: false,
                    });
                }
            }
            "parameter" => {
                let name = field_text(child, "pattern", source).unwrap_or_default();
                if !name.is_empty() {
                    params.push(Parameter {
                        name,
                        type_annotation: field_text(child, "type", source),
                        default_value: None,
                        is_variadic: false,
                    });
                }
            }
            "variadic_parameter" => {
                let name = field_text(child, "pattern", source).unwrap_or_else(|| "...".into());
                params.push(Parameter {
                    name,
                    type_annotation: field_text(child, "type", source),
                    default_value: None,
                    is_variadic: true,
                });
            }
            _ => {}
        }
    }
    params
}

fn is_rust_async(fn_node: Node<'_>, source: &[u8]) -> bool {
    let mut cursor = fn_node.walk();
    let found = fn_node.children(&mut cursor).any(|c| {
        c.kind() == "async"
            || (c.kind() == "function_modifiers"
                && node_text(c, source)
                    .is_some_and(|t| t.split_whitespace().any(|tok| tok == "async")))
    });
    found
}

fn extract_rust_function(
    path: &PosixPath,
    node: Node<'_>,
    kind: SymbolKind,
    qualified_name: Option<String>,
    source: &[u8],
) -> Option<SymbolRecord> {
    let name = field_text(node, "name", source)?;
    let is_public = has_child_kind(node, "visibility_modifier");
    let is_async = is_rust_async(node, source);
    let parameters = extract_rust_parameters(node, source);
    let return_type = field_text(node, "return_type", source)
        .map(|s| s.trim_start_matches("->").trim().to_string())
        .filter(|s| !s.is_empty());

    let sig = Signature {
        name: name.clone(),
        parameters,
        return_type,
        is_async,
        is_public,
    };
    Some(build_fn_symbol(
        path,
        node,
        name,
        kind,
        qualified_name,
        sig,
        source,
    ))
}

pub(crate) fn extract_rust_block(
    path: &PosixPath,
    container: Node<'_>,
    source: &[u8],
    symbols: &mut Vec<SymbolRecord>,
    edges: &mut Vec<DependencyEdge>,
) {
    let mut cursor = container.walk();
    for child in container.children(&mut cursor) {
        match child.kind() {
            "function_item" => {
                if let Some(sym) =
                    extract_rust_function(path, child, SymbolKind::Function, None, source)
                {
                    symbols.push(sym);
                }
            }
            "struct_item" | "trait_item" | "enum_item" => {
                if let Some(name) = field_text(child, "name", source) {
                    let kind = match child.kind() {
                        "trait_item" => SymbolKind::Trait,
                        "enum_item" => SymbolKind::Enum,
                        _ => SymbolKind::Struct,
                    };
                    let is_pub = has_child_kind(child, "visibility_modifier");
                    symbols.push(build_type_symbol(path, child, name, kind, is_pub));
                }
            }
            "impl_item" => {
                let impl_type = field_text(child, "type", source)
                    .map(|t| t.split('<').next().unwrap_or(&t).trim().to_string());
                if let Some(body) = child.child_by_field_name("body") {
                    let mut body_cursor = body.walk();
                    for member in body.children(&mut body_cursor) {
                        if member.kind() == "function_item" {
                            let qname = impl_type.as_deref().and_then(|ty| {
                                field_text(member, "name", source).map(|n| format!("{ty}.{n}"))
                            });
                            if let Some(sym) = extract_rust_function(
                                path,
                                member,
                                SymbolKind::Method,
                                qname,
                                source,
                            ) {
                                symbols.push(sym);
                            }
                        }
                    }
                }
            }
            "mod_item" => {
                if let Some(body) = child.child_by_field_name("body") {
                    extract_rust_block(path, body, source, symbols, edges);
                }
            }
            "use_declaration" => {
                if let Some(text) = node_text(child, source) {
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
        }
    }
}

//! Python Tree-sitter AST symbol and import extractor.

use tree_sitter::Node;
use ultron_core::{
    DependencyEdge, EdgeKind, Parameter, PosixPath, Signature, SymbolKind, SymbolRecord,
};

use super::{build_fn_symbol, build_type_symbol, field_text, has_child_kind, node_text};

fn extract_python_param_name_and_variadic(node: Node<'_>, source: &[u8]) -> (String, bool) {
    match node.kind() {
        "list_splat_pattern" | "dictionary_splat_pattern" => {
            let mut cursor = node.walk();
            let inner = node
                .children(&mut cursor)
                .find(|c| c.kind() == "identifier")
                .and_then(|c| node_text(c, source))
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|| node_text(node, source).unwrap_or("").trim().to_string());
            (inner, true)
        }
        _ => (
            node_text(node, source)
                .unwrap_or("")
                .trim()
                .trim_start_matches('*')
                .to_string(),
            false,
        ),
    }
}

fn extract_python_parameters(fn_node: Node<'_>, source: &[u8]) -> Vec<Parameter> {
    let Some(params_node) = fn_node.child_by_field_name("parameters") else {
        return Vec::new();
    };
    let mut params = Vec::new();
    let mut cursor = params_node.walk();
    for child in params_node.children(&mut cursor) {
        match child.kind() {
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
            "list_splat_pattern" | "dictionary_splat_pattern" => {
                let (name, is_variadic) = extract_python_param_name_and_variadic(child, source);
                if !name.is_empty() {
                    params.push(Parameter {
                        name,
                        type_annotation: None,
                        default_value: None,
                        is_variadic,
                    });
                }
            }
            "default_parameter" => {
                if let Some(name) = field_text(child, "name", source) {
                    params.push(Parameter {
                        name,
                        type_annotation: None,
                        default_value: field_text(child, "value", source),
                        is_variadic: false,
                    });
                }
            }
            "typed_parameter" => {
                let mut pcursor = child.walk();
                let mut name = String::new();
                let mut is_variadic = false;
                for sub in child.children(&mut pcursor) {
                    match sub.kind() {
                        "identifier" | "list_splat_pattern" | "dictionary_splat_pattern" => {
                            let (n, v) = extract_python_param_name_and_variadic(sub, source);
                            name = n;
                            is_variadic = v;
                            break;
                        }
                        _ => {}
                    }
                }
                let type_annotation = field_text(child, "type", source);
                if !name.is_empty() {
                    params.push(Parameter {
                        name,
                        type_annotation,
                        default_value: None,
                        is_variadic,
                    });
                }
            }
            "typed_default_parameter" => {
                if let Some(name) = field_text(child, "name", source) {
                    params.push(Parameter {
                        name,
                        type_annotation: field_text(child, "type", source),
                        default_value: field_text(child, "value", source),
                        is_variadic: false,
                    });
                }
            }
            _ => {}
        }
    }
    params
}

fn extract_python_function(
    path: &PosixPath,
    node: Node<'_>,
    kind: SymbolKind,
    qualified_name: Option<String>,
    source: &[u8],
) -> Option<SymbolRecord> {
    let name = field_text(node, "name", source)?;
    let is_async = has_child_kind(node, "async");
    let is_public = !name.starts_with('_');
    let parameters = extract_python_parameters(node, source);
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

fn unwrap_python_decorated(node: Node<'_>) -> Node<'_> {
    if node.kind() == "decorated_definition" {
        node.child_by_field_name("definition").unwrap_or(node)
    } else {
        node
    }
}

pub(crate) fn extract_python_node(
    path: &PosixPath,
    raw_node: Node<'_>,
    source: &[u8],
    symbols: &mut Vec<SymbolRecord>,
    edges: &mut Vec<DependencyEdge>,
) {
    let node = unwrap_python_decorated(raw_node);
    match node.kind() {
        "function_definition" => {
            if let Some(sym) =
                extract_python_function(path, node, SymbolKind::Function, None, source)
            {
                symbols.push(sym);
            }
        }
        "class_definition" => {
            if let Some(class_name) = field_text(node, "name", source) {
                let is_pub = !class_name.starts_with('_');
                symbols.push(build_type_symbol(
                    path,
                    node,
                    class_name.clone(),
                    SymbolKind::Class,
                    is_pub,
                ));
                if let Some(body) = node.child_by_field_name("body") {
                    let mut bcursor = body.walk();
                    for member_raw in body.children(&mut bcursor) {
                        let member = unwrap_python_decorated(member_raw);
                        if member.kind() == "function_definition" {
                            let qname = field_text(member, "name", source)
                                .map(|m| format!("{class_name}.{m}"));
                            if let Some(sym) = extract_python_function(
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
        }
        "import_statement" | "import_from_statement" => {
            if let Some(text) = node_text(node, source) {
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

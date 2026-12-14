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

fn extract_python_imported_names(
    node: Node<'_>,
    module_node: Option<Node<'_>>,
    source: &[u8],
) -> Vec<String> {
    let mod_id = module_node.map(|m| m.id());
    let mut names = Vec::new();
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if Some(child.id()) == mod_id {
            continue;
        }
        match child.kind() {
            "dotted_name" => {
                if let Some(txt) = node_text(child, source) {
                    let clean = txt.trim().replace('.', "/");
                    if !clean.is_empty() {
                        names.push(clean);
                    }
                }
            }
            "aliased_import" => {
                if let Some(name) = field_text(child, "name", source) {
                    let clean = name.replace('.', "/");
                    if !clean.is_empty() {
                        names.push(clean);
                    }
                }
            }
            _ => {}
        }
    }
    names
}

fn push_python_import_edges(
    path: &PosixPath,
    node: Node<'_>,
    source: &[u8],
    edges: &mut Vec<DependencyEdge>,
) {
    if node.kind() == "import_statement" {
        for mod_path in extract_python_imported_names(node, None, source) {
            edges.push(DependencyEdge::new(
                path.clone(),
                PosixPath::new(mod_path),
                EdgeKind::Imports,
            ));
        }
        return;
    }

    let Some(module_node) = node.child_by_field_name("module_name") else {
        return;
    };
    let imported = extract_python_imported_names(node, Some(module_node), source);

    if module_node.kind() == "relative_import" {
        let mut dots = 0usize;
        let mut sub_mod: Option<String> = None;
        let mut rcursor = module_node.walk();
        for child in module_node.named_children(&mut rcursor) {
            match child.kind() {
                "import_prefix" => {
                    dots = node_text(child, source)
                        .map(|t| t.chars().filter(|&c| c == '.').count())
                        .unwrap_or(1);
                }
                "dotted_name" => {
                    if let Some(txt) = node_text(child, source) {
                        let clean = txt.trim().replace('.', "/");
                        if !clean.is_empty() {
                            sub_mod = Some(clean);
                        }
                    }
                }
                _ => {}
            }
        }

        let mut base_parts: Vec<String> = path
            .parent()
            .map(|p| {
                p.as_str()
                    .split('/')
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        for _ in 0..dots.saturating_sub(1) {
            base_parts.pop();
        }
        let base_prefix = base_parts.join("/");

        if let Some(ref sub) = sub_mod {
            let joined = if base_prefix.is_empty() {
                sub.clone()
            } else {
                format!("{base_prefix}/{sub}")
            };
            edges.push(DependencyEdge::new(
                path.clone(),
                PosixPath::new(format!("@rel:{joined}")),
                EdgeKind::Imports,
            ));
            for ident in imported {
                edges.push(DependencyEdge::new(
                    path.clone(),
                    PosixPath::new(format!("@rel:{joined}/{ident}")),
                    EdgeKind::Imports,
                ));
            }
        } else {
            for ident in imported {
                let joined = if base_prefix.is_empty() {
                    ident
                } else {
                    format!("{base_prefix}/{ident}")
                };
                edges.push(DependencyEdge::new(
                    path.clone(),
                    PosixPath::new(format!("@rel:{joined}")),
                    EdgeKind::Imports,
                ));
            }
        }
        return;
    }

    if let Some(mod_text) = node_text(module_node, source) {
        let base = mod_text.trim().replace('.', "/");
        if !base.is_empty() {
            edges.push(DependencyEdge::new(
                path.clone(),
                PosixPath::new(&base),
                EdgeKind::Imports,
            ));
            for ident in imported {
                edges.push(DependencyEdge::new(
                    path.clone(),
                    PosixPath::new(format!("{base}/{ident}")),
                    EdgeKind::Imports,
                ));
            }
        }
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
            push_python_import_edges(path, node, source, edges);
        }
        _ => {}
    }
}

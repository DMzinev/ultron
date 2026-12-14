//! Rust Tree-sitter AST symbol and import extractor.

use std::collections::HashSet;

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

fn collect_use_paths(node: Node<'_>, prefix: &[String], source: &[u8], out: &mut Vec<Vec<String>>) {
    match node.kind() {
        "identifier" | "crate" | "super" | "metavariable" => {
            if let Some(txt) = node_text(node, source) {
                let seg = txt.trim().to_string();
                if !seg.is_empty() {
                    let mut full = prefix.to_vec();
                    full.push(seg);
                    out.push(full);
                }
            }
        }
        "self" => {
            if prefix.is_empty() {
                out.push(vec!["self".to_string()]);
            } else {
                // `use crate::foo::{self, Bar}` -> `self` means `crate::foo` itself.
                out.push(prefix.to_vec());
            }
        }
        "scoped_identifier" => {
            let mut next_prefix = prefix.to_vec();
            if let Some(path_node) = node.child_by_field_name("path") {
                let mut temp = Vec::new();
                collect_use_paths(path_node, &[], source, &mut temp);
                if let Some(segs) = temp.into_iter().next() {
                    next_prefix.extend(segs);
                }
            }
            if let Some(name_node) = node.child_by_field_name("name") {
                collect_use_paths(name_node, &next_prefix, source, out);
            } else if !next_prefix.is_empty() {
                out.push(next_prefix);
            }
        }
        "scoped_use_list" => {
            let mut next_prefix = prefix.to_vec();
            if let Some(path_node) = node.child_by_field_name("path") {
                let mut temp = Vec::new();
                collect_use_paths(path_node, &[], source, &mut temp);
                if let Some(segs) = temp.into_iter().next() {
                    next_prefix.extend(segs);
                }
            }
            if let Some(list_node) = node.child_by_field_name("list") {
                collect_use_paths(list_node, &next_prefix, source, out);
            }
        }
        "use_list" => {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.is_named() {
                    collect_use_paths(child, prefix, source, out);
                }
            }
        }
        "use_as_clause" => {
            if let Some(path_node) = node.child_by_field_name("path") {
                collect_use_paths(path_node, prefix, source, out);
            }
        }
        "use_wildcard" => {
            let mut cursor = node.walk();
            let mut had_inner = false;
            for child in node.children(&mut cursor) {
                if child.is_named() {
                    had_inner = true;
                    collect_use_paths(child, prefix, source, out);
                }
            }
            if !had_inner && !prefix.is_empty() {
                out.push(prefix.to_vec());
            }
        }
        _ => {}
    }
}

fn is_barrel_file(path: &PosixPath) -> bool {
    let p = path.as_str();
    p == "lib.rs" || p == "mod.rs" || p.ends_with("/lib.rs") || p.ends_with("/mod.rs")
}

fn is_crate_root_file(path: &PosixPath) -> bool {
    let p = path.as_str();
    p == "lib.rs" || p == "src/lib.rs" || p.ends_with("/src/lib.rs")
}

fn is_child_reexport(
    segs: &[String],
    declared_mods: &HashSet<String>,
    is_crate_root: bool,
) -> bool {
    match segs {
        [first, ..] if declared_mods.contains(first) => true,
        [first, second, ..] if first == "self" && declared_mods.contains(second) => true,
        [first, second, ..]
            if is_crate_root && first == "crate" && declared_mods.contains(second) =>
        {
            true
        }
        _ => false,
    }
}

pub(crate) fn extract_rust_block(
    path: &PosixPath,
    container: Node<'_>,
    source: &[u8],
    symbols: &mut Vec<SymbolRecord>,
    edges: &mut Vec<DependencyEdge>,
) {
    extract_rust_block_at_depth(path, container, 0, source, symbols, edges);
}

fn extract_rust_block_at_depth(
    path: &PosixPath,
    container: Node<'_>,
    inline_mod_depth: usize,
    source: &[u8],
    symbols: &mut Vec<SymbolRecord>,
    edges: &mut Vec<DependencyEdge>,
) {
    let mut declared_mods = HashSet::new();
    if inline_mod_depth == 0 {
        let mut scan_cursor = container.walk();
        for child in container.children(&mut scan_cursor) {
            if child.kind() == "mod_item" && child.child_by_field_name("body").is_none() {
                if let Some(name) = field_text(child, "name", source) {
                    declared_mods.insert(name);
                }
            }
        }
    }

    let barrel = is_barrel_file(path);
    let crate_root = is_crate_root_file(path);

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
                    extract_rust_block_at_depth(
                        path,
                        body,
                        inline_mod_depth + 1,
                        source,
                        symbols,
                        edges,
                    );
                }
            }
            "use_declaration" => {
                let Some(arg) = child.child_by_field_name("argument") else {
                    continue;
                };
                let is_pub_use = has_child_kind(child, "visibility_modifier");
                let mut paths = Vec::new();
                collect_use_paths(arg, &[], source, &mut paths);

                for mut segs in paths {
                    if segs.is_empty() {
                        continue;
                    }

                    // Unwind `super::` hops through inline `mod` nesting first.
                    let super_count = segs.iter().take_while(|s| s.as_str() == "super").count();
                    if super_count > 0 {
                        if super_count <= inline_mod_depth {
                            continue;
                        }
                        segs = segs.into_iter().skip(inline_mod_depth).collect();
                    } else if inline_mod_depth > 0
                        && segs.first().is_some_and(|s| s.as_str() == "self")
                    {
                        continue;
                    }

                    if inline_mod_depth == 0
                        && barrel
                        && is_pub_use
                        && is_child_reexport(&segs, &declared_mods, crate_root)
                    {
                        continue;
                    }

                    edges.push(DependencyEdge::new(
                        path.clone(),
                        PosixPath::new(segs.join("/")),
                        EdgeKind::Imports,
                    ));
                }
            }
            _ => {}
        }
    }
}

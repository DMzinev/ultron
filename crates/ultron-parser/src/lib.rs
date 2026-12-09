//! Universal Tree-Sitter AST Engine for Ultron.

pub mod error;
pub mod mccabe;
pub mod registry;
pub mod resolver;
pub mod scanner;
pub mod symbol_table;

use petgraph::visit::EdgeRef;
use std::path::Path;
use tree_sitter::Node;
use ultron_core::{
    DependencyEdge, EdgeKind, FileRecord, Language, Parameter, PosixPath, Signature, SymbolKind,
    SymbolRecord, SystemGraph,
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

fn node_text<'a>(node: Node<'a>, source: &'a [u8]) -> Option<&'a str> {
    node.utf8_text(source).ok()
}

fn field_text(node: Node<'_>, field: &str, source: &[u8]) -> Option<String> {
    node.child_by_field_name(field)
        .and_then(|n| node_text(n, source))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn has_child_kind(node: Node<'_>, kind: &str) -> bool {
    let mut cursor = node.walk();
    let found = node.children(&mut cursor).any(|c| c.kind() == kind);
    found
}

fn build_fn_symbol(
    path: &PosixPath,
    node: Node<'_>,
    name: String,
    kind: SymbolKind,
    qualified_name: Option<String>,
    signature: Signature,
    source: &[u8],
) -> SymbolRecord {
    let start = node.start_position().row as u32 + 1;
    let end = node.end_position().row as u32 + 1;
    let is_exported = signature.is_public;
    let mut sym = SymbolRecord::new(path.clone(), name, kind, start, end);
    sym.cyclomatic_complexity = calculate_node_complexity(&node, source);
    sym.is_exported = is_exported;
    sym.signature = Some(signature);
    if let Some(qname) = qualified_name {
        sym = sym.with_qualified_name(qname);
    }
    sym
}

fn build_type_symbol(
    path: &PosixPath,
    node: Node<'_>,
    name: String,
    kind: SymbolKind,
    is_exported: bool,
) -> SymbolRecord {
    let mut sym = SymbolRecord::new(
        path.clone(),
        name,
        kind,
        node.start_position().row as u32 + 1,
        node.end_position().row as u32 + 1,
    );
    sym.is_exported = is_exported;
    sym
}

// --- Rust AST extraction ---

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

fn extract_rust_block(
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

// --- Python AST extraction ---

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

fn extract_python_node(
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

// --- TypeScript / JavaScript AST extraction ---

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

fn extract_ts_node(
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

    if language == Language::Rust {
        extract_rust_block(path, root, source_bytes, &mut symbols, &mut edges);
        return Ok(ExtractedFile {
            record: file_record,
            symbols,
            edges,
        });
    }

    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        match language {
            Language::Python => {
                extract_python_node(path, child, source_bytes, &mut symbols, &mut edges);
            }
            Language::JavaScript | Language::TypeScript => {
                extract_ts_node(path, child, false, source_bytes, &mut symbols, &mut edges);
            }
            Language::Go => match child.kind() {
                "function_declaration" => {
                    if let Some(name) = field_text(child, "name", source_bytes) {
                        let start = child.start_position().row as u32 + 1;
                        let end = child.end_position().row as u32 + 1;
                        let complexity = calculate_node_complexity(&child, source_bytes);
                        let mut sym =
                            SymbolRecord::new(path.clone(), name, SymbolKind::Function, start, end);
                        sym.cyclomatic_complexity = complexity;
                        symbols.push(sym);
                    }
                }
                "method_declaration" => {
                    if let Some(name) = field_text(child, "name", source_bytes) {
                        let start = child.start_position().row as u32 + 1;
                        let end = child.end_position().row as u32 + 1;
                        let complexity = calculate_node_complexity(&child, source_bytes);
                        let mut sym =
                            SymbolRecord::new(path.clone(), name, SymbolKind::Method, start, end);
                        sym.cyclomatic_complexity = complexity;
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
                                symbols.push(SymbolRecord::new(
                                    path.clone(),
                                    name,
                                    kind,
                                    start,
                                    end,
                                ));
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
            },
            Language::C | Language::Cpp => match child.kind() {
                "function_definition" => {
                    let name_opt = child
                        .child_by_field_name("declarator")
                        .and_then(|decl| extract_c_cpp_declarator_name(&decl, source_bytes));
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
                    if let Some(name) = field_text(child, "name", source_bytes) {
                        let start = child.start_position().row as u32 + 1;
                        let end = child.end_position().row as u32 + 1;
                        let kind = if child.kind() == "class_specifier" {
                            SymbolKind::Class
                        } else {
                            SymbolKind::Struct
                        };
                        symbols.push(SymbolRecord::new(path.clone(), name, kind, start, end));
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
            },
            Language::Java => match child.kind() {
                "class_declaration" => {
                    let class_name = field_text(child, "name", source_bytes).unwrap_or_default();
                    if !class_name.is_empty() {
                        symbols.push(SymbolRecord::new(
                            path.clone(),
                            class_name.clone(),
                            SymbolKind::Class,
                            child.start_position().row as u32 + 1,
                            child.end_position().row as u32 + 1,
                        ));
                    }
                    if let Some(body) = child.child_by_field_name("body") {
                        let mut body_cursor = body.walk();
                        for member in body.children(&mut body_cursor) {
                            if member.kind() == "method_declaration"
                                || member.kind() == "constructor_declaration"
                            {
                                if let Some(name) = field_text(member, "name", source_bytes) {
                                    let start = member.start_position().row as u32 + 1;
                                    let end = member.end_position().row as u32 + 1;
                                    let complexity =
                                        calculate_node_complexity(&member, source_bytes);
                                    let mut sym = SymbolRecord::new(
                                        path.clone(),
                                        name.clone(),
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
                "interface_declaration" => {
                    let iface_name = field_text(child, "name", source_bytes).unwrap_or_default();
                    if !iface_name.is_empty() {
                        symbols.push(SymbolRecord::new(
                            path.clone(),
                            iface_name.clone(),
                            SymbolKind::Interface,
                            child.start_position().row as u32 + 1,
                            child.end_position().row as u32 + 1,
                        ));
                    }
                    if let Some(body) = child.child_by_field_name("body") {
                        let mut body_cursor = body.walk();
                        for member in body.children(&mut body_cursor) {
                            if member.kind() == "method_declaration" {
                                if let Some(name) = field_text(member, "name", source_bytes) {
                                    let start = member.start_position().row as u32 + 1;
                                    let end = member.end_position().row as u32 + 1;
                                    let mut sym = SymbolRecord::new(
                                        path.clone(),
                                        name.clone(),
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
                        let start = child.start_position().row as u32 + 1;
                        let end = child.end_position().row as u32 + 1;
                        let complexity = calculate_node_complexity(&child, source_bytes);
                        let mut sym =
                            SymbolRecord::new(path.clone(), name, SymbolKind::Method, start, end);
                        sym.cyclomatic_complexity = complexity;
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
        assert_eq!(res.symbols.len(), 3); // compute_distance, PointTracker, PointTracker.__init__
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

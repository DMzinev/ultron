//! Language-specific Tree-sitter AST extractors for Ultron Parser.

pub(crate) mod c_like;
pub(crate) mod python;
pub(crate) mod rust;
pub(crate) mod ts_js;

use tree_sitter::Node;
use ultron_core::{PosixPath, Signature, SymbolKind, SymbolRecord};

use crate::mccabe::calculate_node_complexity;

pub(crate) fn node_text<'a>(node: Node<'a>, source: &'a [u8]) -> Option<&'a str> {
    node.utf8_text(source).ok()
}

pub(crate) fn field_text(node: Node<'_>, field: &str, source: &[u8]) -> Option<String> {
    node.child_by_field_name(field)
        .and_then(|n| node_text(n, source))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(crate) fn has_child_kind(node: Node<'_>, kind: &str) -> bool {
    let mut cursor = node.walk();
    let found = node.children(&mut cursor).any(|c| c.kind() == kind);
    found
}

pub(crate) fn build_fn_symbol(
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

pub(crate) fn build_type_symbol(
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

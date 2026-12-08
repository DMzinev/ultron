//! Deterministic Cyclomatic & Cognitive complexity counter via Tree-Sitter AST inspection.

use tree_sitter::Node;

/// Calculate cyclomatic complexity from an AST node by counting decision points.
pub fn calculate_node_complexity(node: &Node, source: &[u8]) -> u32 {
    let mut complexity = 1;
    let mut stack = vec![*node];

    while let Some(current) = stack.pop() {
        let kind = current.kind();

        match kind {
            // Decision branching in Python, JS/TS, Rust, Go, C/C++, Java
            "if_statement"
            | "elif_clause"
            | "if_expression"
            | "while_statement"
            | "for_statement"
            | "for_expression"
            | "enhanced_for_statement"
            | "do_statement"
            | "match_arm"
            | "case_clause"
            | "case_statement"
            | "switch_rule"
            | "switch_label"
            | "communication_case"
            | "expression_case"
            | "type_case"
            | "conditional_expression" // ternary
            | "ternary_expression"
            | "catch_clause"
            | "except_clause" => {
                complexity += 1;
            }
            // Boolean logic combinations
            "boolean_operator" | "binary_expression" => {
                if let Ok(text) = current.utf8_text(source) {
                    if text.contains("&&") || text.contains("||") || text.contains(" and ") || text.contains(" or ") {
                        complexity += 1;
                    }
                }
            }
            _ => {}
        }

        let mut cursor = current.walk();
        for child in current.children(&mut cursor) {
            stack.push(child);
        }
    }

    complexity
}

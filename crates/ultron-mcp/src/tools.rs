//! Core MCP tools exposed to Cursor, Windsurf, Claude Code, and VS Code.

use serde_json::{json, Value};
use ultron_core::{GraphQuery, PosixPath, SystemGraph};
use ultron_harness::parse_unified_diff;

use crate::protocol::{ToolCallResult, ToolDefinition};

pub struct ToolRegistry {
    definitions: Vec<ToolDefinition>,
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self {
            definitions: vec![
                ToolDefinition {
                    name: "get_active_mission".to_string(),
                    description: "Returns the current active milestone, permitted target files, and boundary constraints.".to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "target_file": { "type": "string", "description": "Target file path." },
                            "intent": { "type": "string", "description": "Goal or intent of the edit." }
                        },
                        "required": ["target_file"]
                    }),
                },
                ToolDefinition {
                    name: "get_surgical_context".to_string(),
                    description: "Extracts exact caller contracts, public signatures, and blast radius for a target file.".to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "file_path": { "type": "string", "description": "Relative file path." }
                        },
                        "required": ["file_path"]
                    }),
                },
                ToolDefinition {
                    name: "validate_proposed_diff".to_string(),
                    description: "Pre-flight in-memory validation of proposed diff before writing to disk.".to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "diff_text": { "type": "string", "description": "Unified diff patch." },
                            "allowed_files": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": "Allowed files for this mission."
                            }
                        },
                        "required": ["diff_text"]
                    }),
                },
                ToolDefinition {
                    name: "explain_impact".to_string(),
                    description: "Calculates symbol blast radius and returns Plain-English impact explanations.".to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "file_path": { "type": "string", "description": "Target file path." },
                            "symbol_name": { "type": "string", "description": "Symbol name to analyze." }
                        },
                        "required": ["file_path", "symbol_name"]
                    }),
                },
            ],
        }
    }

    pub fn list_tools(&self) -> &[ToolDefinition] {
        &self.definitions
    }

    pub fn call_tool(&self, name: &str, args: Value, graph: &SystemGraph) -> ToolCallResult {
        match name {
            "get_active_mission" => {
                let target = args
                    .get("target_file")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let intent = args
                    .get("intent")
                    .and_then(|v| v.as_str())
                    .unwrap_or("General update");
                let target_path = PosixPath::new(target);

                let payload = json!({
                    "target_file": target_path.as_str(),
                    "intent": intent,
                    "callers": graph.immediate_callers(&target_path),
                    "dependencies": graph.immediate_dependencies(&target_path),
                });
                ToolCallResult::text(serde_json::to_string_pretty(&payload).unwrap())
            }
            "get_surgical_context" => {
                let file = args.get("file_path").and_then(|v| v.as_str()).unwrap_or("");
                let path = PosixPath::new(file);

                let callers = graph.immediate_callers(&path);
                let deps = graph.immediate_dependencies(&path);
                let blast = graph.calculate_blast_radius(&path);
                let risk = graph.evaluate_risk(&path);

                let context = json!({
                    "target_file": file,
                    "callers": callers,
                    "dependencies": deps,
                    "blast_radius_score": blast.blast_radius_score,
                    "risk_tier": risk.risk_level.display_label(),
                    "plain_english_summary": risk.plain_language_summary,
                });

                ToolCallResult::text(serde_json::to_string_pretty(&context).unwrap())
            }
            "validate_proposed_diff" => {
                let diff_text = args.get("diff_text").and_then(|v| v.as_str()).unwrap_or("");
                let allowed: Vec<PosixPath> = args
                    .get("allowed_files")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|s| s.as_str())
                            .map(PosixPath::new)
                            .collect()
                    })
                    .unwrap_or_else(|| vec![PosixPath::new("*")]);

                let parsed = parse_unified_diff(diff_text);
                let allow_all = allowed.iter().any(|p| p.as_str() == "*");
                let violations: Vec<String> = if allow_all {
                    Vec::new()
                } else {
                    parsed
                        .touched_files
                        .iter()
                        .filter(|f| !allowed.contains(f))
                        .map(|f| format!("Out-of-scope file modified: {}", f.as_str()))
                        .collect()
                };
                let passed = violations.is_empty();
                let verdict = json!({
                    "status": if passed { "APPROVED" } else { "REJECTED" },
                    "passed": passed,
                    "touched_files": parsed.touched_files,
                    "blocking_reasons": violations,
                });

                ToolCallResult::text(serde_json::to_string_pretty(&verdict).unwrap())
            }
            "explain_impact" => {
                let file = args.get("file_path").and_then(|v| v.as_str()).unwrap_or("");
                let symbol = args
                    .get("symbol_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let path = PosixPath::new(file);

                let callers = graph.immediate_callers(&path);
                let risk = graph.evaluate_risk(&path);

                let res = json!({
                    "symbol": symbol,
                    "file": file,
                    "direct_callers": callers.len(),
                    "risk_tier": risk.risk_level.display_label(),
                    "plain_english": risk.plain_language_summary,
                });

                ToolCallResult::text(serde_json::to_string_pretty(&res).unwrap())
            }
            unknown => ToolCallResult::error(format!("Unknown tool: {}", unknown)),
        }
    }
}

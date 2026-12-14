//! Native Async Multi-Repo MCP Server for Ultron v2.

pub mod error;
pub mod installer;
pub mod protocol;
pub mod tools;

use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::{json, Value};
use ultron_core::{normalize_repo_root, SystemGraph};
use ultron_harness::{read_docs_index, summarize_codebase, sync_inbox_docs, HarnessWorkspace};
use ultron_parser::GraphCache;

pub use error::{McpError, Result};
pub use installer::{ConnectOutcome, McpInstaller};
pub use protocol::{
    extract_roots_from_initialize, parse_file_uri, JsonRpcRequest, JsonRpcResponse, PromptArgument,
    PromptDefinition, ResourceDefinition, ToolCallResult, ToolDefinition, PROTOCOL_VERSION,
};
pub use tools::ToolRegistry;
pub use ultron_core::repo_id_for_root;

const MCP_SERVER_INSTRUCTIONS: &str = "\
Ultron is this repository's live architecture, planning, and verification harness. \
Use Ultron MCP tools directly instead of asking the user to copy-paste prompts or rules:\n\
1. Start work with `start_next_step` (1 call: checks locked vision, claims the next approved step or returns active human review feedback, and delivers surgical context + small target files).\n\
2. When exploring or planning new work, call `get_codebase_overview`, `get_blast_radius`, and `propose_plan` (draft steps appear live in the human's Ultron UI for 1-click approval).\n\
3. Before finishing edits, call `validate_diff` (omit `diff_text` to check your live workspace edits directly) and finish with `record_step_result(summary=...)` so Ultron independently verifies rules/tests and surfaces plain-English results to the user.\n\
4. Never edit `.ultron/vision.md` or files outside the active step's `allowed_files`.";

/// Cached repository graph and identity backed by `ultron_parser::GraphCache`.
pub struct RepoContext {
    pub root: PathBuf,
    pub repo_id: String,
    cache: GraphCache,
}

impl RepoContext {
    fn load(root: PathBuf) -> Result<Self> {
        let canonical = normalize_repo_root(&root);
        let repo_id = repo_id_for_root(&canonical);
        let cache = GraphCache::load(canonical.clone())?;
        Ok(Self {
            root: canonical,
            repo_id,
            cache,
        })
    }

    pub fn graph(&self) -> &SystemGraph {
        self.cache.graph()
    }

    fn refresh_if_needed(&mut self) -> Result<()> {
        let _ = self.cache.refresh_if_needed()?;
        Ok(())
    }
}

/// Multi-repo stateful MCP server context.
pub struct McpServerState {
    default_repo: PathBuf,
    roots: Vec<PathBuf>,
    repos: HashMap<PathBuf, RepoContext>,
    tools: ToolRegistry,
}

impl McpServerState {
    pub fn new(default_repo: PathBuf) -> Self {
        Self {
            default_repo: normalize_repo_root(&default_repo),
            roots: Vec::new(),
            repos: HashMap::new(),
            tools: ToolRegistry::new(),
        }
    }

    pub fn tools(&self) -> &ToolRegistry {
        &self.tools
    }

    pub fn update_roots_from_initialize(&mut self, params: Option<&Value>) {
        let extracted = extract_roots_from_initialize(params);
        if !extracted.is_empty() {
            self.roots = extracted
                .into_iter()
                .map(|p| normalize_repo_root(&p))
                .collect();
        }
    }

    fn resolve_target_repo(&self, args: &Value) -> Result<PathBuf> {
        if let Some(raw) = args
            .get("repo_path")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let candidate = PathBuf::from(raw);
            let joined = if candidate.is_absolute() {
                candidate
            } else {
                self.default_repo.join(candidate)
            };
            if !joined.is_dir() {
                return Err(McpError::Protocol(format!(
                    "Repository path does not exist or is not a directory: {}",
                    joined.display()
                )));
            }
            return Ok(normalize_repo_root(&joined));
        }

        if let Some(root) = self.roots.iter().find(|p| p.is_dir()) {
            return Ok(normalize_repo_root(root));
        }

        Ok(normalize_repo_root(&self.default_repo))
    }

    fn repo_context_mut(&mut self, repo_root: PathBuf) -> Result<&RepoContext> {
        if !self.repos.contains_key(&repo_root) {
            let ctx = RepoContext::load(repo_root.clone())?;
            self.repos.insert(repo_root.clone(), ctx);
        }
        let ctx = self.repos.get_mut(&repo_root).expect("inserted above");
        ctx.refresh_if_needed()?;
        Ok(ctx)
    }
}

fn list_resources() -> Vec<ResourceDefinition> {
    vec![
        ResourceDefinition {
            uri: "ultron://vision".to_string(),
            name: "Repository Vision & Rules".to_string(),
            description: "Parsed .ultron/vision.md contract, lock state, and structural rules."
                .to_string(),
            mime_type: "application/json".to_string(),
        },
        ResourceDefinition {
            uri: "ultron://active-step".to_string(),
            name: "Active Plan Step & Feedback".to_string(),
            description:
                "Currently running/gated step, last gate verdict, agent summary, and human feedback."
                    .to_string(),
            mime_type: "application/json".to_string(),
        },
        ResourceDefinition {
            uri: "ultron://status".to_string(),
            name: "Workspace Status".to_string(),
            description: "Summary of vision lock, plan steps, active step, and compression telemetry."
                .to_string(),
            mime_type: "application/json".to_string(),
        },
        ResourceDefinition {
            uri: "ultron://codebase".to_string(),
            name: "Codebase Overview".to_string(),
            description:
                "Plain-English areas, shared files, protected files, symbols, and architecture warnings."
                    .to_string(),
            mime_type: "application/json".to_string(),
        },
        ResourceDefinition {
            uri: "ultron://docs".to_string(),
            name: "Embedded Workspace Docs Index".to_string(),
            description:
                "Index of strict frontmatter Markdown documents converted from .ultron/inbox/."
                    .to_string(),
            mime_type: "text/markdown".to_string(),
        },
    ]
}

fn list_prompts() -> Vec<PromptDefinition> {
    vec![
        PromptDefinition {
            name: "work_next_step".to_string(),
            description:
                "Claim or resume the next approved Ultron step, implement strictly within scope, verify, and submit for review."
                    .to_string(),
            arguments: vec![PromptArgument {
                name: "step_id".to_string(),
                description: "Optional specific approved step ID to work on.".to_string(),
                required: false,
            }],
        },
        PromptDefinition {
            name: "plan_feature".to_string(),
            description:
                "Inspect the locked vision and codebase graph, then propose small scoped draft steps in Ultron for human approval."
                    .to_string(),
            arguments: vec![PromptArgument {
                name: "goal".to_string(),
                description: "Plain-English description of what to build or fix.".to_string(),
                required: true,
            }],
        },
        PromptDefinition {
            name: "fix_step_feedback".to_string(),
            description:
                "Read human review feedback and guardrail gate findings on the active step, apply fixes, and re-submit."
                    .to_string(),
            arguments: vec![],
        },
    ]
}

fn handle_resource_read(uri: &str, state: &mut McpServerState) -> Result<Value> {
    let repo_root = state.resolve_target_repo(&json!({}))?;
    let ctx = state.repo_context_mut(repo_root)?;

    let (mime_type, text) = if uri == "ultron://docs" {
        let inbox_dir = ctx.root.join(".ultron").join("inbox");
        let md = if inbox_dir.is_dir() {
            match sync_inbox_docs(&ctx.root) {
                Ok(report) => std::fs::read_to_string(&report.index_path).unwrap_or_else(|_| {
                    "# Ultron Embedded Docs Index\n\n_Docs synced, but INDEX.md could not be read._\n"
                        .to_string()
                }),
                Err(err) => format!(
                    "# Ultron Embedded Docs Index\n\n> Docs sync warning: {err}\n"
                ),
            }
        } else {
            read_docs_index(&ctx.root)?.unwrap_or_else(|| {
                "# Ultron Embedded Docs Index\n\n_No `.ultron/inbox/` folder or embedded `.ultron/docs/INDEX.md` present yet. Drop files into `.ultron/inbox/` and run `ultron docs sync`._\n"
                    .to_string()
            })
        };
        ("text/markdown", md)
    } else {
        let ws = HarnessWorkspace::open(&ctx.root)?;
        let payload = match uri {
            "ultron://vision" => serde_json::to_value(ws.require_vision()?)?,
            "ultron://active-step" => {
                let active = ws.store.get_active_step(&ws.repo_id)?;
                json!({ "repo_id": ws.repo_id, "active_step": active })
            }
            "ultron://status" => {
                let vision = ws.load_vision_or_empty()?;
                let steps = ws.store.list_steps(&ws.repo_id)?;
                let active = ws.store.get_active_step(&ws.repo_id)?;
                let telemetry = ws.store.telemetry_summary(&ws.repo_id)?;
                json!({
                    "repo_id": ws.repo_id,
                    "repo_root": ws.repo_root.to_string_lossy(),
                    "vision": vision,
                    "active_step": active,
                    "steps": steps,
                    "telemetry": telemetry,
                })
            }
            "ultron://codebase" => {
                let vision = ws.load_vision_or_empty()?;
                serde_json::to_value(summarize_codebase(ctx.graph(), &vision))?
            }
            other => {
                return Err(McpError::Protocol(format!(
                    "Unknown Ultron resource URI: '{other}'"
                )));
            }
        };
        ("application/json", serde_json::to_string_pretty(&payload)?)
    };

    Ok(json!({
        "contents": [{
            "uri": uri,
            "mimeType": mime_type,
            "text": text
        }]
    }))
}

fn handle_prompt_get(name: &str, args: &Value) -> Result<Value> {
    let (description, prompt_text) = match name {
        "work_next_step" => {
            let step_hint = args
                .get("step_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|id| format!(" with `step_id: \"{id}\"`"))
                .unwrap_or_default();
            (
                "Execute the next approved Ultron step end-to-end.",
                format!(
                    "Call Ultron MCP tool `start_next_step`{step_hint}. Follow the returned vision rules, step intent, acceptance criteria, and any `human_feedback` or `prior_remediation`. Edit only `allowed_files`, verify with `validate_diff` (omitting `diff_text` to check your live workspace edits), and finish by calling `record_step_result` with a clear `summary`."
                ),
            )
        }
        "plan_feature" => {
            let goal = args
                .get("goal")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("the user's requested feature or fix");
            (
                "Plan scoped draft steps in Ultron for human approval.",
                format!(
                    "Call Ultron MCP `get_vision` and `get_codebase_overview` (and `get_blast_radius` on high-impact files), then call `propose_plan` to create small, well-scoped draft steps for: {goal}. Do not edit files until the human approves a step in Ultron."
                ),
            )
        }
        "fix_step_feedback" => (
            "Address human review feedback or gate failures on the active Ultron step.",
            "Call Ultron MCP `start_next_step` to inspect the active step's `human_feedback` and `last_gate` findings. Apply the requested fixes strictly within `allowed_files`, run `validate_diff`, and re-submit with `record_step_result`.".to_string(),
        ),
        other => {
            return Err(McpError::Protocol(format!("Unknown prompt: '{other}'")));
        }
    };

    Ok(json!({
        "description": description,
        "messages": [{
            "role": "user",
            "content": {
                "type": "text",
                "text": prompt_text
            }
        }]
    }))
}

/// Dispatches an inbound JSON-RPC 2.0 frame against multi-repo `McpServerState`.
pub fn handle_json_rpc_request(line: &str, state: &mut McpServerState) -> Option<String> {
    let req: JsonRpcRequest = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(_) => {
            let err = JsonRpcResponse::error(Value::Null, -32700, "Parse error: Invalid JSON");
            return serde_json::to_string(&err).ok();
        }
    };

    let req_id = req.id.clone().unwrap_or(Value::Null);

    let resp = match req.method.as_str() {
        "initialize" => {
            state.update_roots_from_initialize(req.params.as_ref());
            let result = json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false },
                    "resources": { "subscribe": false, "listChanged": false },
                    "prompts": { "listChanged": false }
                },
                "serverInfo": {
                    "name": "ultron-mcp-rust",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "instructions": MCP_SERVER_INSTRUCTIONS
            });
            JsonRpcResponse::success(req_id, result)
        }
        "tools/list" => {
            let result = json!({ "tools": state.tools.list_tools() });
            JsonRpcResponse::success(req_id, result)
        }
        "tools/call" => {
            let params = req.params.unwrap_or(Value::Null);
            let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));

            if tool_name.is_empty() {
                JsonRpcResponse::error(req_id, -32602, "Missing parameter 'name'")
            } else {
                let tool_res = match state.resolve_target_repo(&args) {
                    Ok(repo_root) => match state.repo_context_mut(repo_root) {
                        Ok(ctx) => ToolRegistry::dispatch_in_repo(tool_name, &args, ctx),
                        Err(e) => ToolCallResult::error(e.to_string()),
                    },
                    Err(e) => ToolCallResult::error(e.to_string()),
                };
                match serde_json::to_value(tool_res) {
                    Ok(val) => JsonRpcResponse::success(req_id, val),
                    Err(e) => JsonRpcResponse::error(req_id, -32603, e.to_string()),
                }
            }
        }
        "resources/list" => {
            let result = json!({ "resources": list_resources() });
            JsonRpcResponse::success(req_id, result)
        }
        "resources/read" => {
            let uri = req
                .params
                .as_ref()
                .and_then(|p| p.get("uri"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if uri.is_empty() {
                JsonRpcResponse::error(req_id, -32602, "Missing parameter 'uri'")
            } else {
                match handle_resource_read(uri, state) {
                    Ok(val) => JsonRpcResponse::success(req_id, val),
                    Err(e) => JsonRpcResponse::error(req_id, -32602, e.to_string()),
                }
            }
        }
        "prompts/list" => {
            let result = json!({ "prompts": list_prompts() });
            JsonRpcResponse::success(req_id, result)
        }
        "prompts/get" => {
            let params = req.params.unwrap_or(Value::Null);
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if name.is_empty() {
                JsonRpcResponse::error(req_id, -32602, "Missing parameter 'name'")
            } else {
                match handle_prompt_get(name, &args) {
                    Ok(val) => JsonRpcResponse::success(req_id, val),
                    Err(e) => JsonRpcResponse::error(req_id, -32602, e.to_string()),
                }
            }
        }
        "ping" => JsonRpcResponse::success(req_id, json!({})),
        method if method.starts_with("notifications/") => return None,
        unknown => JsonRpcResponse::error(req_id, -32601, format!("Method not found: {unknown}")),
    };

    serde_json::to_string(&resp).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use ultron_core::PosixPath;

    #[test]
    fn test_mcp_initialize_and_tools_list() {
        let mut state = McpServerState::new(std::env::temp_dir());

        let init_req = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;
        let init_resp = handle_json_rpc_request(init_req, &mut state).unwrap();
        assert!(init_resp.contains("ultron-mcp-rust"));
        assert!(init_resp.contains("2024-11-05"));
        assert!(init_resp.contains("start_next_step"));

        let list_req = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#;
        let list_resp = handle_json_rpc_request(list_req, &mut state).unwrap();
        for name in [
            "get_vision",
            "list_steps",
            "get_active_step",
            "propose_plan",
            "get_surgical_context",
            "validate_diff",
            "record_step_result",
            "start_next_step",
            "get_codebase_overview",
            "get_blast_radius",
        ] {
            assert!(list_resp.contains(name), "missing tool {name}");
        }
    }

    #[test]
    fn test_incremental_refresh_updates_graph_on_mid_session_edit() {
        let dir = std::env::temp_dir().join(format!("ultron-mcp-refresh-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/lib.rs"), "pub fn alpha() -> i32 { 1 }\n").unwrap();

        let mut state = McpServerState::new(dir.clone());
        let repo_root = state.resolve_target_repo(&json!({})).unwrap();
        {
            let ctx = state.repo_context_mut(repo_root.clone()).unwrap();
            let syms = &ctx.graph().symbols[&PosixPath::new("src/lib.rs")];
            assert!(syms.iter().any(|s| s.name == "alpha"));
        }

        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(dir.join("src/lib.rs"), "pub fn beta(x: i32) -> i32 { x }\n").unwrap();

        let ctx = state.repo_context_mut(repo_root).unwrap();
        let syms = &ctx.graph().symbols[&PosixPath::new("src/lib.rs")];
        assert!(syms.iter().any(|s| s.name == "beta"));
        assert!(!syms.iter().any(|s| s.name == "alpha"));

        let _ = fs::remove_dir_all(&dir);
    }
}

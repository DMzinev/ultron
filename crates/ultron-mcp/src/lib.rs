//! Native Async MCP Server for Ultron.

pub mod error;
pub mod installer;
pub mod protocol;
pub mod tools;

use serde_json::Value;
use ultron_core::SystemGraph;

pub use error::{McpError, Result};
pub use installer::McpInstaller;
pub use protocol::{JsonRpcRequest, JsonRpcResponse, PROTOCOL_VERSION};
pub use tools::ToolRegistry;

/// Dispatches an inbound JSON-RPC string and returns the response JSON-RPC string.
pub fn handle_json_rpc(
    request_str: &str,
    tools: &ToolRegistry,
    graph: &SystemGraph,
) -> Option<String> {
    let req: JsonRpcRequest = match serde_json::from_str(request_str) {
        Ok(r) => r,
        Err(_) => {
            let err = JsonRpcResponse::error(Value::Null, -32700, "Parse error: Invalid JSON");
            return serde_json::to_string(&err).ok();
        }
    };

    let req_id = req.id.clone().unwrap_or(Value::Null);

    let resp = match req.method.as_str() {
        "initialize" => {
            let result = serde_json::json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false }
                },
                "serverInfo": {
                    "name": "ultron-mcp-rust",
                    "version": "2.0.0"
                }
            });
            JsonRpcResponse::success(req_id, result)
        }
        "tools/list" => {
            let list = tools.list_tools();
            let result = serde_json::json!({ "tools": list });
            JsonRpcResponse::success(req_id, result)
        }
        "tools/call" => {
            let params = req.params.unwrap_or(Value::Null);
            let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}));

            if tool_name.is_empty() {
                JsonRpcResponse::error(req_id, -32602, "Missing parameter 'name'")
            } else {
                let tool_res = tools.call_tool(tool_name, args, graph);
                JsonRpcResponse::success(req_id, serde_json::to_value(tool_res).unwrap())
            }
        }
        "ping" => JsonRpcResponse::success(req_id, serde_json::json!({})),
        method if method.starts_with("notifications/") => return None,
        unknown => JsonRpcResponse::error(req_id, -32601, format!("Method not found: {}", unknown)),
    };

    serde_json::to_string(&resp).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mcp_initialize_and_tools_list() {
        let tools = ToolRegistry::new();
        let graph = SystemGraph::new();

        // 1. Initialize
        let init_req = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;
        let init_resp = handle_json_rpc(init_req, &tools, &graph).unwrap();
        assert!(init_resp.contains("ultron-mcp-rust"));
        assert!(init_resp.contains("2024-11-05"));

        // 2. Tools list
        let list_req = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#;
        let list_resp = handle_json_rpc(list_req, &tools, &graph).unwrap();
        assert!(list_resp.contains("get_active_mission"));
        assert!(list_resp.contains("get_surgical_context"));
        assert!(list_resp.contains("validate_proposed_diff"));
        assert!(list_resp.contains("explain_impact"));
    }

    #[test]
    fn test_mcp_tool_call_validate_diff() {
        let tools = ToolRegistry::new();
        let graph = SystemGraph::new();

        let call_req = r#"{
            "jsonrpc":"2.0",
            "id":3,
            "method":"tools/call",
            "params":{
                "name":"validate_proposed_diff",
                "arguments":{
                    "diff_text":"--- a/main.rs\n+++ b/main.rs\n@@ -1,1 +1,2 @@\n+pub fn test(){}\n"
                }
            }
        }"#;

        let call_resp = handle_json_rpc(call_req, &tools, &graph).unwrap();
        assert!(call_resp.contains("APPROVED"));
    }
}

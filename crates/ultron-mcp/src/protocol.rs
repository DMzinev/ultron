//! Model Context Protocol (MCP 2024-11-05) and JSON-RPC 2.0 structures.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PROTOCOL_VERSION: &str = "2024-11-05";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl JsonRpcResponse {
    pub fn success(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn error(id: Value, code: i64, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceDefinition {
    pub uri: String,
    pub name: String,
    pub description: String,
    #[serde(rename = "mimeType")]
    pub mime_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptArgument {
    pub name: String,
    pub description: String,
    pub required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptDefinition {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arguments: Vec<PromptArgument>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallContent {
    #[serde(rename = "type")]
    pub content_type: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallResult {
    pub content: Vec<ToolCallContent>,
    #[serde(rename = "isError", skip_serializing_if = "std::ops::Not::not")]
    pub is_error: bool,
}

impl ToolCallResult {
    pub fn text(content: impl Into<String>) -> Self {
        Self {
            content: vec![ToolCallContent {
                content_type: "text".to_string(),
                text: content.into(),
            }],
            is_error: false,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            content: vec![ToolCallContent {
                content_type: "text".to_string(),
                text: message.into(),
            }],
            is_error: true,
        }
    }
}

/// Decode basic `%XX` sequences in `file://` URIs.
fn decode_uri_escapes(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Convert a `file://` URI or filesystem path string into a local `PathBuf`.
pub fn parse_file_uri(uri_or_path: &str) -> PathBuf {
    let trimmed = uri_or_path.trim();
    if let Some(rest) = trimmed.strip_prefix("file://") {
        let decoded = decode_uri_escapes(rest);
        // Handle `file:///C:/...` on Windows (starts with `/<drive>:/`).
        let bytes = decoded.as_bytes();
        if bytes.len() >= 3
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && bytes[2] == b':'
        {
            return PathBuf::from(&decoded[1..]);
        }
        return PathBuf::from(decoded);
    }
    PathBuf::from(trimmed)
}

/// Extract ordered workspace root paths from an MCP `initialize` `params` object.
pub fn extract_roots_from_initialize(params: Option<&Value>) -> Vec<PathBuf> {
    let Some(params) = params else {
        return Vec::new();
    };
    let mut roots = Vec::new();

    if let Some(folders) = params.get("workspaceFolders").and_then(|v| v.as_array()) {
        for folder in folders {
            if let Some(uri) = folder.get("uri").and_then(|v| v.as_str()) {
                let p = parse_file_uri(uri);
                if !p.as_os_str().is_empty() && !roots.contains(&p) {
                    roots.push(p);
                }
            }
        }
    }

    if let Some(root_list) = params.get("roots").and_then(|v| v.as_array()) {
        for root in root_list {
            if let Some(uri) = root.get("uri").and_then(|v| v.as_str()) {
                let p = parse_file_uri(uri);
                if !p.as_os_str().is_empty() && !roots.contains(&p) {
                    roots.push(p);
                }
            }
        }
    }

    if let Some(root_uri) = params.get("rootUri").and_then(|v| v.as_str()) {
        let p = parse_file_uri(root_uri);
        if !p.as_os_str().is_empty() && !roots.contains(&p) {
            roots.push(p);
        }
    }

    if let Some(root_path) = params.get("rootPath").and_then(|v| v.as_str()) {
        let p = PathBuf::from(root_path.trim());
        if !p.as_os_str().is_empty() && !roots.contains(&p) {
            roots.push(p);
        }
    }

    roots
}

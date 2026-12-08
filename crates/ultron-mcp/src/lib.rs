//! Native Async Multi-Repo MCP Server for Ultron v2.

pub mod error;
pub mod installer;
pub mod protocol;
pub mod tools;

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;
use sha2::{Digest, Sha256};
use ultron_core::{Language, PosixPath, SystemGraph};
use ultron_parser::{parse_source, refresh_graph_files, scan_supported_files, CrossFileResolver};

pub use error::{McpError, Result};
pub use installer::{ConnectOutcome, McpInstaller};
pub use protocol::{
    extract_roots_from_initialize, parse_file_uri, JsonRpcRequest, JsonRpcResponse, ToolCallResult,
    ToolDefinition, PROTOCOL_VERSION,
};
pub use tools::ToolRegistry;

#[derive(Debug, Clone)]
struct FileStamp {
    mtime: Option<SystemTime>,
    len: u64,
    sha256: String,
}

/// Cached repository graph and file stamps for incremental mid-session refreshes.
pub struct RepoContext {
    pub root: PathBuf,
    pub repo_id: String,
    pub graph: SystemGraph,
    file_stamps: HashMap<PosixPath, FileStamp>,
}

impl RepoContext {
    fn load(root: PathBuf) -> Result<Self> {
        let canonical = normalize_repo_root(&root);
        let repo_id = repo_id_for_root(&canonical);
        let mut graph = SystemGraph::new();
        let mut file_stamps = HashMap::new();

        for (posix_path, lang) in scan_supported_files(&canonical) {
            let abs = canonical.join(posix_path.to_path_buf());
            let Ok(bytes) = fs::read(&abs) else {
                continue;
            };
            let sha256 = sha256_hex(&bytes);
            let meta = fs::metadata(&abs).ok();
            let mtime = meta.as_ref().and_then(|m| m.modified().ok());
            let len = meta.map_or(bytes.len() as u64, |m| m.len());

            if let Ok(content) = String::from_utf8(bytes) {
                if let Ok(extracted) = parse_source(&posix_path, &content, lang) {
                    graph.add_file(extracted.record);
                    graph.add_symbols(posix_path.clone(), extracted.symbols);
                    for edge in extracted.edges {
                        graph.add_edge(edge);
                    }
                    file_stamps.insert(posix_path, FileStamp { mtime, len, sha256 });
                }
            }
        }

        CrossFileResolver::resolve_graph(&mut graph);

        Ok(Self {
            root: canonical,
            repo_id,
            graph,
            file_stamps,
        })
    }

    fn refresh_if_needed(&mut self) -> Result<()> {
        let discovered = scan_supported_files(&self.root);
        let current_set: HashSet<PosixPath> = discovered.iter().map(|(p, _)| p.clone()).collect();
        let mut changed = Vec::new();

        let deleted: Vec<PosixPath> = self
            .file_stamps
            .keys()
            .filter(|p| !current_set.contains(*p))
            .cloned()
            .collect();
        for path in deleted {
            self.file_stamps.remove(&path);
            changed.push(path);
        }

        for (posix_path, lang) in discovered {
            if lang == Language::Unknown {
                continue;
            }
            let abs = self.root.join(posix_path.to_path_buf());
            let Ok(meta) = fs::metadata(&abs) else {
                continue;
            };
            let mtime = meta.modified().ok();
            let len = meta.len();

            if let Some(prev) = self.file_stamps.get(&posix_path) {
                if prev.mtime.is_some() && prev.mtime == mtime && prev.len == len {
                    continue;
                }
            }

            let Ok(bytes) = fs::read(&abs) else {
                continue;
            };
            let sha256 = sha256_hex(&bytes);
            let content_changed = self
                .file_stamps
                .get(&posix_path)
                .is_none_or(|prev| prev.sha256 != sha256);

            self.file_stamps
                .insert(posix_path.clone(), FileStamp { mtime, len, sha256 });

            if content_changed {
                changed.push(posix_path);
            }
        }

        if !changed.is_empty() {
            refresh_graph_files(&self.root, &mut self.graph, &changed)?;
        }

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

/// Deterministic repository ID computed from the canonical POSIX-normalized repo root path.
pub fn repo_id_for_root(repo_root: &Path) -> String {
    let canonical = normalize_repo_root(repo_root);
    let posix = canonical.to_string_lossy().replace('\\', "/");
    let trimmed = posix.trim_end_matches('/');
    let key = if cfg!(windows) {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_string()
    };
    sha256_hex(key.as_bytes())
}

fn normalize_repo_root(path: &Path) -> PathBuf {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_windows_verbatim(canonical)
}

#[cfg(windows)]
fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

#[cfg(not(windows))]
fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    path
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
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
            let result = serde_json::json!({ "tools": state.tools.list_tools() });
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
                let tool_res = match state.resolve_target_repo(&args) {
                    Ok(repo_root) => match state.repo_context_mut(repo_root) {
                        Ok(ctx) => ToolRegistry::dispatch_in_repo(tool_name, &args, ctx),
                        Err(e) => ToolCallResult::error(e.to_string()),
                    },
                    Err(e) => ToolCallResult::error(e.to_string()),
                };
                JsonRpcResponse::success(req_id, serde_json::to_value(tool_res).unwrap())
            }
        }
        "ping" => JsonRpcResponse::success(req_id, serde_json::json!({})),
        method if method.starts_with("notifications/") => return None,
        unknown => JsonRpcResponse::error(req_id, -32601, format!("Method not found: {unknown}")),
    };

    serde_json::to_string(&resp).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mcp_initialize_and_tools_list() {
        let mut state = McpServerState::new(std::env::temp_dir());

        let init_req = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;
        let init_resp = handle_json_rpc_request(init_req, &mut state).unwrap();
        assert!(init_resp.contains("ultron-mcp-rust"));
        assert!(init_resp.contains("2024-11-05"));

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
        let repo_root = state.resolve_target_repo(&serde_json::json!({})).unwrap();
        {
            let ctx = state.repo_context_mut(repo_root.clone()).unwrap();
            let syms = &ctx.graph.symbols[&PosixPath::new("src/lib.rs")];
            assert!(syms.iter().any(|s| s.name == "alpha"));
        }

        // Edit file on disk mid-session
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(dir.join("src/lib.rs"), "pub fn beta(x: i32) -> i32 { x }\n").unwrap();

        let ctx = state.repo_context_mut(repo_root).unwrap();
        let syms = &ctx.graph.symbols[&PosixPath::new("src/lib.rs")];
        assert!(syms.iter().any(|s| s.name == "beta"));
        assert!(!syms.iter().any(|s| s.name == "alpha"));

        let _ = fs::remove_dir_all(&dir);
    }
}

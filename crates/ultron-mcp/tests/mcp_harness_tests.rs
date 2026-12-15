use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};
use ultron_core::{ExecutionMode, StepStatus};
use ultron_mcp::{
    handle_json_rpc_request, repo_id_for_root, ConnectOutcome, McpInstaller, McpServerState,
};
use ultron_store::SqliteStore;

static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "ultron-mcp-t6-{prefix}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .expect("git should execute");
    assert!(
        out.status.success(),
        "git {:?} failed: stdout={}, stderr={}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn init_harness_repo(repo: &Path, vision_summary: &str, lib_body: &str) -> String {
    git(repo, &["init"]);
    git(repo, &["config", "user.name", "Ultron Test"]);
    git(repo, &["config", "user.email", "ultron-test@example.com"]);

    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(repo.join("src/lib.rs"), lib_body).unwrap();
    fs::write(
        repo.join("src/caller.rs"),
        "use crate::lib;\npub fn run() -> i32 { 1 }\n",
    )
    .unwrap();
    fs::write(repo.join("src/secret.rs"), "pub fn secret() {}\n").unwrap();
    git(
        repo,
        &["add", "src/lib.rs", "src/caller.rs", "src/secret.rs"],
    );
    git(repo, &["commit", "-m", "initial commit"]);

    fs::create_dir_all(repo.join(".ultron")).unwrap();
    let vision_path = repo.join(".ultron/vision.md");
    let vision_md = format!(
        "# Product Vision\n\n## Vision\n{vision_summary}\n\n## Goals\n- Stay within step scope\n\n## Non-Goals\n- Unapproved edits\n\n## Key Decisions\n- Rust only\n\n## Structural Rules\n- protected: src/secret.rs\n- max_complexity: 10\n"
    );
    fs::write(&vision_path, vision_md).unwrap();

    let repo_id = repo_id_for_root(repo);
    let store = SqliteStore::open(repo.join(".ultron/harness.db")).unwrap();
    store
        .ensure_repository(&repo_id, &repo.to_string_lossy())
        .unwrap();
    store.lock_vision(&repo_id, &vision_path).unwrap();
    repo_id
}

fn rpc_call(state: &mut McpServerState, req: Value) -> Value {
    let raw = serde_json::to_string(&req).unwrap();
    let resp_str = handle_json_rpc_request(&raw, state).expect("expected JSON-RPC response");
    serde_json::from_str(&resp_str).unwrap()
}

fn call_tool(state: &mut McpServerState, id: u64, name: &str, arguments: Value) -> (bool, Value) {
    let resp = rpc_call(
        state,
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": arguments
            }
        }),
    );
    assert!(resp.get("error").is_none(), "unexpected RPC error: {resp}");
    let result = resp.get("result").expect("missing result");
    let is_error = result
        .get("isError")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let text = result["content"][0]["text"]
        .as_str()
        .expect("tool content text");
    let payload: Value =
        serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()));
    (is_error, payload)
}

#[test]
fn test_mcp_lists_all_seven_harness_tools() {
    let repo = TempDir::new("list-tools");
    let mut state = McpServerState::new(repo.path().to_path_buf());

    let init_resp = rpc_call(
        &mut state,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {}
        }),
    );
    assert_eq!(init_resp["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "ultron-mcp-rust");

    let list_resp = rpc_call(
        &mut state,
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list"
        }),
    );

    let tools = list_resp["result"]["tools"]
        .as_array()
        .expect("tools should be an array");
    let names: BTreeSet<String> = tools
        .iter()
        .filter_map(|t| t["name"].as_str().map(String::from))
        .collect();

    let expected: BTreeSet<String> = [
        "start_next_step",
        "get_vision",
        "get_codebase_overview",
        "get_blast_radius",
        "list_steps",
        "get_active_step",
        "propose_plan",
        "get_surgical_context",
        "validate_diff",
        "record_step_result",
    ]
    .into_iter()
    .map(String::from)
    .collect();

    assert_eq!(names.len(), 10);
    assert_eq!(names, expected);
    assert!(init_resp["result"]["instructions"]
        .as_str()
        .is_some_and(|s| s.contains("start_next_step")));

    let res_list = rpc_call(
        &mut state,
        json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/list" }),
    );
    assert_eq!(res_list["result"]["resources"].as_array().unwrap().len(), 5);

    let prompt_list = rpc_call(
        &mut state,
        json!({ "jsonrpc": "2.0", "id": 4, "method": "prompts/list" }),
    );
    assert_eq!(
        prompt_list["result"]["prompts"].as_array().unwrap().len(),
        3
    );
}

#[test]
fn test_mcp_multi_repo_routing_and_full_step_lifecycle() {
    let repo_a = TempDir::new("repo-a");
    let repo_b = TempDir::new("repo-b");

    let repo_a_id = init_harness_repo(
        repo_a.path(),
        "Repo A strict authentication service.",
        "pub fn greet() -> i32 {\n    1\n}\n",
    );
    let repo_b_id = init_harness_repo(
        repo_b.path(),
        "Repo B billing ledger service.",
        "pub fn invoice_total() -> i32 {\n    100\n}\n",
    );

    let mut state = McpServerState::new(repo_a.path().to_path_buf());

    // Initialize with Repo A as root
    let root_uri = format!(
        "file:///{}",
        repo_a
            .path()
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches('/')
    );
    let _ = rpc_call(
        &mut state,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "rootUri": root_uri
            }
        }),
    );

    // 1. propose_plan on Repo A creates `draft` step(s), never `approved`
    let (is_err, propose_payload) = call_tool(
        &mut state,
        2,
        "propose_plan",
        json!({
            "steps": [
                {
                    "title": "Update greet",
                    "intent": "Return 42 from greet()",
                    "allowed_files": ["src/lib.rs"],
                    "acceptance_criteria": ["greet returns 42"],
                    "verify_cmd": "git status --short",
                    "token_budget": 1200
                }
            ]
        }),
    );
    assert!(!is_err, "propose_plan failed: {propose_payload}");
    let created = propose_payload["created_steps"]
        .as_array()
        .expect("created_steps array");
    assert_eq!(created.len(), 1);
    let step_id = created[0]["id"].as_str().unwrap().to_string();
    assert_eq!(created[0]["status"], "Draft");

    // Verify fail-closed: if vision is unlocked/tampered, get_active_step(claim=true) must fail closed
    let store_a = SqliteStore::open(repo_a.path().join(".ultron/harness.db")).unwrap();
    let approved = store_a.approve_step_plan(&step_id).unwrap();
    assert_eq!(approved.status, StepStatus::Approved);

    // Tamper vision temporarily -> claim must fail closed
    let vision_a_path = repo_a.path().join(".ultron/vision.md");
    let orig_vision_md = fs::read_to_string(&vision_a_path).unwrap();
    fs::write(&vision_a_path, format!("{orig_vision_md}\n- tampered\n")).unwrap();
    let (claim_err_tampered, _) =
        call_tool(&mut state, 3, "get_active_step", json!({ "claim": true }));
    assert!(
        claim_err_tampered,
        "get_active_step(claim=true) must fail closed when vision is dirty/unlocked"
    );
    assert!(store_a.get_active_step(&repo_a_id).unwrap().is_none());

    // Restore and re-lock vision
    fs::write(&vision_a_path, orig_vision_md).unwrap();
    store_a.lock_vision(&repo_a_id, &vision_a_path).unwrap();

    // 2. get_active_step with claim: true transitions step to running in Direct mode
    let (is_err, claim_payload) =
        call_tool(&mut state, 4, "get_active_step", json!({ "claim": true }));
    assert!(!is_err, "claim failed: {claim_payload}");
    assert_eq!(claim_payload["active_step"]["id"], step_id);
    assert_eq!(claim_payload["active_step"]["status"], "Running");
    assert_eq!(claim_payload["active_step"]["execution_mode"], "Direct");
    let stored_active = store_a.get_active_step(&repo_a_id).unwrap().unwrap();
    assert_eq!(stored_active.status, StepStatus::Running);
    assert_eq!(stored_active.execution_mode, ExecutionMode::Direct);

    // 3. get_surgical_context returns bounded packet and records TelemetryEvent
    let (is_err, ctx_payload) = call_tool(
        &mut state,
        5,
        "get_surgical_context",
        json!({
            "step_id": step_id,
            "format": "markdown",
            "budget": 1200
        }),
    );
    assert!(!is_err, "get_surgical_context failed: {ctx_payload}");
    let packet_tokens = ctx_payload["packet"]["packet_tokens"].as_u64().unwrap();
    assert!(packet_tokens <= 1200);
    let telemetry = store_a.telemetry_summary(&repo_a_id).unwrap();
    assert_eq!(telemetry.total_events, 1);
    assert!(telemetry.total_packet_tokens > 0);

    // 4. validate_diff rejects out-of-scope diff in-memory
    let bad_diff = "--- a/src/caller.rs\n+++ b/src/caller.rs\n@@ -1,2 +1,2 @@\n use crate::lib;\n-pub fn run() -> i32 { 1 }\n+pub fn run() -> i32 { 99 }\n";
    let (is_err, val_payload) = call_tool(
        &mut state,
        6,
        "validate_diff",
        json!({
            "step_id": step_id,
            "diff_text": bad_diff
        }),
    );
    assert!(!is_err, "validate_diff RPC should succeed with verdict");
    assert_eq!(val_payload["status"], "REJECTED");
    assert_eq!(val_payload["passed"], false);

    // 5. Make a real valid edit in Repo A, call record_step_result -> gated (NEVER merged)
    fs::write(
        repo_a.path().join("src/lib.rs"),
        "pub fn greet() -> i32 {\n    42\n}\n",
    )
    .unwrap();
    let (is_err, rec_payload) = call_tool(
        &mut state,
        7,
        "record_step_result",
        json!({
            "step_id": step_id,
            "summary": "Updated greet to return 42"
        }),
    );
    assert!(!is_err, "record_step_result failed: {rec_payload}");
    assert_eq!(rec_payload["step"]["status"], "Gated");
    assert_ne!(rec_payload["step"]["status"], "Merged");
    assert_eq!(rec_payload["verdict"]["passed"], true);
    assert_eq!(rec_payload["verdict"]["verify_exit_code"], 0);

    let after_store_step = store_a.get_step(&step_id).unwrap().unwrap();
    assert_eq!(after_store_step.status, StepStatus::Gated);

    // 6. Query Repo B via repo_path on the SAME McpServerState -> complete isolation
    let (is_err, vision_b) = call_tool(
        &mut state,
        8,
        "get_vision",
        json!({ "repo_path": repo_b.path().to_string_lossy() }),
    );
    assert!(!is_err, "Repo B get_vision failed: {vision_b}");
    assert!(vision_b["summary"]
        .as_str()
        .unwrap()
        .contains("Repo B billing ledger"));
    assert_eq!(vision_b["locked"], true);

    let (is_err, steps_b) = call_tool(
        &mut state,
        9,
        "list_steps",
        json!({ "repo_path": repo_b.path().to_string_lossy() }),
    );
    assert!(!is_err, "Repo B list_steps failed: {steps_b}");
    assert_eq!(steps_b["steps"].as_array().unwrap().len(), 0);

    let store_b = SqliteStore::open(repo_b.path().join(".ultron/harness.db")).unwrap();
    assert_eq!(store_b.list_steps(&repo_b_id).unwrap().len(), 0);
}

#[test]
fn test_mcp_recovers_from_malformed_json_frame() {
    let repo = TempDir::new("malformed-json");
    let mut state = McpServerState::new(repo.path().to_path_buf());

    let err_str = handle_json_rpc_request("not json{", &mut state)
        .expect("malformed frame must return JSON-RPC error");
    let err_json: Value = serde_json::from_str(&err_str).unwrap();
    assert_eq!(err_json["error"]["code"], -32700);

    let ping_resp = rpc_call(
        &mut state,
        json!({
            "jsonrpc": "2.0",
            "id": 42,
            "method": "ping"
        }),
    );
    assert_eq!(ping_resp["id"], 42);
    assert!(ping_resp.get("error").is_none());
    assert!(ping_resp.get("result").is_some());
}

#[test]
fn test_connect_defaults_to_repo_local_and_supports_global_toml_merge() {
    let repo = TempDir::new("connect");
    let bin_path = Path::new("ultron");

    // 1. global-only clients without --global must fail with clear --global guidance
    for global_client in ["codex", "claude-desktop", "antigravity"] {
        let err = McpInstaller::connect_client(global_client, repo.path(), false, bin_path)
            .expect_err("global client without --global should refuse");
        let err_msg = err.to_string();
        assert!(
            err_msg.contains("--global"),
            "expected --global guidance for {global_client}, got: {err_msg}"
        );
    }

    // snippet-only client writes nothing
    let grok_out = McpInstaller::connect_client("grok", repo.path(), false, bin_path).unwrap();
    assert!(!grok_out.written);
    assert!(grok_out.path.is_none());
    assert!(grok_out.snippet.contains("\"mcpServers\""));

    // 2. cursor and claude-code merge cleanly into .cursor/mcp.json and .mcp.json preserving existing entries
    fs::create_dir_all(repo.path().join(".cursor")).unwrap();
    fs::write(
        repo.path().join(".cursor/mcp.json"),
        serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "existing_tool": { "command": "other", "args": [] }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        repo.path().join(".mcp.json"),
        serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "existing_claude_tool": { "command": "keep-me", "args": ["--flag"] }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let cursor_out: ConnectOutcome =
        McpInstaller::connect_client("cursor", repo.path(), false, bin_path).unwrap();
    assert!(cursor_out.written);
    assert!(!cursor_out.global);
    let cursor_json: Value =
        serde_json::from_str(&fs::read_to_string(repo.path().join(".cursor/mcp.json")).unwrap())
            .unwrap();
    assert!(cursor_json["mcpServers"]["existing_tool"].is_object());
    assert_eq!(cursor_json["mcpServers"]["ultron"]["args"][0], "mcp");

    let claude_out =
        McpInstaller::connect_client("claude-code", repo.path(), false, bin_path).unwrap();
    assert!(claude_out.written);
    let claude_json: Value =
        serde_json::from_str(&fs::read_to_string(repo.path().join(".mcp.json")).unwrap()).unwrap();
    assert!(claude_json["mcpServers"]["existing_claude_tool"].is_object());
    assert_eq!(claude_json["mcpServers"]["ultron"]["args"][0], "mcp");

    // 3. merge_toml_mcp_config merges [mcp_servers.ultron] preserving existing TOML keys
    let temp_toml = repo.path().join("codex-config.toml");
    fs::write(
        &temp_toml,
        "model = \"gpt-5\"\n\n[mcp_servers.other]\ncommand = \"other-mcp\"\nargs = [\"serve\"]\n",
    )
    .unwrap();
    McpInstaller::merge_toml_mcp_config(&temp_toml, bin_path).unwrap();
    let merged_toml_str = fs::read_to_string(&temp_toml).unwrap();
    let parsed_toml: toml::Value = toml::from_str(&merged_toml_str).unwrap();
    assert_eq!(parsed_toml["model"].as_str(), Some("gpt-5"));
    assert_eq!(
        parsed_toml["mcp_servers"]["other"]["command"].as_str(),
        Some("other-mcp")
    );
    assert_eq!(
        parsed_toml["mcp_servers"]["ultron"]["command"].as_str(),
        Some("ultron")
    );
    assert_eq!(
        parsed_toml["mcp_servers"]["ultron"]["args"][0].as_str(),
        Some("mcp")
    );

    // 4. sync_harness_instructions creates .ultron/HARNESS_INSTRUCTIONS.md
    let instr_path = McpInstaller::sync_harness_instructions(repo.path()).unwrap();
    assert_eq!(
        instr_path,
        repo.path().join(".ultron/HARNESS_INSTRUCTIONS.md")
    );
    let instr_text = fs::read_to_string(&instr_path).unwrap();
    assert!(instr_text.contains("get_vision"));
    assert!(instr_text.contains("record_step_result"));
}

#[test]
fn test_record_step_result_parses_multiline_edit_and_untracked_file_ast() {
    let repo = TempDir::new("applied-diff-ast");
    git(repo.path(), &["init"]);
    git(repo.path(), &["config", "user.name", "Ultron Test"]);
    git(
        repo.path(),
        &["config", "user.email", "ultron-test@example.com"],
    );

    fs::create_dir_all(repo.path().join("src/ui")).unwrap();
    fs::create_dir_all(repo.path().join("src/db")).unwrap();
    fs::write(
        repo.path().join("src/db/repo.rs"),
        "pub fn query() -> i32 { 1 }\n",
    )
    .unwrap();
    fs::write(
        repo.path().join("src/lib.rs"),
        "pub fn compute(x: i32) -> i32 {\n    x + 1\n}\n",
    )
    .unwrap();
    fs::write(
        repo.path().join("src/caller.rs"),
        "use crate::lib;\npub fn call() -> i32 { 1 }\n",
    )
    .unwrap();
    git(
        repo.path(),
        &["add", "src/db/repo.rs", "src/lib.rs", "src/caller.rs"],
    );
    git(repo.path(), &["commit", "-m", "initial commit"]);

    fs::create_dir_all(repo.path().join(".ultron")).unwrap();
    let vision_path = repo.path().join(".ultron/vision.md");
    fs::write(
        &vision_path,
        "# Product Vision\n\n## Vision\nStrict layering and low complexity.\n\n## Goals\n- Clean code\n\n## Non-Goals\n- Spaghetti\n\n## Key Decisions\n- Rust\n\n## Structural Rules\n- forbid_import: src/ui/** -> src/db/**\n- max_complexity: 3\n",
    )
    .unwrap();

    let repo_id = repo_id_for_root(repo.path());
    let store = SqliteStore::open(repo.path().join(".ultron/harness.db")).unwrap();
    store
        .ensure_repository(&repo_id, &repo.path().to_string_lossy())
        .unwrap();
    store.lock_vision(&repo_id, &vision_path).unwrap();

    let mut state = McpServerState::new(repo.path().to_path_buf());
    let (_, propose) = call_tool(
        &mut state,
        1,
        "propose_plan",
        json!({
            "steps": [{
                "title": "Refactor compute and add UI panel",
                "intent": "Multi-line edit + new file",
                "allowed_files": ["src/lib.rs", "src/ui/panel.rs"],
                "verify_cmd": "git status --short"
            }]
        }),
    );
    let step_id = propose["created_steps"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    store.approve_step_plan(&step_id).unwrap();

    let (claim_err, _) = call_tool(&mut state, 2, "get_active_step", json!({ "claim": true }));
    assert!(!claim_err);

    // Make a multi-line edit to src/lib.rs that breaks signature + exceeds max_complexity: 3,
    // AND add an untracked file src/ui/panel.rs that violates forbid_import: src/ui/** -> src/db/**.
    fs::write(
        repo.path().join("src/lib.rs"),
        "// header line 1\n// header line 2\npub fn compute(x: i32, y: i32) -> i32 {\n    if x > 0 {\n        if y > 0 {\n            if x > y {\n                return x;\n            }\n        }\n    }\n    y\n}\n",
    )
    .unwrap();
    fs::write(
        repo.path().join("src/ui/panel.rs"),
        "use crate::db::repo;\npub fn render() -> i32 { 1 }\n",
    )
    .unwrap();

    let (is_err, rec_bad) = call_tool(
        &mut state,
        3,
        "record_step_result",
        json!({ "step_id": step_id }),
    );
    assert!(
        !is_err,
        "record_step_result must not fail parsing applied edits: {rec_bad}"
    );
    assert_eq!(rec_bad["step"]["status"], "Gated");
    assert_eq!(rec_bad["verdict"]["passed"], false);

    let reasons: Vec<String> = rec_bad["verdict"]["blocking_reasons"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    assert!(
        reasons
            .iter()
            .any(|r| r.contains("Max complexity limit exceeded")),
        "expected MaxComplexity block, got: {reasons:?}"
    );
    assert!(
        reasons.iter().any(|r| r.contains("Forbidden import rule")),
        "expected ForbidImport block on untracked file, got: {reasons:?}"
    );

    let warnings: Vec<String> = rec_bad["verdict"]["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    assert!(
        warnings.iter().any(|w| w.contains("Breaking public signature")),
        "expected breaking-signature warning against HEAD even after graph refresh, got: {warnings:?}"
    );

    // Now fix both files cleanly (preserving signature, low complexity, no forbidden import)
    fs::write(
        repo.path().join("src/lib.rs"),
        "// header line 1\n// header line 2\npub fn compute(x: i32) -> i32 {\n    let doubled = x * 2;\n    doubled + 1\n}\n",
    )
    .unwrap();
    fs::write(
        repo.path().join("src/ui/panel.rs"),
        "pub fn render() -> i32 { 42 }\n",
    )
    .unwrap();

    let (is_err, rec_good) = call_tool(
        &mut state,
        4,
        "record_step_result",
        json!({ "step_id": step_id }),
    );
    assert!(!is_err, "clean applied edits should pass: {rec_good}");
    assert_eq!(rec_good["step"]["status"], "Gated");
    assert_eq!(rec_good["verdict"]["passed"], true);
}

#[test]
fn test_zero_copy_paste_mcp_loop_with_feedback_live_validate_and_autoloaded_rules() {
    let repo = TempDir::new("zero-copy-paste");
    let repo_id = init_harness_repo(
        repo.path(),
        "Zero copy-paste MCP workflow test repo.",
        "pub fn greet() -> i32 {\n    1\n}\n",
    );

    let mut state = McpServerState::new(repo.path().to_path_buf());
    let _ = rpc_call(
        &mut state,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
    );

    // 1. Agent understands codebase via Ultron MCP instead of raw grepping
    let (ov_err, overview) = call_tool(&mut state, 2, "get_codebase_overview", json!({}));
    assert!(!ov_err, "overview failed: {overview}");
    assert_eq!(overview["total_files"], 3);

    let (br_err, blast) = call_tool(
        &mut state,
        3,
        "get_blast_radius",
        json!({ "target_file": "src/lib.rs" }),
    );
    assert!(!br_err, "blast radius failed: {blast}");
    assert_eq!(blast["target_file"], "src/lib.rs");

    // 2. Agent proposes plan from plain-English goal
    let (prop_err, proposed) = call_tool(
        &mut state,
        4,
        "propose_plan",
        json!({ "goal": "update greet in src/lib.rs" }),
    );
    assert!(!prop_err, "propose_plan(goal) failed: {proposed}");
    let step_id = proposed["created_steps"][0]["id"]
        .as_str()
        .expect("step id")
        .to_string();

    // Human approves the drafted step
    let store = SqliteStore::open(repo.path().join(".ultron/harness.db")).unwrap();
    store.approve_step_plan(&step_id).unwrap();

    // 3. One-call start_next_step returns claimed step, goal, rendered context, and target file contents
    let (start_err, start_payload) = call_tool(&mut state, 5, "start_next_step", json!({}));
    assert!(!start_err, "start_next_step failed: {start_payload}");
    assert_eq!(start_payload["claimed"], true);
    assert_eq!(start_payload["active_step"]["id"], step_id);
    assert!(!start_payload["packet"]["step_title"]
        .as_str()
        .unwrap_or("")
        .is_empty());
    assert!(start_payload["rendered_context"]
        .as_str()
        .unwrap_or("")
        .contains("update greet"));
    assert!(start_payload["target_file_contents"]["src/lib.rs"]
        .as_str()
        .unwrap_or("")
        .contains("pub fn greet()"));

    // 4. Agent edits src/lib.rs on disk and validates LIVE workspace without hand-writing unified diff
    fs::write(
        repo.path().join("src/lib.rs"),
        "pub fn greet() -> i32 {\n    42\n}\n",
    )
    .unwrap();
    let (val_err, val_payload) = call_tool(&mut state, 6, "validate_diff", json!({}));
    assert!(!val_err, "live validate_diff failed: {val_payload}");
    assert_eq!(val_payload["passed"], true);
    assert_eq!(val_payload["source"], "live_workspace");

    // 5. Agent submits with summary -> persisted in SQLite
    let (rec_err, rec_payload) = call_tool(
        &mut state,
        7,
        "record_step_result",
        json!({ "summary": "Updated greet() to return 42" }),
    );
    assert!(!rec_err, "record_step_result failed: {rec_payload}");
    assert_eq!(
        rec_payload["step"]["agent_summary"],
        "Updated greet() to return 42"
    );
    assert!(rec_payload["plain_checks"].as_array().is_some());

    // 6. Human sends review feedback via Ultron -> agent receives it automatically on next start_next_step
    let with_fb = store
        .request_step_changes(&repo_id, &step_id, "Please add a doc comment to greet()")
        .unwrap();
    assert_eq!(with_fb.status, StepStatus::Running);
    assert_eq!(
        with_fb.human_feedback.as_deref(),
        Some("Please add a doc comment to greet()")
    );

    let (resume_err, resume_payload) = call_tool(&mut state, 8, "start_next_step", json!({}));
    assert!(
        !resume_err,
        "resume start_next_step failed: {resume_payload}"
    );
    assert_eq!(resume_payload["claimed"], false);
    assert_eq!(
        resume_payload["active_step"]["human_feedback"],
        "Please add a doc comment to greet()"
    );
    assert!(resume_payload["rendered_context"]
        .as_str()
        .unwrap_or("")
        .contains("Please add a doc comment to greet()"));

    // 7. MCP resources/read & prompts/get work natively
    let res_read = rpc_call(
        &mut state,
        json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "resources/read",
            "params": { "uri": "ultron://active-step" }
        }),
    );
    assert!(res_read["result"]["contents"][0]["text"]
        .as_str()
        .unwrap_or("")
        .contains("Please add a doc comment to greet()"));

    let prompt_get = rpc_call(
        &mut state,
        json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "prompts/get",
            "params": { "name": "work_next_step", "arguments": {} }
        }),
    );
    assert!(prompt_get["result"]["messages"][0]["content"]["text"]
        .as_str()
        .unwrap_or("")
        .contains("start_next_step"));

    // 8. Auto-loaded client rule syncing preserves existing CLAUDE.md and is idempotent
    fs::write(repo.path().join("CLAUDE.md"), "# Existing Team Rules\n").unwrap();
    let synced_1 = McpInstaller::sync_client_instructions("claude-code", repo.path()).unwrap();
    assert!(synced_1.iter().any(|p| p.ends_with("CLAUDE.md")));
    let _ = McpInstaller::sync_client_instructions("claude-code", repo.path()).unwrap();
    let claude_md = fs::read_to_string(repo.path().join("CLAUDE.md")).unwrap();
    assert!(claude_md.contains("# Existing Team Rules"));
    assert_eq!(claude_md.matches("<!-- ultron:start -->").count(), 1);

    let cursor_synced = McpInstaller::sync_client_instructions("cursor", repo.path()).unwrap();
    assert!(cursor_synced
        .iter()
        .any(|p| p.ends_with(".cursor/rules/ultron.mdc")));
    assert!(
        fs::read_to_string(repo.path().join(".cursor/rules/ultron.mdc"))
            .unwrap()
            .contains("alwaysApply: true")
    );
}

#[test]
fn test_antigravity_config_target_and_safe_json_merge() {
    let repo = TempDir::new("antigravity-cfg");
    let (target_path, is_global) =
        McpInstaller::client_config_target("antigravity", repo.path()).unwrap();
    assert!(is_global);
    let norm = target_path.to_string_lossy().replace('\\', "/");
    assert!(
        norm.ends_with(".gemini/config/mcp_config.json"),
        "expected ~/.gemini/config/mcp_config.json, got: {norm}"
    );

    let err = McpInstaller::connect_client("antigravity", repo.path(), false, Path::new("ultron"))
        .expect_err("antigravity without --global must refuse");
    assert!(err.to_string().contains(".gemini/config/mcp_config.json"));

    let cfg_path = repo.path().join("mcp_config.json");
    fs::write(
        &cfg_path,
        r#"{"mcpServers":{"existing":{"command":"foo","args":["bar"]}}}"#,
    )
    .unwrap();
    McpInstaller::merge_json_mcp_config(&cfg_path, Path::new("ultron"), &["mcp".to_string()])
        .unwrap();
    let parsed: Value = serde_json::from_str(&fs::read_to_string(&cfg_path).unwrap()).unwrap();
    assert_eq!(parsed["mcpServers"]["existing"]["command"], "foo");
    assert_eq!(parsed["mcpServers"]["ultron"]["command"], "ultron");
    assert_eq!(parsed["mcpServers"]["ultron"]["args"][0], "mcp");

    let bad_path = repo.path().join("bad_mcp_config.json");
    fs::write(&bad_path, "{ not valid json").unwrap();
    assert!(McpInstaller::merge_json_mcp_config(
        &bad_path,
        Path::new("ultron"),
        &["mcp".to_string()]
    )
    .is_err());
}

#[test]
fn test_mcp_docs_resource_read_clean_and_populated() {
    // Empty repo: reading ultron://docs must NOT create .ultron/docs/ on disk
    let empty_repo = TempDir::new("mcp-docs-empty");
    let mut state = McpServerState::new(empty_repo.path().to_path_buf());
    let empty_read = rpc_call(
        &mut state,
        json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "resources/read",
            "params": { "uri": "ultron://docs" }
        }),
    );
    let empty_content = &empty_read["result"]["contents"][0];
    assert_eq!(empty_content["mimeType"], "text/markdown");
    assert!(empty_content["text"]
        .as_str()
        .unwrap_or("")
        .contains("Ultron Embedded Docs Index"));
    assert!(!empty_repo.path().join(".ultron/docs").exists());

    // Populated inbox: reading ultron://docs syncs inbox and returns INDEX.md as text/markdown
    let doc_repo = TempDir::new("mcp-docs-full");
    fs::create_dir_all(doc_repo.path().join(".ultron/inbox")).unwrap();
    fs::write(
        doc_repo.path().join(".ultron/inbox/api_spec.md"),
        "# API Spec\n\n## Endpoints\nPOST /checkout\n",
    )
    .unwrap();
    let mut state2 = McpServerState::new(doc_repo.path().to_path_buf());
    let full_read = rpc_call(
        &mut state2,
        json!({
            "jsonrpc": "2.0",
            "id": 22,
            "method": "resources/read",
            "params": { "uri": "ultron://docs" }
        }),
    );
    let full_content = &full_read["result"]["contents"][0];
    assert_eq!(full_content["mimeType"], "text/markdown");
    assert!(full_content["text"]
        .as_str()
        .unwrap_or("")
        .contains("api-spec.md"));
}

#[test]
fn test_mcp_focus_pins_doc_slices_and_strict_gate() {
    let repo = TempDir::new("mcp-focus-strict");
    let repo_id = init_harness_repo(
        repo.path(),
        "Focus and strict gate test repo.",
        "pub fn greet() -> i32 {\n    1\n}\n",
    );
    fs::write(
        repo.path().join("src/reference.rs"),
        "pub fn reference_rule() -> &'static str { \"keep-concrete\" }\n",
    )
    .unwrap();
    fs::create_dir_all(repo.path().join(".ultron/inbox")).unwrap();
    fs::write(
        repo.path().join(".ultron/inbox/guide.md"),
        "# Guide\n\n## Greet Behavior\nUpdate greet cleanly without extra wrappers.\n",
    )
    .unwrap();
    ultron_harness::sync_inbox_docs(repo.path()).unwrap();

    // Configure focus pin (read-only src/reference.rs), strict_gate = true, and approved step touching src/lib.rs ONLY
    let step_id = {
        let store = SqliteStore::open(repo.path().join(".ultron/harness.db")).unwrap();
        store
            .set_focus_pin(&repo_id, "src/reference.rs", "file", true)
            .unwrap();
        store
            .update_cockpit_settings(&repo_id, "build", true)
            .unwrap();
        let step = store
            .create_step(
                &repo_id,
                ultron_store::NewStep {
                    id: None,
                    title: "Update greet behavior".into(),
                    intent: "Return 7 cleanly from greet".into(),
                    allowed_files: vec!["src/lib.rs".into()],
                    forbidden_files: vec![],
                    acceptance_criteria: vec![],
                    verify_cmd: None,
                    token_budget: 0,
                },
            )
            .unwrap();
        store.approve_step_plan(&step.id).unwrap();
        step.id
    };

    let mut state = McpServerState::new(repo.path().to_path_buf());
    let (start_err, started) = call_tool(&mut state, 1, "start_next_step", json!({}));
    assert!(!start_err, "start_next_step failed: {started}");
    assert_eq!(started["focus_read_only"], true);
    assert!(started["target_file_contents"]["src/lib.rs"]
        .as_str()
        .is_some());
    assert!(started["focus_file_contents"]["src/reference.rs"]
        .as_str()
        .is_some_and(|s| s.contains("reference_rule")));
    assert!(started["focus_file_contents"].get("src/lib.rs").is_none());
    assert!(!started["doc_slices"].as_array().unwrap().is_empty());
    // Allowed files remains strictly locked to src/lib.rs
    assert_eq!(
        started["active_step"]["allowed_files"],
        json!(["src/lib.rs"])
    );

    // Over-abstracted edit must be blocked automatically by strict_gate via validate_diff
    let over_diff = "\
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,3 +1,11 @@
 pub fn greet() -> i32 {
     1
 }
+pub trait GreetTrait {
+    fn run(&self) -> i32;
+}
+pub struct GreetImpl;
+impl GreetTrait for GreetImpl {
+    fn run(&self) -> i32 { 7 }
+}
+pub fn forward_greet(g: &GreetImpl) -> i32 { g.run() }
";
    let (val_err, val_res) = call_tool(
        &mut state,
        2,
        "validate_diff",
        json!({ "step_id": step_id, "diff_text": over_diff }),
    );
    assert!(!val_err);
    assert_eq!(val_res["passed"], false);
    assert!(val_res["blocking_reasons"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r.as_str().unwrap_or("").contains("Over-abstracted diff")));

    // MCP propose_plan(goal=...) must honor Focus pins stored in SQLite (src/reference.rs)
    let (plan_err, plan_res) = call_tool(
        &mut state,
        3,
        "propose_plan",
        json!({ "goal": "adjust shared helper cleanly" }),
    );
    assert!(!plan_err, "propose_plan failed: {plan_res}");
    assert!(plan_res["created_steps"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["allowed_files"].as_array().unwrap().iter())
        .any(|f| f.as_str() == Some("src/reference.rs")));
}

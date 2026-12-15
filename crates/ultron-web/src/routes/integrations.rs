//! MCP client integration and Git pre-commit hook routes.

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::State;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use ultron_harness::{
    install_pre_commit_hook, pre_commit_hook_status, uninstall_pre_commit_hook, HookStatus,
};
use ultron_mcp::McpInstaller;

use crate::{Result, WebAppState};

#[derive(Debug, Deserialize)]
pub struct ConnectClientRequest {
    pub client: String,
    pub global: Option<bool>,
    pub sync_instructions: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct ToggleHookRequest {
    pub enabled: bool,
}

fn hook_status_str(status: HookStatus) -> &'static str {
    match status {
        HookStatus::Installed => "installed",
        HookStatus::NotInstalled => "not_installed",
        HookStatus::ForeignHook => "foreign_hook",
    }
}

pub(crate) fn build_integrations_value(repo_root: &std::path::Path) -> Value {
    let status = pre_commit_hook_status(repo_root).unwrap_or(HookStatus::NotInstalled);
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ultron"));
    let generic_snippet = McpInstaller::connect_client("generic", repo_root, false, &exe)
        .map(|o| o.snippet)
        .unwrap_or_default();

    let client_specs = [
        ("claude-code", "Claude Code"),
        ("cursor", "Cursor"),
        ("windsurf", "Windsurf"),
        ("vscode", "VS Code"),
        ("antigravity", "Antigravity"),
        ("codex", "Codex CLI"),
        ("claude-desktop", "Claude Desktop"),
    ];

    let clients = client_specs
        .into_iter()
        .filter_map(|(id, label)| {
            let (path, global) = McpInstaller::client_config_target(id, repo_root)?;
            Some(json!({
                "id": id,
                "label": label,
                "global": global,
                "connected": McpInstaller::is_client_configured(id, repo_root),
                "config_path": path.to_string_lossy(),
            }))
        })
        .collect::<Vec<_>>();

    let starter_prompt = "Call Ultron MCP `start_next_step` (or `get_codebase_overview` + `propose_plan` if no approved step exists), validate live edits with `validate_diff`, and finish with `record_step_result`.";

    json!({
        "hook_status": hook_status_str(status),
        "clients": clients,
        "generic_snippet": generic_snippet,
        "starter_prompt": starter_prompt,
    })
}

pub async fn get_integrations(State(state): State<Arc<WebAppState>>) -> Result<Json<Value>> {
    Ok(Json(build_integrations_value(&state.repo_root)))
}

pub async fn post_connect_client(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<ConnectClientRequest>,
) -> Result<Json<Value>> {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ultron"));
    let outcome = McpInstaller::connect_client(
        &req.client,
        &state.repo_root,
        req.global.unwrap_or(false),
        &exe,
    )?;
    let synced_files = if req.sync_instructions.unwrap_or(true) {
        McpInstaller::sync_client_instructions(&outcome.client, &state.repo_root)?
            .into_iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let instructions_path = synced_files.first().cloned();
    Ok(Json(json!({
        "client": outcome.client,
        "written": outcome.written,
        "path": outcome.path.map(|p| p.to_string_lossy().to_string()),
        "snippet": outcome.snippet,
        "instructions_path": instructions_path,
        "synced_instruction_files": synced_files,
    })))
}

pub async fn post_toggle_hook(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<ToggleHookRequest>,
) -> Result<Json<Value>> {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ultron"));
    if req.enabled {
        let _ = install_pre_commit_hook(&state.repo_root, &exe)?;
    } else {
        let _ = uninstall_pre_commit_hook(&state.repo_root)?;
    }
    let status = pre_commit_hook_status(&state.repo_root)?;
    Ok(Json(json!({
        "hook_status": hook_status_str(status),
    })))
}

//! Control Room REST route handlers organized by domain: status/codebase, vision, steps, integrations.

mod cockpit;
mod cockpit_io;
mod integrations;
mod step_runner;
mod steps;
mod vision;

use std::sync::Arc;

use axum::extract::State;
use axum::Json;
use serde::Serialize;
use serde_json::{json, Value};
use ultron_core::{calculate_health_score, detect_cycles, scan_anti_patterns, PlanStep, VisionDoc};
use ultron_harness::{summarize_codebase, HarnessConfig, BUILTIN_CLI_RUNNERS};

use crate::{Result, WebAppState, WebError};

pub use cockpit::{
    delete_chat_message, get_cockpit, post_clear_chat, post_cockpit_grounding, post_cockpit_prompt,
    put_cockpit_settings,
};
pub use cockpit_io::{get_docs, get_focus_pins, post_focus_pin, post_upload_doc};
pub use integrations::{
    get_integrations, post_connect_client, post_toggle_hook, ConnectClientRequest,
    ToggleHookRequest,
};
pub use step_runner::{run_step, RunStepRequest};
pub use steps::{
    abort_step, approve_step_plan, create_step, delete_step, gate_step, get_step_diff, list_steps,
    merge_step, post_propose_plan, post_step_feedback, rollback_step, update_step,
    CreateStepRequest, GateStepRequest, MergeStepRequest, ProposePlanRequest, StepFeedbackRequest,
    UpdateStepRequest,
};
pub use vision::{
    get_vision, post_protect_file, post_vision_lock, post_vision_unlock, put_vision,
    ProtectFileRequest, UpdateVisionRequest,
};

#[derive(Debug, Serialize)]
pub struct RunnerOption {
    pub name: String,
    pub allow_auto_edit: bool,
}

pub(crate) fn sync_vision_or_404(state: &WebAppState) -> Result<VisionDoc> {
    let vp = state.vision_path();
    if !vp.is_file() {
        return Err(WebError::NotFound(
            "No .ultron/vision.md found; run `ultron init` first.".to_string(),
        ));
    }
    Ok(state.store.sync_and_verify_vision(&state.repo_id, &vp)?)
}

pub(crate) fn require_locked_clean_vision(state: &WebAppState) -> Result<VisionDoc> {
    let vision = sync_vision_or_404(state)?;
    if !vision.locked || vision.dirty {
        return Err(WebError::Conflict(
            "Vision lock check failed: .ultron/vision.md is unlocked or dirty. Lock it before running or gating steps."
                .to_string(),
        ));
    }
    Ok(vision)
}

pub(crate) fn find_repo_step(state: &WebAppState, step_id: &str) -> Result<PlanStep> {
    state
        .store
        .get_step_for_repo(&state.repo_id, step_id)?
        .ok_or_else(|| WebError::NotFound(format!("Step '{step_id}' not found")))
}

pub(crate) fn collect_runner_options(cfg: &HarnessConfig) -> Vec<RunnerOption> {
    let mut options = vec![
        RunnerOption {
            name: "packet".to_string(),
            allow_auto_edit: true,
        },
        RunnerOption {
            name: "api".to_string(),
            allow_auto_edit: true,
        },
    ];
    let mut custom: Vec<String> = cfg.runners.keys().cloned().collect();
    custom.sort();
    for name in custom {
        if name != "packet" && name != "api" {
            options.push(RunnerOption {
                allow_auto_edit: cfg.runners[&name].allow_auto_edit,
                name,
            });
        }
    }
    for builtin in BUILTIN_CLI_RUNNERS {
        if !cfg.runners.contains_key(*builtin) {
            options.push(RunnerOption {
                name: (*builtin).to_string(),
                allow_auto_edit: false,
            });
        }
    }
    options
}

pub async fn get_status(State(state): State<Arc<WebAppState>>) -> Result<Json<Value>> {
    let vp = state.vision_path();
    let vision = if vp.is_file() {
        Some(state.store.sync_and_verify_vision(&state.repo_id, &vp)?)
    } else {
        None
    };

    let steps = state.store.list_steps(&state.repo_id)?;
    let active_step = state.store.get_active_step(&state.repo_id)?;
    let telemetry = state.store.telemetry_summary(&state.repo_id)?;
    let revision = state.store.state_revision(&state.repo_id)?;
    let cfg = HarnessConfig::load(&state.repo_root).unwrap_or_default();

    let (files_count, edges_count, cycles_count, health_score) = {
        let graph = state.graph.read().await;
        let anti_patterns = scan_anti_patterns(&graph);
        let health = calculate_health_score(&graph, &anti_patterns);
        let cycles = detect_cycles(&graph);
        (graph.file_count(), graph.edge_count(), cycles.len(), health)
    };

    Ok(Json(json!({
        "repo_id": state.repo_id,
        "repo_root": state.repo_root.to_string_lossy(),
        "revision": revision,
        "files_count": files_count,
        "edges_count": edges_count,
        "cycles_count": cycles_count,
        "health_score": health_score,
        "vision": vision,
        "active_step": active_step,
        "steps_count": steps.len(),
        "telemetry": telemetry,
        "runners": collect_runner_options(&cfg),
    })))
}

pub async fn get_revision(State(state): State<Arc<WebAppState>>) -> Result<Json<Value>> {
    let revision = state.store.state_revision(&state.repo_id)?;
    Ok(Json(json!({ "revision": revision })))
}

pub async fn get_telemetry(State(state): State<Arc<WebAppState>>) -> Result<Json<Value>> {
    let summary = state.store.telemetry_summary(&state.repo_id)?;
    Ok(Json(serde_json::to_value(summary).unwrap_or(Value::Null)))
}

pub async fn get_codebase(State(state): State<Arc<WebAppState>>) -> Result<Json<Value>> {
    state.refresh_graph().await;
    let vision = sync_vision_or_404(&state)?;
    let graph = state.graph.read().await;
    let overview = summarize_codebase(&graph, &vision);
    Ok(Json(serde_json::to_value(overview).unwrap_or(Value::Null)))
}

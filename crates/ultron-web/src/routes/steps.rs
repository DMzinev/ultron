//! Plan step CRUD, execution, gating, feedback, merge, rollback, and abort routes.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use ultron_core::{PlanStep, StepStatus, StructuralRule, TelemetryEvent, VisionDoc};
use ultron_harness::{
    analyze_diff_abstraction, detect_verify_command, evaluate_diff_gate, humanize_gate_verdict,
    parse_unified_diff, propose_steps_with_focus, step_diff_root, summarize_diff_changes,
    translate_technical_result, GateOptions, HarnessConfig, HarnessWorkspace, WorktreeManager,
};
use ultron_store::NewStep;

use super::{find_repo_step, require_locked_clean_vision, sync_vision_or_404};
use crate::{Result, WebAppState, WebError};

#[derive(Debug, Deserialize)]
pub struct CreateStepRequest {
    pub id: Option<String>,
    pub title: String,
    pub intent: Option<String>,
    #[serde(default)]
    pub allowed_files: Vec<String>,
    #[serde(default)]
    pub forbidden_files: Vec<String>,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
    pub verify_cmd: Option<String>,
    pub token_budget: Option<usize>,
}

#[derive(Debug, Deserialize, Default)]
pub struct GateStepRequest {
    pub strict: Option<bool>,
    pub run_verify_cmd: Option<bool>,
}

#[derive(Debug, Deserialize, Default)]
pub struct MergeStepRequest {
    pub force: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct ProposePlanRequest {
    pub goal: String,
}

#[derive(Debug, Deserialize)]
pub struct UpdateStepRequest {
    pub title: String,
    pub intent: Option<String>,
    #[serde(default)]
    pub allowed_files: Vec<String>,
    #[serde(default)]
    pub forbidden_files: Vec<String>,
    pub verify_cmd: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct StepFeedbackRequest {
    pub feedback: String,
}

pub async fn post_propose_plan(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<ProposePlanRequest>,
) -> Result<(StatusCode, Json<Value>)> {
    let goal = req.goal.trim();
    if goal.is_empty() {
        return Err(WebError::BadRequest(
            "Describe what you want to build or fix first".to_string(),
        ));
    }

    state.refresh_graph().await;
    let vision = sync_vision_or_404(&state)?;
    let pinned_files: Vec<String> = state
        .store
        .list_focus_pins(&state.repo_id)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.kind == "file")
        .map(|p| p.path)
        .collect();
    let graph = state.graph.read().await;
    let proposals =
        propose_steps_with_focus(&state.repo_root, &graph, &vision, goal, &pinned_files);
    drop(graph);

    let mut created_steps = Vec::with_capacity(proposals.len());
    for prop in &proposals {
        let step = state.store.create_step(
            &state.repo_id,
            NewStep {
                id: None,
                title: prop.title.clone(),
                intent: prop.intent.clone(),
                allowed_files: prop.allowed_files.clone(),
                forbidden_files: prop.forbidden_files.clone(),
                acceptance_criteria: vec!["Changes stay in approved files and checks pass".into()],
                verify_cmd: prop.verify_cmd.clone(),
                token_budget: 0,
            },
        )?;
        created_steps.push(step);
    }

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "steps": created_steps,
            "proposals": proposals,
        })),
    ))
}

pub async fn list_steps(State(state): State<Arc<WebAppState>>) -> Result<Json<Vec<PlanStep>>> {
    Ok(Json(state.store.list_steps(&state.repo_id)?))
}

pub async fn create_step(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<CreateStepRequest>,
) -> Result<(StatusCode, Json<PlanStep>)> {
    let title = req.title.trim().to_string();
    if title.is_empty() {
        return Err(WebError::BadRequest(
            "Step title cannot be empty".to_string(),
        ));
    }
    let intent = req
        .intent
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| title.clone());
    let verify_cmd = req
        .verify_cmd
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| detect_verify_command(&state.repo_root));

    let step = state.store.create_step(
        &state.repo_id,
        NewStep {
            id: req.id.filter(|s| !s.trim().is_empty()),
            title,
            intent,
            allowed_files: req.allowed_files,
            forbidden_files: req.forbidden_files,
            acceptance_criteria: req.acceptance_criteria,
            verify_cmd,
            token_budget: req.token_budget.unwrap_or(0),
        },
    )?;

    Ok((StatusCode::CREATED, Json(step)))
}

pub async fn update_step(
    State(state): State<Arc<WebAppState>>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<UpdateStepRequest>,
) -> Result<Json<PlanStep>> {
    let existing = find_repo_step(&state, &id)?;
    if existing.status != StepStatus::Draft {
        return Err(WebError::Conflict(format!(
            "Only draft steps can be edited (step '{}' is '{}').",
            existing.id,
            existing.status.as_str()
        )));
    }

    let title = req.title.trim().to_string();
    if title.is_empty() {
        return Err(WebError::BadRequest(
            "Step title cannot be empty".to_string(),
        ));
    }
    let intent = req
        .intent
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| title.clone());
    let verify_cmd = req
        .verify_cmd
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let updated = state.store.update_draft_step(
        &state.repo_id,
        &id,
        title,
        intent,
        req.allowed_files,
        req.forbidden_files,
        verify_cmd,
    )?;
    Ok(Json(updated))
}

pub async fn delete_step(
    State(state): State<Arc<WebAppState>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>> {
    let existing = find_repo_step(&state, &id)?;
    if existing.status != StepStatus::Draft {
        return Err(WebError::Conflict(format!(
            "Only draft steps can be deleted (step '{}' is '{}').",
            existing.id,
            existing.status.as_str()
        )));
    }
    state.store.delete_draft_step(&state.repo_id, &id)?;
    Ok(Json(json!({ "deleted": id })))
}

pub async fn approve_step_plan(
    State(state): State<Arc<WebAppState>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<PlanStep>> {
    let _ = find_repo_step(&state, &id)?;
    Ok(Json(state.store.approve_step_plan(&id)?))
}

pub async fn post_step_feedback(
    State(state): State<Arc<WebAppState>>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<StepFeedbackRequest>,
) -> Result<Json<PlanStep>> {
    let _ = find_repo_step(&state, &id)?;
    let updated = state
        .store
        .request_step_changes(&state.repo_id, &id, &req.feedback)?;
    Ok(Json(updated))
}

fn build_agent_prompt(step: &PlanStep, vision: &VisionDoc) -> String {
    let allowed = if step.allowed_files.is_empty() {
        "the step's target files".to_string()
    } else {
        step.allowed_files.join(", ")
    };
    let protected: Vec<String> = vision
        .rules
        .iter()
        .filter_map(|r| match r {
            StructuralRule::ProtectedPath(p) => Some(p.clone()),
            _ => None,
        })
        .chain(step.forbidden_files.iter().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let verify_line = step
        .verify_cmd
        .as_deref()
        .map(|c| format!("\n- Run check before finishing: `{c}`"))
        .unwrap_or_default();
    let protect_line = if protected.is_empty() {
        String::new()
    } else {
        format!("\n- Do NOT touch protected files: {}", protected.join(", "))
    };
    let feedback_line = step
        .human_feedback
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|fb| format!("\n- Human feedback to address: {}", fb.trim()))
        .unwrap_or_default();
    format!(
        "Work on step `{}` ({}) in this repository.\n- Goal: {}\n- Only edit: {}{}{}{}\n\nIf Ultron MCP is connected, just call `start_next_step`, check live edits with `validate_diff`, and finish with `record_step_result`.",
        step.id, step.title, step.intent, allowed, protect_line, verify_line, feedback_line
    )
}

pub async fn get_step_diff(
    State(state): State<Arc<WebAppState>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>> {
    let step = find_repo_step(&state, &id)?;
    let vision = sync_vision_or_404(&state)?;
    let agent_prompt = build_agent_prompt(&step, &vision);
    let plain_checks = step
        .last_gate
        .as_ref()
        .map(|v| humanize_gate_verdict(v, &step))
        .unwrap_or_default();

    if !matches!(step.status, StepStatus::Running | StepStatus::Gated) {
        let human_summary =
            translate_technical_result(&step, step.last_gate.as_ref(), &plain_checks, &[], None);
        return Ok(Json(json!({
            "step_id": step.id,
            "diff": "",
            "touched_files": [],
            "change_summary": [],
            "plain_checks": plain_checks,
            "abstraction": Value::Null,
            "human_summary": human_summary,
            "agent_prompt": agent_prompt,
            "agent_summary": step.agent_summary,
            "human_feedback": step.human_feedback,
        })));
    }

    let diff_root = step_diff_root(&state.repo_root, &step);
    if !diff_root.exists() {
        let human_summary =
            translate_technical_result(&step, step.last_gate.as_ref(), &plain_checks, &[], None);
        return Ok(Json(json!({
            "step_id": step.id,
            "diff": "",
            "touched_files": [],
            "change_summary": [],
            "plain_checks": plain_checks,
            "abstraction": Value::Null,
            "human_summary": human_summary,
            "agent_prompt": agent_prompt,
            "agent_summary": step.agent_summary,
            "human_feedback": step.human_feedback,
        })));
    }

    let diff_root_clone = diff_root.clone();
    let graph_clone = state.graph.read().await.clone();
    let (diff, parsed, change_summary, abstraction) =
        tokio::task::spawn_blocking(move || -> ultron_harness::Result<_> {
            let diff = WorktreeManager::capture_worktree_diff(&diff_root_clone)?;
            let parsed = parse_unified_diff(&diff);
            let summary = summarize_diff_changes(&diff_root_clone, &graph_clone, &diff, true);
            let abstraction = analyze_diff_abstraction(&diff_root_clone, &graph_clone, &diff, true);
            Ok((diff, parsed, summary, abstraction))
        })
        .await
        .map_err(|e| WebError::Internal(e.to_string()))??;
    let human_summary = translate_technical_result(
        &step,
        step.last_gate.as_ref(),
        &plain_checks,
        &change_summary,
        Some(&abstraction),
    );

    Ok(Json(json!({
        "step_id": step.id,
        "diff": diff,
        "touched_files": parsed.touched_files,
        "change_summary": change_summary,
        "plain_checks": plain_checks,
        "abstraction": abstraction,
        "human_summary": human_summary,
        "agent_prompt": agent_prompt,
        "agent_summary": step.agent_summary,
        "human_feedback": step.human_feedback,
    })))
}

pub async fn gate_step(
    State(state): State<Arc<WebAppState>>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<GateStepRequest>>,
) -> Result<Json<Value>> {
    let req = body.map(|b| b.0).unwrap_or_default();
    let vision = require_locked_clean_vision(&state)?;
    let step = find_repo_step(&state, &id)?;
    if !matches!(step.status, StepStatus::Running | StepStatus::Gated) {
        return Err(WebError::BadRequest(format!(
            "Step '{}' is '{}' (must be 'running' or 'gated' to run gate).",
            step.id,
            step.status.as_str()
        )));
    }

    let cfg = HarnessConfig::load(&state.repo_root)?;
    let cockpit_settings = state.store.get_cockpit_settings(&state.repo_id)?;
    state.refresh_graph().await;
    let graph = state.graph.read().await.clone();
    let diff_root = step_diff_root(&state.repo_root, &step);
    let gate_opts = GateOptions {
        strict_heuristics: req.strict.unwrap_or(false)
            || cfg.strict_heuristics
            || cockpit_settings.strict_gate,
        run_verify_cmd: req.run_verify_cmd.unwrap_or(true),
        verify_timeout_secs: cfg.timeout_secs,
        diff_already_applied: true,
    };

    let step_for_gate = step.clone();
    let (diff_text, verdict, summary, abstraction) =
        tokio::task::spawn_blocking(move || -> ultron_harness::Result<_> {
            let diff = WorktreeManager::capture_worktree_diff(&diff_root)?;
            let verdict = evaluate_diff_gate(
                &diff_root,
                &graph,
                &vision,
                &step_for_gate,
                &diff,
                &gate_opts,
            )?;
            let summary = summarize_diff_changes(&diff_root, &graph, &diff, true);
            let abstraction = analyze_diff_abstraction(&diff_root, &graph, &diff, true);
            Ok((diff, verdict, summary, abstraction))
        })
        .await
        .map_err(|e| WebError::Internal(e.to_string()))??;

    let updated = state.store.mark_step_gated(&step.id, &verdict)?;
    let plain_checks = humanize_gate_verdict(&verdict, &updated);
    let human_summary = translate_technical_result(
        &updated,
        Some(&verdict),
        &plain_checks,
        &summary,
        Some(&abstraction),
    );
    state.store.record_telemetry(
        &state.repo_id,
        &TelemetryEvent {
            step_id: Some(step.id.clone()),
            actor: "web-gate".to_string(),
            packet_tokens: 0,
            neighborhood_baseline_tokens: 0,
            gate_passed: verdict.passed,
            blocked_count: verdict.blocking_reasons.len(),
            created_at: String::new(),
        },
    )?;

    Ok(Json(json!({
        "step": updated,
        "verdict": verdict,
        "diff": diff_text,
        "plain_checks": plain_checks,
        "human_summary": human_summary,
    })))
}

pub async fn merge_step(
    State(state): State<Arc<WebAppState>>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<MergeStepRequest>>,
) -> Result<Json<PlanStep>> {
    let force = body.and_then(|b| b.0.force).unwrap_or(false);
    let vision = sync_vision_or_404(&state)?;
    if (!vision.locked || vision.dirty) && !force {
        return Err(WebError::Conflict(
            "Cannot merge step while vision is unlocked or dirty.".to_string(),
        ));
    }

    let step = find_repo_step(&state, &id)?;
    if step.status != StepStatus::Gated {
        return Err(WebError::BadRequest(format!(
            "Step '{}' has status '{}' (must be 'gated' before merging).",
            step.id,
            step.status.as_str()
        )));
    }

    let gate_passed = step.last_gate.as_ref().is_some_and(|g| g.passed);
    if !gate_passed && !force {
        return Err(WebError::BadRequest(format!(
            "Step '{}' has not passed its guardrail gate.",
            step.id
        )));
    }

    let _wt_guard = state.worktree_lock.lock().await;
    let repo_root = state.repo_root.clone();
    let step_id = step.id.clone();
    let merged = tokio::task::spawn_blocking(move || {
        HarnessWorkspace::open(&repo_root)?.merge_step(&step_id, force)
    })
    .await
    .map_err(|e| WebError::Internal(e.to_string()))??;

    state.refresh_graph().await;
    Ok(Json(merged))
}

pub async fn rollback_step(
    State(state): State<Arc<WebAppState>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<PlanStep>> {
    let step = find_repo_step(&state, &id)?;
    if !matches!(step.status, StepStatus::Running | StepStatus::Gated) {
        return Err(WebError::BadRequest(format!(
            "Step '{}' has status '{}' and cannot be rolled back.",
            step.id,
            step.status.as_str()
        )));
    }

    let _wt_guard = state.worktree_lock.lock().await;
    let repo_root = state.repo_root.clone();
    let step_id = step.id.clone();
    let rolled = tokio::task::spawn_blocking(move || {
        HarnessWorkspace::open(&repo_root)?.rollback_step(Some(&step_id))
    })
    .await
    .map_err(|e| WebError::Internal(e.to_string()))??;

    state.refresh_graph().await;
    Ok(Json(rolled))
}

pub async fn abort_step(
    State(state): State<Arc<WebAppState>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<PlanStep>> {
    let step = find_repo_step(&state, &id)?;
    if step.status != StepStatus::Running {
        return Err(WebError::BadRequest(format!(
            "Step '{}' has status '{}' (only 'running' steps can be aborted).",
            step.id,
            step.status.as_str()
        )));
    }

    let _wt_guard = state.worktree_lock.lock().await;
    let repo_root = state.repo_root.clone();
    let step_id = step.id.clone();
    let aborted = tokio::task::spawn_blocking(move || {
        HarnessWorkspace::open(&repo_root)?.abort_step(Some(&step_id))
    })
    .await
    .map_err(|e| WebError::Internal(e.to_string()))??;

    Ok(Json(aborted))
}

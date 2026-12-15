//! Plan step CRUD, execution, gating, feedback, merge, rollback, and abort routes.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use ultron_core::{ExecutionMode, PlanStep, StepStatus, StructuralRule, TelemetryEvent, VisionDoc};
use ultron_harness::{
    analyze_diff_abstraction, compile_surgical_context_with_focus, detect_verify_command,
    evaluate_diff_gate, execute_api_runner, execute_runner_with_pid_hook, humanize_gate_verdict,
    parse_unified_diff, propose_steps_from_goal, render_packet, slice_docs_for_query,
    step_diff_root, summarize_diff_changes, ApiRunnerConfig, GateOptions, HarnessConfig,
    HarnessWorkspace, PacketFormat, RunnerRequest, WorktreeManager, BUILTIN_CLI_RUNNERS,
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
pub struct RunStepRequest {
    pub runner: Option<String>,
    pub format: Option<String>,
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
    let graph = state.graph.read().await;
    let proposals = propose_steps_from_goal(&state.repo_root, &graph, &vision, goal);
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

pub async fn run_step(
    State(state): State<Arc<WebAppState>>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<RunStepRequest>>,
) -> Result<Json<Value>> {
    let req = body.map(|b| b.0).unwrap_or_default();
    let vision = require_locked_clean_vision(&state)?;
    let step = find_repo_step(&state, &id)?;

    let can_rerun_feedback = step.status == StepStatus::Running
        && step.runner_pid.is_none()
        && step.human_feedback.is_some();
    if !matches!(step.status, StepStatus::Approved | StepStatus::Gated) && !can_rerun_feedback {
        return Err(WebError::BadRequest(format!(
            "Step '{}' is '{}' and must be 'approved' or 'gated' before running.",
            step.id,
            step.status.as_str()
        )));
    }

    if let Some(active) = state.store.get_active_step(&state.repo_id)? {
        if active.id != step.id {
            return Err(WebError::Conflict(format!(
                "Active step '{}' is already '{}'; resolve it before running '{}'.",
                active.id,
                active.status.as_str(),
                step.id
            )));
        }
    }

    let mut cfg = HarnessConfig::load(&state.repo_root)?;
    let cockpit_settings = state.store.get_cockpit_settings(&state.repo_id)?;
    let effective_strict = cfg.strict_heuristics || cockpit_settings.strict_gate;
    cfg.strict_heuristics = effective_strict;

    let runner = req
        .runner
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| cfg.default_runner.clone());

    state.refresh_graph().await;
    let graph = state.graph.read().await.clone();
    let pins = state.store.list_focus_pins(&state.repo_id).unwrap_or_default();
    let mut pinned_files = Vec::new();
    let mut pinned_doc_terms = Vec::new();
    for pin in pins {
        if pin.kind == "doc" {
            pinned_doc_terms.push(pin.path);
        } else {
            pinned_files.push(pin.path);
        }
    }
    let query = format!("{} {} {}", step.title, step.intent, pinned_doc_terms.join(" "));
    let doc_slices = slice_docs_for_query(&state.repo_root, &query, 1200)
        .map(|r| r.slices)
        .unwrap_or_default();
    let packet = compile_surgical_context_with_focus(
        &state.repo_root,
        &graph,
        &vision,
        &step,
        &pinned_files,
        &doc_slices,
    )?;

    if runner == "packet" {
        let fmt = req
            .format
            .as_deref()
            .unwrap_or("markdown")
            .parse::<PacketFormat>()
            .unwrap_or(PacketFormat::Markdown);
        let rendered = render_packet(&packet, fmt);
        state.store.record_telemetry(
            &state.repo_id,
            &TelemetryEvent {
                step_id: Some(step.id.clone()),
                actor: "packet".to_string(),
                packet_tokens: packet.packet_tokens,
                neighborhood_baseline_tokens: packet.neighborhood_baseline_tokens,
                gate_passed: true,
                blocked_count: 0,
                created_at: String::new(),
            },
        )?;
        return Ok(Json(json!({
            "step": step,
            "runner": "packet",
            "packet": packet,
            "rendered": rendered,
            "diff": null,
            "verdict": null,
        })));
    }

    if runner == "api" {
        ApiRunnerConfig::from_env_and_config(&cfg)
            .map_err(|e| WebError::BadRequest(e.to_string()))?;
    } else {
        let profile = cfg.runners.get(&runner);
        if profile.is_none() && !BUILTIN_CLI_RUNNERS.contains(&runner.as_str()) {
            return Err(WebError::BadRequest(format!("Unknown runner '{runner}'")));
        }
        if !profile.is_some_and(|p| p.allow_auto_edit) {
            return Err(WebError::BadRequest(format!(
                "Runner '{runner}' requires allow_auto_edit = true in .ultron/config.toml before executing from UI."
            )));
        }
    }

    let expected_started_at = {
        let _wt_guard = state.worktree_lock.lock().await;
        let step_id_wt = step.id.clone();
        let reuse_existing = can_rerun_feedback
            && step
                .worktree_path
                .as_deref()
                .is_some_and(|p| std::path::Path::new(p).exists());
        let wt_existed_before = state
            .repo_root
            .join(".ultron/worktrees")
            .join(&step.id)
            .exists();

        let (wt_branch, wt_path_for_run) = if reuse_existing {
            (
                step.worktree_branch.clone(),
                step.worktree_path.clone().unwrap(),
            )
        } else {
            let repo_root_wt = state.repo_root.clone();
            let wt = tokio::task::spawn_blocking(move || {
                WorktreeManager::new(repo_root_wt).spawn_step_worktree(&step_id_wt)
            })
            .await
            .map_err(|e| WebError::Internal(e.to_string()))??;
            (Some(wt.branch), wt.path.to_string_lossy().to_string())
        };

        let started = match state.store.start_step(
            &state.repo_id,
            &step.id,
            ExecutionMode::Worktree,
            wt_branch.as_deref(),
            Some(&wt_path_for_run),
            None,
        ) {
            Ok(s) => s,
            Err(err) => {
                if !reuse_existing && !wt_existed_before {
                    let repo_root_clean = state.repo_root.clone();
                    let id_clean = step.id.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = WorktreeManager::new(repo_root_clean).remove_worktree(&id_clean);
                    })
                    .await;
                }
                return Err(err.into());
            }
        };
        (wt_path_for_run, started.started_at)
    };
    let wt_path_str = expected_started_at.0;
    let run_token = expected_started_at.1;
    let wt_path = std::path::PathBuf::from(&wt_path_str);

    let run_req = RunnerRequest {
        runner: runner.clone(),
        allow_auto_edit_flag: false,
        packet: packet.clone(),
        worktree_path: wt_path.clone(),
        timeout_secs: cfg.timeout_secs,
    };

    let run_result: Result<(String, String)> = if runner == "api" {
        match execute_api_runner(&run_req, &cfg, &graph, &vision, &step).await {
            Ok(api_res) => Ok((
                format!(
                    "API runner ({}) applied {} file(s) after {} attempt(s).",
                    api_res.model,
                    api_res.applied_files.len(),
                    api_res.attempts
                ),
                String::new(),
            )),
            Err(e) => Err(e.into()),
        }
    } else {
        let cfg_clone = cfg.clone();
        let store_for_pid = Arc::clone(&state.store);
        let repo_id_for_pid = state.repo_id.clone();
        let step_id_for_pid = step.id.clone();
        match tokio::task::spawn_blocking(move || {
            execute_runner_with_pid_hook(&run_req, &cfg_clone, |pid| {
                let _ = store_for_pid.update_step_runner_pid(
                    &repo_id_for_pid,
                    &step_id_for_pid,
                    Some(pid),
                );
            })
        })
        .await
        {
            Ok(Ok(outcome)) => Ok((outcome.stdout_tail, outcome.stderr_tail)),
            Ok(Err(e)) => Err(e.into()),
            Err(e) => Err(WebError::Internal(e.to_string())),
        }
    };

    // Never leave a failed or timed-out run stranded in 'running' state or leak its worktree,
    // and guard against TOCTOU/ABA races if the user cancelled or restarted mid-flight.
    let (stdout_tail, stderr_tail) = match run_result {
        Ok(tails) => tails,
        Err(err) => {
            let _wt_guard = state.worktree_lock.lock().await;
            if let Ok(cur) = find_repo_step(&state, &step.id) {
                if cur.status != StepStatus::Running || cur.started_at != run_token {
                    if cur.status == StepStatus::Approved && wt_path.exists() {
                        let repo_root_clean = state.repo_root.clone();
                        let id_clean = step.id.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            let _ = WorktreeManager::new(repo_root_clean).remove_worktree(&id_clean);
                        })
                        .await;
                    }
                    return Err(WebError::Conflict(
                        "Step run was cancelled while executing.".to_string(),
                    ));
                }
                let repo_root_abort = state.repo_root.clone();
                let step_id_abort = step.id.clone();
                let aborted_ok = tokio::task::spawn_blocking(move || {
                    HarnessWorkspace::open(&repo_root_abort)
                        .and_then(|ws| ws.abort_step(Some(&step_id_abort)))
                })
                .await
                .is_ok_and(|r| r.is_ok());
                if !aborted_ok {
                    let _ = state
                        .store
                        .abort_active_step(&state.repo_id, Some(&step.id));
                }
            }
            return Err(err);
        }
    };

    let current_before_gate = find_repo_step(&state, &step.id)?;
    if current_before_gate.status != StepStatus::Running || current_before_gate.started_at != run_token
    {
        if current_before_gate.status == StepStatus::Approved && wt_path.exists() {
            let _wt_guard = state.worktree_lock.lock().await;
            let repo_root_clean = state.repo_root.clone();
            let id_clean = step.id.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = WorktreeManager::new(repo_root_clean).remove_worktree(&id_clean);
            })
            .await;
        }
        return Err(WebError::Conflict(
            "Step run was cancelled while executing.".to_string(),
        ));
    }

    let step_for_gate = current_before_gate;
    let vision_for_gate = vision.clone();
    let gate_opts = GateOptions {
        strict_heuristics: effective_strict,
        run_verify_cmd: true,
        verify_timeout_secs: cfg.timeout_secs,
        diff_already_applied: true,
    };
    let wt_path_diff = wt_path.clone();
    let (diff_text, verdict) = tokio::task::spawn_blocking(move || -> ultron_harness::Result<_> {
        let diff = WorktreeManager::capture_worktree_diff(&wt_path_diff)?;
        let verdict = evaluate_diff_gate(
            &wt_path_diff,
            &graph,
            &vision_for_gate,
            &step_for_gate,
            &diff,
            &gate_opts,
        )?;
        Ok((diff, verdict))
    })
    .await
    .map_err(|e| WebError::Internal(e.to_string()))??;

    let updated = {
        let _wt_guard = state.worktree_lock.lock().await;
        let current_before_commit = find_repo_step(&state, &step.id)?;
        if current_before_commit.status != StepStatus::Running
            || current_before_commit.started_at != run_token
        {
            return Err(WebError::Conflict(
                "Step run was cancelled before gate results were recorded.".to_string(),
            ));
        }
        state.store.mark_step_gated(&step.id, &verdict)?
    };
    state.store.record_telemetry(
        &state.repo_id,
        &TelemetryEvent {
            step_id: Some(step.id.clone()),
            actor: runner.clone(),
            packet_tokens: packet.packet_tokens,
            neighborhood_baseline_tokens: packet.neighborhood_baseline_tokens,
            gate_passed: verdict.passed,
            blocked_count: verdict.blocking_reasons.len(),
            created_at: String::new(),
        },
    )?;

    Ok(Json(json!({
        "step": updated,
        "runner": runner,
        "packet": packet,
        "diff": diff_text,
        "verdict": verdict,
        "stdout_tail": stdout_tail,
        "stderr_tail": stderr_tail,
    })))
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
        return Ok(Json(json!({
            "step_id": step.id,
            "diff": "",
            "touched_files": [],
            "change_summary": [],
            "plain_checks": plain_checks,
            "abstraction": Value::Null,
            "agent_prompt": agent_prompt,
            "agent_summary": step.agent_summary,
            "human_feedback": step.human_feedback,
        })));
    }

    let diff_root = step_diff_root(&state.repo_root, &step);
    if !diff_root.exists() {
        return Ok(Json(json!({
            "step_id": step.id,
            "diff": "",
            "touched_files": [],
            "change_summary": [],
            "plain_checks": plain_checks,
            "abstraction": Value::Null,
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
            let abstraction =
                analyze_diff_abstraction(&diff_root_clone, &graph_clone, &diff, true);
            Ok((diff, parsed, summary, abstraction))
        })
        .await
        .map_err(|e| WebError::Internal(e.to_string()))??;

    Ok(Json(json!({
        "step_id": step.id,
        "diff": diff,
        "touched_files": parsed.touched_files,
        "change_summary": change_summary,
        "plain_checks": plain_checks,
        "abstraction": abstraction,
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
    let (diff_text, verdict) = tokio::task::spawn_blocking(move || -> ultron_harness::Result<_> {
        let diff = WorktreeManager::capture_worktree_diff(&diff_root)?;
        let verdict = evaluate_diff_gate(
            &diff_root,
            &graph,
            &vision,
            &step_for_gate,
            &diff,
            &gate_opts,
        )?;
        Ok((diff, verdict))
    })
    .await
    .map_err(|e| WebError::Internal(e.to_string()))??;

    let updated = state.store.mark_step_gated(&step.id, &verdict)?;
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

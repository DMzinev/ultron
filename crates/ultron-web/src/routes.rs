//! Control Room REST route handlers backed by `SqliteStore`, `SystemGraph`, and `ultron-harness`.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ultron_core::{
    calculate_health_score, detect_cycles, scan_anti_patterns, ExecutionMode, PlanStep, PosixPath,
    StepStatus, StructuralRule, TelemetryEvent, VisionDoc,
};
use ultron_harness::{
    compile_surgical_context, detect_verify_command, evaluate_diff_gate, execute_api_runner,
    execute_runner, humanize_gate_verdict, install_pre_commit_hook, parse_unified_diff,
    pre_commit_hook_status, propose_steps_from_goal, render_packet, summarize_codebase,
    summarize_diff_changes, uninstall_pre_commit_hook, ApiRunnerConfig, GateOptions, HarnessConfig,
    HookStatus, PacketFormat, RunnerRequest, WorktreeManager,
};
use ultron_mcp::McpInstaller;
use ultron_store::NewStep;

use crate::{Result, WebAppState, WebError};

const BUILTIN_CLI_RUNNERS: &[&str] = &["claude", "codex", "aider", "gemini"];

#[derive(Debug, Deserialize)]
pub struct UpdateVisionRequest {
    pub summary: String,
    #[serde(default)]
    pub goals: Vec<String>,
    #[serde(default)]
    pub non_goals: Vec<String>,
    #[serde(default)]
    pub decisions: Vec<String>,
    #[serde(default)]
    pub rules: Vec<StructuralRule>,
    #[serde(default)]
    pub locked: bool,
    pub expected_hash: Option<String>,
}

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
pub struct ProtectFileRequest {
    pub path: String,
    pub protected: bool,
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
pub struct ConnectClientRequest {
    pub client: String,
    pub global: Option<bool>,
    pub sync_instructions: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct ToggleHookRequest {
    pub enabled: bool,
}

#[derive(Debug, Serialize)]
pub struct RunnerOption {
    pub name: String,
    pub allow_auto_edit: bool,
}

fn sync_vision_or_404(state: &WebAppState) -> Result<VisionDoc> {
    let vp = state.vision_path();
    if !vp.is_file() {
        return Err(WebError::NotFound(
            "No .ultron/vision.md found; run `ultron init` first.".to_string(),
        ));
    }
    Ok(state.store.sync_and_verify_vision(&state.repo_id, &vp)?)
}

fn require_locked_clean_vision(state: &WebAppState) -> Result<VisionDoc> {
    let vision = sync_vision_or_404(state)?;
    if !vision.locked || vision.dirty {
        return Err(WebError::Conflict(
            "Vision lock check failed: .ultron/vision.md is unlocked or dirty. Lock it before running or gating steps."
                .to_string(),
        ));
    }
    Ok(vision)
}

fn find_repo_step(state: &WebAppState, step_id: &str) -> Result<PlanStep> {
    state
        .store
        .list_steps(&state.repo_id)?
        .into_iter()
        .find(|s| s.id == step_id)
        .ok_or_else(|| WebError::NotFound(format!("Step '{step_id}' not found")))
}

fn step_diff_root(state: &WebAppState, step: &PlanStep) -> PathBuf {
    match (step.execution_mode, step.worktree_path.as_deref()) {
        (ExecutionMode::Worktree, Some(wt)) => {
            let p = PathBuf::from(wt);
            if p.is_absolute() {
                p
            } else {
                state.repo_root.join(p)
            }
        }
        _ => state.repo_root.clone(),
    }
}

fn collect_runner_options(cfg: &HarnessConfig) -> Vec<RunnerOption> {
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

pub async fn get_telemetry(State(state): State<Arc<WebAppState>>) -> Result<Json<Value>> {
    let summary = state.store.telemetry_summary(&state.repo_id)?;
    Ok(Json(serde_json::to_value(summary).unwrap_or(Value::Null)))
}

pub async fn get_vision(State(state): State<Arc<WebAppState>>) -> Result<Json<VisionDoc>> {
    Ok(Json(sync_vision_or_404(&state)?))
}

pub async fn put_vision(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<UpdateVisionRequest>,
) -> Result<Json<VisionDoc>> {
    let doc = VisionDoc {
        summary: req.summary,
        goals: req.goals,
        non_goals: req.non_goals,
        decisions: req.decisions,
        rules: req.rules,
        locked: req.locked,
        dirty: false,
        content_hash: String::new(),
    };
    let saved = state.store.save_vision_atomic(
        &state.repo_id,
        &state.vision_path(),
        &doc,
        req.expected_hash.as_deref(),
    )?;
    Ok(Json(saved))
}

pub async fn post_vision_lock(State(state): State<Arc<WebAppState>>) -> Result<Json<VisionDoc>> {
    let vp = state.vision_path();
    if !vp.is_file() {
        return Err(WebError::NotFound(
            "No .ultron/vision.md found; run `ultron init` first.".to_string(),
        ));
    }
    Ok(Json(state.store.lock_vision(&state.repo_id, &vp)?))
}

pub async fn post_vision_unlock(State(state): State<Arc<WebAppState>>) -> Result<Json<VisionDoc>> {
    state.store.unlock_vision(&state.repo_id)?;
    Ok(Json(sync_vision_or_404(&state)?))
}

pub async fn get_codebase(State(state): State<Arc<WebAppState>>) -> Result<Json<Value>> {
    state.refresh_graph().await;
    let vision = sync_vision_or_404(&state)?;
    let graph = state.graph.read().await;
    let overview = summarize_codebase(&graph, &vision);
    Ok(Json(serde_json::to_value(overview).unwrap_or(Value::Null)))
}

pub async fn post_protect_file(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<ProtectFileRequest>,
) -> Result<Json<VisionDoc>> {
    let mut doc = sync_vision_or_404(&state)?;
    if doc.dirty {
        return Err(WebError::Conflict(
            "Vision file was modified externally while locked; unlock or save rules first."
                .to_string(),
        ));
    }

    let norm = PosixPath::new(req.path.trim()).as_str().to_string();
    if norm.is_empty() {
        return Err(WebError::BadRequest(
            "File path cannot be empty".to_string(),
        ));
    }

    let rule = StructuralRule::ProtectedPath(norm);
    if req.protected {
        if !doc.rules.contains(&rule) {
            doc.rules.push(rule);
        }
    } else {
        doc.rules.retain(|r| r != &rule);
    }

    let expected = doc.content_hash.clone();
    let saved = state.store.save_vision_atomic(
        &state.repo_id,
        &state.vision_path(),
        &doc,
        Some(&expected),
    )?;
    Ok(Json(saved))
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
    let graph = state.graph.read().await.clone();
    let proposals = propose_steps_from_goal(&state.repo_root, &graph, &vision, goal);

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

pub async fn run_step(
    State(state): State<Arc<WebAppState>>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<RunStepRequest>>,
) -> Result<Json<Value>> {
    let req = body.map(|b| b.0).unwrap_or_default();
    let vision = require_locked_clean_vision(&state)?;
    let step = find_repo_step(&state, &id)?;

    if !matches!(step.status, StepStatus::Approved | StepStatus::Gated) {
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

    let cfg = HarnessConfig::load(&state.repo_root)?;
    let runner = req
        .runner
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| cfg.default_runner.clone());

    state.refresh_graph().await;
    let graph = state.graph.read().await.clone();
    let packet = compile_surgical_context(&state.repo_root, &graph, &vision, &step)?;

    if runner == "packet" {
        let fmt = match req.format.as_deref().unwrap_or("markdown") {
            "claude" | "claude_xml" => PacketFormat::ClaudeXml,
            "cursor" => PacketFormat::Cursor,
            "json" => PacketFormat::Json,
            _ => PacketFormat::Markdown,
        };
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
        // Never bypass allow_auto_edit opt-in from the web UI.
        if !profile.is_some_and(|p| p.allow_auto_edit) {
            return Err(WebError::BadRequest(format!(
                "Runner '{runner}' requires allow_auto_edit = true in .ultron/config.toml before executing from UI."
            )));
        }
    }

    let _wt_guard = state.worktree_lock.lock().await;
    let repo_root_wt = state.repo_root.clone();
    let step_id_wt = step.id.clone();
    let wt = tokio::task::spawn_blocking(move || {
        WorktreeManager::new(repo_root_wt).spawn_step_worktree(&step_id_wt)
    })
    .await
    .map_err(|e| WebError::Internal(e.to_string()))??;

    state.store.start_step(
        &state.repo_id,
        &step.id,
        ExecutionMode::Worktree,
        Some(&wt.branch),
        Some(&wt.path.to_string_lossy()),
        None,
    )?;

    let run_req = RunnerRequest {
        runner: runner.clone(),
        allow_auto_edit_flag: false,
        packet: packet.clone(),
        worktree_path: wt.path.clone(),
        timeout_secs: cfg.timeout_secs,
    };

    let (stdout_tail, stderr_tail) = if runner == "api" {
        let api_res = execute_api_runner(&run_req, &cfg, &graph, &vision, &step).await?;
        (
            format!(
                "API runner ({}) applied {} file(s) after {} attempt(s).",
                api_res.model,
                api_res.applied_files.len(),
                api_res.attempts
            ),
            String::new(),
        )
    } else {
        let cfg_clone = cfg.clone();
        let outcome = tokio::task::spawn_blocking(move || execute_runner(&run_req, &cfg_clone))
            .await
            .map_err(|e| WebError::Internal(e.to_string()))??;
        (outcome.stdout_tail, outcome.stderr_tail)
    };

    let wt_path = wt.path.clone();
    let step_for_gate = step.clone();
    let vision_for_gate = vision.clone();
    let gate_opts = GateOptions {
        strict_heuristics: cfg.strict_heuristics,
        run_verify_cmd: true,
        verify_timeout_secs: cfg.timeout_secs,
        diff_already_applied: true,
    };
    let (diff_text, verdict) = tokio::task::spawn_blocking(move || -> ultron_harness::Result<_> {
        let diff = WorktreeManager::capture_worktree_diff(&wt_path)?;
        let verdict = evaluate_diff_gate(
            &wt_path,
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

    let updated = state.store.mark_step_gated(&step.id, &verdict)?;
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
    format!(
        "Work on step `{}` ({}) in this repository.\n- Goal: {}\n- Only edit: {}{}{}\n\nIf Ultron MCP is connected, call `get_active_step(claim=true)` and `get_surgical_context`, validate diffs with `validate_diff`, and finish with `record_step_result`.",
        step.id, step.title, step.intent, allowed, protect_line, verify_line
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
            "agent_prompt": agent_prompt,
        })));
    }

    let diff_root = step_diff_root(&state, &step);
    if !diff_root.exists() {
        return Ok(Json(json!({
            "step_id": step.id,
            "diff": "",
            "touched_files": [],
            "change_summary": [],
            "plain_checks": plain_checks,
            "agent_prompt": agent_prompt,
        })));
    }

    let diff_root_clone = diff_root.clone();
    let diff = tokio::task::spawn_blocking(move || {
        WorktreeManager::capture_worktree_diff(&diff_root_clone)
    })
    .await
    .map_err(|e| WebError::Internal(e.to_string()))??;
    let parsed = parse_unified_diff(&diff);
    let graph = state.graph.read().await.clone();
    let change_summary = summarize_diff_changes(&diff_root, &graph, &diff, true);

    Ok(Json(json!({
        "step_id": step.id,
        "diff": diff,
        "touched_files": parsed.touched_files,
        "change_summary": change_summary,
        "plain_checks": plain_checks,
        "agent_prompt": agent_prompt,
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
    state.refresh_graph().await;
    let graph = state.graph.read().await.clone();
    let diff_root = step_diff_root(&state, &step);
    let gate_opts = GateOptions {
        strict_heuristics: req.strict.unwrap_or(false) || cfg.strict_heuristics,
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

    if step.execution_mode == ExecutionMode::Worktree {
        let _wt_guard = state.worktree_lock.lock().await;
        let repo_root = state.repo_root.clone();
        let step_id = step.id.clone();
        let msg = format!("ultron({}): {}", step.id, step.title);
        tokio::task::spawn_blocking(move || {
            WorktreeManager::new(repo_root).atomic_squash_merge(&step_id, &msg)
        })
        .await
        .map_err(|e| WebError::Internal(e.to_string()))??;
    }

    let merged = state.store.mark_step_merged(&step.id)?;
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

    if step.execution_mode == ExecutionMode::Worktree {
        let _wt_guard = state.worktree_lock.lock().await;
        let repo_root = state.repo_root.clone();
        let step_id = step.id.clone();
        tokio::task::spawn_blocking(move || {
            WorktreeManager::new(repo_root).remove_worktree(&step_id)
        })
        .await
        .map_err(|e| WebError::Internal(e.to_string()))??;
    }

    Ok(Json(state.store.mark_step_rolled_back(&step.id)?))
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

    if step.execution_mode == ExecutionMode::Worktree
        || state
            .repo_root
            .join(".ultron/worktrees")
            .join(&step.id)
            .exists()
    {
        let _wt_guard = state.worktree_lock.lock().await;
        let repo_root = state.repo_root.clone();
        let step_id = step.id.clone();
        let _ = tokio::task::spawn_blocking(move || {
            WorktreeManager::new(repo_root).remove_worktree(&step_id)
        })
        .await;
    }

    Ok(Json(
        state
            .store
            .abort_active_step(&state.repo_id, Some(&step.id))?,
    ))
}

fn hook_status_str(status: HookStatus) -> &'static str {
    match status {
        HookStatus::Installed => "installed",
        HookStatus::NotInstalled => "not_installed",
        HookStatus::ForeignHook => "foreign_hook",
    }
}

fn client_has_ultron(path: &std::path::Path) -> bool {
    std::fs::read_to_string(path).is_ok_and(|raw| raw.to_ascii_lowercase().contains("ultron"))
}

pub async fn get_integrations(State(state): State<Arc<WebAppState>>) -> Result<Json<Value>> {
    let status = pre_commit_hook_status(&state.repo_root).unwrap_or(HookStatus::NotInstalled);
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ultron"));
    let generic_snippet = McpInstaller::connect_client("generic", &state.repo_root, false, &exe)
        .map(|o| o.snippet)
        .unwrap_or_default();

    let clients = [
        (
            "claude-code",
            "Claude Code",
            state.repo_root.join(".mcp.json"),
            false,
        ),
        (
            "cursor",
            "Cursor",
            state.repo_root.join(".cursor").join("mcp.json"),
            false,
        ),
        (
            "windsurf",
            "Windsurf",
            state.repo_root.join(".windsurf").join("mcp.json"),
            false,
        ),
        (
            "vscode",
            "VS Code",
            state.repo_root.join(".vscode").join("mcp.json"),
            false,
        ),
    ]
    .into_iter()
    .map(|(id, label, path, global)| {
        json!({
            "id": id,
            "label": label,
            "global": global,
            "connected": client_has_ultron(&path),
            "config_path": path.to_string_lossy(),
        })
    })
    .collect::<Vec<_>>();

    let starter_prompt = "Use Ultron MCP for this repository. Start by calling `get_vision` and `get_active_step(claim=true)` (or `propose_plan` if no approved step is ready), inspect `get_surgical_context`, check edits with `validate_diff`, and finish with `record_step_result`.";

    Ok(Json(json!({
        "hook_status": hook_status_str(status),
        "clients": clients,
        "generic_snippet": generic_snippet,
        "starter_prompt": starter_prompt,
    })))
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
    let instructions_path = if req.sync_instructions.unwrap_or(true) {
        Some(
            McpInstaller::sync_harness_instructions(&state.repo_root)?
                .to_string_lossy()
                .to_string(),
        )
    } else {
        None
    };
    Ok(Json(json!({
        "client": outcome.client,
        "written": outcome.written,
        "path": outcome.path.map(|p| p.to_string_lossy().to_string()),
        "snippet": outcome.snippet,
        "instructions_path": instructions_path,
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

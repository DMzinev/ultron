//! Step runner execution and TOCTOU/ABA cancellation guard helpers.

use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use ultron_core::{ExecutionMode, PlanStep, StepStatus, SystemGraph, TelemetryEvent, VisionDoc};
use ultron_harness::{
    compile_surgical_context_with_focus, evaluate_diff_gate, execute_api_runner,
    execute_runner_with_pid_hook, render_packet, slice_docs_for_query, ApiRunnerConfig,
    GateOptions, HarnessConfig, HarnessWorkspace, PacketFormat, RunnerRequest, SurgicalPacket,
    WorktreeManager, BUILTIN_CLI_RUNNERS,
};

use super::{find_repo_step, require_locked_clean_vision};
use crate::{Result, WebAppState, WebError};

#[derive(Debug, Deserialize, Default)]
pub struct RunStepRequest {
    pub runner: Option<String>,
    pub format: Option<String>,
}

fn validate_runner_target(runner: &str, cfg: &HarnessConfig) -> Result<()> {
    if runner == "api" {
        return ApiRunnerConfig::from_env_and_config(cfg)
            .map(|_| ())
            .map_err(|e| WebError::BadRequest(e.to_string()));
    }
    let profile = cfg.runners.get(runner);
    if profile.is_none() && !BUILTIN_CLI_RUNNERS.contains(&runner) {
        return Err(WebError::BadRequest(format!("Unknown runner '{runner}'")));
    }
    if !profile.is_some_and(|p| p.allow_auto_edit) {
        return Err(WebError::BadRequest(format!(
            "Runner '{runner}' requires allow_auto_edit = true in .ultron/config.toml before executing from UI."
        )));
    }
    Ok(())
}

fn compile_step_focus_packet(
    state: &WebAppState,
    graph: &SystemGraph,
    vision: &VisionDoc,
    step: &PlanStep,
) -> Result<SurgicalPacket> {
    let pins = state
        .store
        .list_focus_pins(&state.repo_id)
        .unwrap_or_default();
    let mut pinned_files = Vec::new();
    let mut pinned_doc_terms = Vec::new();
    for pin in pins {
        if pin.kind == "doc" {
            pinned_doc_terms.push(pin.path);
        } else {
            pinned_files.push(pin.path);
        }
    }
    let query = format!(
        "{} {} {}",
        step.title,
        step.intent,
        pinned_doc_terms.join(" ")
    );
    let doc_slices = slice_docs_for_query(&state.repo_root, &query, 1200)
        .map(|r| r.slices)
        .unwrap_or_default();
    Ok(compile_surgical_context_with_focus(
        &state.repo_root,
        graph,
        vision,
        step,
        &pinned_files,
        &doc_slices,
    )?)
}

async fn cleanup_worktree_dir(repo_root: std::path::PathBuf, step_id: String) {
    let _ = tokio::task::spawn_blocking(move || {
        let _ = WorktreeManager::new(repo_root).remove_worktree(&step_id);
    })
    .await;
}

async fn acquire_step_worktree(
    state: &WebAppState,
    step: &PlanStep,
    can_rerun_feedback: bool,
) -> Result<(std::path::PathBuf, Option<String>)> {
    let _wt_guard = state.worktree_lock.lock().await;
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
            step.worktree_path.clone().unwrap_or_default(),
        )
    } else {
        let repo_root_wt = state.repo_root.clone();
        let step_id_wt = step.id.clone();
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
                cleanup_worktree_dir(state.repo_root.clone(), step.id.clone()).await;
            }
            return Err(err.into());
        }
    };

    Ok((
        std::path::PathBuf::from(wt_path_for_run),
        started.started_at,
    ))
}

async fn execute_step_backend(
    state: &Arc<WebAppState>,
    runner: &str,
    run_req: RunnerRequest,
    cfg: &HarnessConfig,
    graph: &SystemGraph,
    vision: &VisionDoc,
    step: &PlanStep,
) -> Result<(String, String)> {
    if runner == "api" {
        let api_res = execute_api_runner(&run_req, cfg, graph, vision, step).await?;
        return Ok((
            format!(
                "API runner ({}) applied {} file(s) after {} attempt(s).",
                api_res.model,
                api_res.applied_files.len(),
                api_res.attempts
            ),
            String::new(),
        ));
    }

    let cfg_clone = cfg.clone();
    let store_for_pid = Arc::clone(&state.store);
    let repo_id_for_pid = state.repo_id.clone();
    let step_id_for_pid = step.id.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        execute_runner_with_pid_hook(&run_req, &cfg_clone, |pid| {
            let _ =
                store_for_pid.update_step_runner_pid(&repo_id_for_pid, &step_id_for_pid, Some(pid));
        })
    })
    .await
    .map_err(|e| WebError::Internal(e.to_string()))??;
    Ok((outcome.stdout_tail, outcome.stderr_tail))
}

async fn recover_failed_run(
    state: &WebAppState,
    step_id: &str,
    run_token: &Option<String>,
    wt_path: &std::path::Path,
) -> Option<WebError> {
    let _wt_guard = state.worktree_lock.lock().await;
    let Ok(cur) = find_repo_step(state, step_id) else {
        return None;
    };
    if cur.status != StepStatus::Running || &cur.started_at != run_token {
        if cur.status == StepStatus::Approved && wt_path.exists() {
            cleanup_worktree_dir(state.repo_root.clone(), step_id.to_string()).await;
        }
        return Some(WebError::Conflict(
            "Step run was cancelled while executing.".to_string(),
        ));
    }
    let repo_root_abort = state.repo_root.clone();
    let step_id_abort = step_id.to_string();
    let aborted_ok = tokio::task::spawn_blocking(move || {
        HarnessWorkspace::open(&repo_root_abort).and_then(|ws| ws.abort_step(Some(&step_id_abort)))
    })
    .await
    .is_ok_and(|r| r.is_ok());
    if !aborted_ok {
        let _ = state.store.abort_active_step(&state.repo_id, Some(step_id));
    }
    None
}

async fn check_run_still_active(
    state: &WebAppState,
    step_id: &str,
    run_token: &Option<String>,
    wt_path: &std::path::Path,
) -> Result<PlanStep> {
    let cur = find_repo_step(state, step_id)?;
    if cur.status != StepStatus::Running || &cur.started_at != run_token {
        if cur.status == StepStatus::Approved && wt_path.exists() {
            let _wt_guard = state.worktree_lock.lock().await;
            cleanup_worktree_dir(state.repo_root.clone(), step_id.to_string()).await;
        }
        return Err(WebError::Conflict(
            "Step run was cancelled while executing.".to_string(),
        ));
    }
    Ok(cur)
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
    cfg.strict_heuristics = cfg.strict_heuristics || cockpit_settings.strict_gate;

    let runner = req
        .runner
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| cfg.default_runner.clone());

    state.refresh_graph().await;
    let graph = state.graph.read().await.clone();
    let packet = compile_step_focus_packet(&state, &graph, &vision, &step)?;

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

    validate_runner_target(&runner, &cfg)?;
    let (wt_path, run_token) = acquire_step_worktree(&state, &step, can_rerun_feedback).await?;
    let run_req = RunnerRequest {
        runner: runner.clone(),
        allow_auto_edit_flag: false,
        packet: packet.clone(),
        worktree_path: wt_path.clone(),
        timeout_secs: cfg.timeout_secs,
    };

    let (stdout_tail, stderr_tail) =
        match execute_step_backend(&state, &runner, run_req, &cfg, &graph, &vision, &step).await {
            Ok(tails) => tails,
            Err(err) => {
                if let Some(conflict) =
                    recover_failed_run(&state, &step.id, &run_token, &wt_path).await
                {
                    return Err(conflict);
                }
                return Err(err);
            }
        };

    let step_for_gate = check_run_still_active(&state, &step.id, &run_token, &wt_path).await?;
    let gate_opts = GateOptions {
        strict_heuristics: cfg.strict_heuristics,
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
            &vision,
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
        let cur = find_repo_step(&state, &step.id)?;
        if cur.status != StepStatus::Running || cur.started_at != run_token {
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

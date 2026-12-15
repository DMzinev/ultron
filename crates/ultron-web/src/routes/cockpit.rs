//! Single-Prompt 2-Layer Cockpit routes: bootstrap, settings, grounding, chat, and steering.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use ultron_core::{
    detect_cycles, PlanStep, PosixPath, StepStatus, StructuralRule, SystemGraph, VisionDoc,
};
use ultron_harness::{
    evaluate_goal_grounding, list_embedded_docs, propose_steps_with_focus,
    request_challenge_critique, summarize_codebase, ApiRunnerConfig, GoalGroundingReport,
    HarnessConfig,
};
use ultron_store::{validate_posture, NewChatMessage, NewStep};

use super::integrations::build_integrations_value;
use super::{collect_runner_options, sync_vision_or_404};
use crate::{Result, WebAppState, WebError};

#[derive(Debug, Deserialize)]
pub struct UpdateCockpitSettingsRequest {
    pub posture: String,
    pub strict_gate: bool,
}

#[derive(Debug, Deserialize)]
pub struct GroundingRequest {
    pub goal: String,
    #[serde(default)]
    pub allowed_files: Vec<String>,
    pub verify_cmd: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CockpitPromptRequest {
    pub message: String,
    pub posture: Option<String>,
}

pub async fn get_cockpit(State(state): State<Arc<WebAppState>>) -> Result<Json<Value>> {
    state.refresh_graph().await;
    let vision = sync_vision_or_404(&state)?;
    let steps = state.store.list_steps(&state.repo_id)?;
    let active_step = state.store.get_active_step(&state.repo_id)?;
    let telemetry = state.store.telemetry_summary(&state.repo_id)?;
    let revision = state.store.state_revision(&state.repo_id)?;
    let chat = state.store.list_chat_messages(&state.repo_id)?;
    let focus_pins = state.store.list_focus_pins(&state.repo_id)?;
    let settings = state.store.get_cockpit_settings(&state.repo_id)?;
    let cfg = HarnessConfig::load(&state.repo_root).unwrap_or_default();
    let api_ready = ApiRunnerConfig::from_env_and_config(&cfg).is_ok();
    let integrations = build_integrations_value(&state.repo_root);

    let (codebase, files_count, edges_count, cycles_count, health_score) = {
        let graph = state.graph.read().await;
        let overview = summarize_codebase(&graph, &vision);
        let cycles = detect_cycles(&graph).len();
        let health = overview.health_score;
        (
            overview,
            graph.file_count(),
            graph.edge_count(),
            cycles,
            health,
        )
    };

    let repo_docs = state.repo_root.clone();
    let docs =
        tokio::task::spawn_blocking(move || list_embedded_docs(&repo_docs).unwrap_or_default())
            .await
            .unwrap_or_default();

    Ok(Json(json!({
        "status": {
            "repo_id": state.repo_id,
            "repo_root": state.repo_root.to_string_lossy(),
            "revision": revision,
            "files_count": files_count,
            "edges_count": edges_count,
            "cycles_count": cycles_count,
            "health_score": health_score,
            "active_step": active_step,
            "steps_count": steps.len(),
            "telemetry": telemetry,
            "runners": collect_runner_options(&cfg),
        },
        "vision": vision,
        "codebase": codebase,
        "steps": steps,
        "integrations": integrations,
        "chat": chat,
        "focus_pins": focus_pins,
        "docs": docs,
        "settings": settings,
        "api_ready": api_ready,
    })))
}

pub async fn put_cockpit_settings(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<UpdateCockpitSettingsRequest>,
) -> Result<Json<Value>> {
    let saved =
        state
            .store
            .update_cockpit_settings(&state.repo_id, &req.posture, req.strict_gate)?;
    Ok(Json(serde_json::to_value(saved).unwrap_or(Value::Null)))
}

pub async fn post_cockpit_grounding(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<GroundingRequest>,
) -> Result<Json<Value>> {
    let vision = sync_vision_or_404(&state)?;
    let pins = state.store.list_focus_pins(&state.repo_id)?;
    let pinned_files: Vec<String> = pins
        .into_iter()
        .filter(|p| p.kind == "file")
        .map(|p| p.path)
        .collect();
    let graph = state.graph.read().await.clone();
    let repo_root = state.repo_root.clone();
    let report = tokio::task::spawn_blocking(move || {
        evaluate_goal_grounding(
            &repo_root,
            &graph,
            &vision,
            &req.goal,
            &pinned_files,
            &req.allowed_files,
            req.verify_cmd.as_deref(),
        )
    })
    .await
    .map_err(|e| WebError::Internal(e.to_string()))?;

    Ok(Json(serde_json::to_value(report).unwrap_or(Value::Null)))
}

fn format_file_hotspot_facts(graph: &SystemGraph, raw_path: &str) -> Option<String> {
    let p = PosixPath::new(raw_path);
    let rec = graph.files.get(&p)?;
    let max_cx = graph
        .symbols
        .get(&p)
        .and_then(|syms| syms.iter().map(|s| s.cyclomatic_complexity).max())
        .unwrap_or(0);
    let callers = graph.immediate_callers(&p).len();
    Some(format!(
        "{raw_path} ({} lines, max cx {max_cx}, {callers} caller(s))",
        rec.line_count
    ))
}

async fn handle_challenge_posture(
    state: &WebAppState,
    graph: &SystemGraph,
    vision: &VisionDoc,
    message: &str,
    grounding: &GoalGroundingReport,
) -> (Option<String>, String, String, Vec<PlanStep>) {
    let protected_rules: Vec<String> = vision
        .rules
        .iter()
        .filter_map(|r| match r {
            StructuralRule::ProtectedPath(p) => Some(p.clone()),
            _ => None,
        })
        .collect();
    let inspect_targets: BTreeSet<String> = grounding
        .pinned_files
        .iter()
        .chain(grounding.suggested_files.iter())
        .cloned()
        .collect();
    let hotspot_facts: Vec<String> = inspect_targets
        .iter()
        .filter_map(|p| format_file_hotspot_facts(graph, p))
        .take(4)
        .collect();

    let cfg = HarnessConfig::load(&state.repo_root).unwrap_or_default();
    let mut used_api = false;
    let ai_critique = if ApiRunnerConfig::from_env_and_config(&cfg).is_ok() {
        let sys = "You are Ultron's Read-Only Challenge Critic. Do NOT write code. Challenge vague scope, over-engineering, and hidden caller risks concisely using the provided real repo facts.";
        let usr = format!(
            "Goal: {message}\nGrounding: {} ({}/100)\nTarget metrics: {:?}\nMatched docs: {:?}\nProtected paths: {:?}\nReasons: {:?}",
            grounding.label,
            grounding.score,
            hotspot_facts,
            grounding.matched_docs,
            protected_rules,
            grounding.reasons
        );
        request_challenge_critique(&cfg, sys, &usr).await.ok()
    } else {
        None
    };

    let content = if let Some(critique) = ai_critique {
        used_api = true;
        format!(
            "{critique}\n\nGrounding verdict: {} ({}/100) — {}",
            grounding.label, grounding.score, grounding.recommendation
        )
    } else {
        let mut lines = vec![format!(
            "Read-Only Challenge Check — {} ({}/100):",
            grounding.label, grounding.score
        )];
        for fact in &hotspot_facts {
            lines.push(format!("• Target hotspot: {fact}"));
        }
        if !grounding.matched_docs.is_empty() {
            lines.push(format!(
                "• Grounding docs: {}",
                grounding.matched_docs.join(", ")
            ));
        }
        for r in &grounding.reasons {
            lines.push(format!("• {r}"));
        }
        if !protected_rules.is_empty() {
            lines.push(format!(
                "• Protected guardrails: {}",
                protected_rules.join(", ")
            ));
        }
        lines.push(format!("Next: {}", grounding.recommendation));
        lines.join("\n")
    };

    let meta = json!({
        "kind": "challenge",
        "read_only": true,
        "used_api": used_api,
        "grounding": grounding,
    })
    .to_string();
    (None, content, meta, Vec::new())
}

fn handle_plan_posture(
    state: &WebAppState,
    graph: &SystemGraph,
    vision: &VisionDoc,
    message: &str,
    pinned_files: &[String],
    grounding: &GoalGroundingReport,
) -> Result<(Option<String>, String, String, Vec<PlanStep>)> {
    let proposals =
        propose_steps_with_focus(&state.repo_root, graph, vision, message, pinned_files);
    let mut step_ids = Vec::with_capacity(proposals.len());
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
        step_ids.push(step.id.clone());
        created_steps.push(step);
    }
    let rationales: Vec<String> = proposals
        .iter()
        .enumerate()
        .map(|(i, p)| format!("{}. {} — {}", i + 1, p.title, p.rationale))
        .collect();
    let content = format!(
        "Proposed {} draft step(s) (Grounding: {} {}/100):\n{}",
        created_steps.len(),
        grounding.label,
        grounding.score,
        rationales.join("\n")
    );
    let meta = json!({
        "kind": "plan",
        "grounding": grounding,
        "step_ids": step_ids,
        "proposals": proposals,
    })
    .to_string();
    Ok((step_ids.first().cloned(), content, meta, created_steps))
}

fn handle_build_posture(
    state: &WebAppState,
    graph: &SystemGraph,
    vision: &VisionDoc,
    message: &str,
    pinned_files: &[String],
    grounding: &GoalGroundingReport,
) -> Result<(Option<String>, String, String, Vec<PlanStep>)> {
    if let Some(active) = state.store.get_active_step(&state.repo_id)? {
        let steered = state
            .store
            .request_step_changes(&state.repo_id, &active.id, message)?;
        let content = format!(
            "Sent steer feedback to active step '{}' (`{}`): Antigravity will receive this on its next MCP check, or click Re-run if using API runner.",
            steered.title, steered.id
        );
        let meta = json!({
            "kind": "steer",
            "step_id": steered.id,
            "step_ids": [&steered.id],
            "grounding": grounding,
        })
        .to_string();
        return Ok((Some(steered.id), content, meta, Vec::new()));
    }

    let existing_approved = state
        .store
        .list_steps(&state.repo_id)?
        .into_iter()
        .find(|s| s.status == StepStatus::Approved)
        .map(|s| s.id);
    let proposals =
        propose_steps_with_focus(&state.repo_root, graph, vision, message, pinned_files);
    let first = proposals
        .into_iter()
        .next()
        .ok_or_else(|| WebError::Internal("Failed to propose build draft step".into()))?;
    let step = state.store.create_step(
        &state.repo_id,
        NewStep {
            id: None,
            title: first.title.clone(),
            intent: first.intent.clone(),
            allowed_files: first.allowed_files.clone(),
            forbidden_files: first.forbidden_files.clone(),
            acceptance_criteria: vec!["Changes stay in approved files and checks pass".into()],
            verify_cmd: first.verify_cmd.clone(),
            token_budget: 0,
        },
    )?;
    let sid = step.id.clone();
    let queue_note = existing_approved
        .as_deref()
        .map(|id| format!(" (Note: approved step `{id}` is already queued first.)"))
        .unwrap_or_default();
    let content = format!(
        "Created scoped draft '{}' (`{}`) targeting {}. Approve it to hand off to Antigravity or run directly.{queue_note}",
        first.title,
        sid,
        first.allowed_files.join(", ")
    );
    let meta = json!({
        "kind": "draft",
        "step_id": sid,
        "step_ids": [&sid],
        "queued_approved_step": existing_approved,
        "grounding": grounding,
    })
    .to_string();
    Ok((Some(sid), content, meta, vec![step]))
}

pub async fn post_cockpit_prompt(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<CockpitPromptRequest>,
) -> Result<Json<Value>> {
    let message = req.message.trim().to_string();
    if message.is_empty() {
        return Err(WebError::BadRequest(
            "Enter a prompt first before sending.".to_string(),
        ));
    }

    let current_settings = state.store.get_cockpit_settings(&state.repo_id)?;
    let posture = validate_posture(req.posture.as_deref().unwrap_or(&current_settings.posture))?;
    if req.posture.is_some() && posture != current_settings.posture {
        let _ = state.store.update_cockpit_settings(
            &state.repo_id,
            posture,
            current_settings.strict_gate,
        )?;
    }

    let user_msg = state.store.append_chat_message(
        &state.repo_id,
        NewChatMessage {
            role: "user".into(),
            posture: posture.into(),
            content: message.clone(),
            step_id: None,
            metadata_json: "{}".into(),
        },
    )?;

    state.refresh_graph().await;
    let vision = sync_vision_or_404(&state)?;
    let pins = state.store.list_focus_pins(&state.repo_id)?;
    let pinned_files: Vec<String> = pins
        .into_iter()
        .filter(|p| p.kind == "file")
        .map(|p| p.path)
        .collect();

    let graph = state.graph.read().await.clone();
    let repo_for_ground = state.repo_root.clone();
    let vision_for_ground = vision.clone();
    let pins_for_ground = pinned_files.clone();
    let msg_for_ground = message.clone();
    let graph_for_ground = graph.clone();
    let grounding = tokio::task::spawn_blocking(move || {
        evaluate_goal_grounding(
            &repo_for_ground,
            &graph_for_ground,
            &vision_for_ground,
            &msg_for_ground,
            &pins_for_ground,
            &[],
            None,
        )
    })
    .await
    .map_err(|e| WebError::Internal(e.to_string()))?;

    let (step_id_opt, assistant_content, metadata_json, created_steps) = match posture {
        "challenge" => {
            handle_challenge_posture(&state, &graph, &vision, &message, &grounding).await
        }
        "plan" => {
            handle_plan_posture(&state, &graph, &vision, &message, &pinned_files, &grounding)?
        }
        _ => handle_build_posture(&state, &graph, &vision, &message, &pinned_files, &grounding)?,
    };

    let assistant_msg = state.store.append_chat_message(
        &state.repo_id,
        NewChatMessage {
            role: "assistant".into(),
            posture: posture.into(),
            content: assistant_content,
            step_id: step_id_opt,
            metadata_json,
        },
    )?;

    Ok(Json(json!({
        "user_message": user_msg,
        "assistant_message": assistant_msg,
        "grounding": grounding,
        "steps": created_steps,
    })))
}

pub async fn delete_chat_message(
    State(state): State<Arc<WebAppState>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>> {
    let msg_id = id
        .trim()
        .parse::<i64>()
        .map_err(|_| WebError::BadRequest(format!("Invalid chat message id '{id}'")))?;
    state.store.delete_chat_message(&state.repo_id, msg_id)?;
    Ok(Json(json!({ "deleted": msg_id })))
}

pub async fn post_clear_chat(State(state): State<Arc<WebAppState>>) -> Result<Json<Value>> {
    state.store.clear_chat_messages(&state.repo_id)?;
    Ok(Json(json!({ "cleared": true })))
}

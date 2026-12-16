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
    evaluate_goal_grounding, list_embedded_docs, propose_steps_with_focus, refine_intent_with_api,
    request_challenge_critique, summarize_codebase, translate_user_intent, ApiRunnerConfig,
    GoalGroundingReport, HarnessConfig, IntentClarity, TranslatedIntent,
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

fn build_effective_focus(pinned_files: &[String], translated: &TranslatedIntent) -> Vec<String> {
    if !pinned_files.is_empty() {
        return pinned_files.to_vec();
    }
    translated.target_files.iter().take(1).cloned().collect()
}

fn clean_single_step_title(goal: &str) -> String {
    let trimmed = goal.trim();
    let short = if trimmed.len() > 64 {
        let end = trimmed
            .char_indices()
            .take_while(|&(i, _)| i <= 64)
            .last()
            .map(|(i, _)| i)
            .unwrap_or(64);
        format!("{}...", trimmed[..end].trim())
    } else {
        trimmed.to_string()
    };
    let mut chars = short.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
        None => "Scoped task".to_string(),
    }
}

async fn handle_challenge_posture(
    cfg: &HarnessConfig,
    graph: &SystemGraph,
    vision: &VisionDoc,
    message: &str,
    grounding: &GoalGroundingReport,
    translated: &TranslatedIntent,
) -> (Option<String>, String, String, Vec<PlanStep>) {
    let protected_rules: Vec<String> = vision
        .rules
        .iter()
        .filter_map(|r| match r {
            StructuralRule::ProtectedPath(p) => Some(p.clone()),
            _ => None,
        })
        .collect();
    let mut inspect_targets: BTreeSet<String> = grounding
        .pinned_files
        .iter()
        .chain(grounding.suggested_files.iter())
        .chain(translated.target_files.iter())
        .cloned()
        .collect();
    if inspect_targets.is_empty() && !translated.target_files.is_empty() {
        inspect_targets.extend(translated.target_files.iter().cloned());
    }
    let hotspot_facts: Vec<String> = inspect_targets
        .iter()
        .filter_map(|p| format_file_hotspot_facts(graph, p))
        .take(4)
        .collect();

    let mut used_api = false;
    let ai_critique = if ApiRunnerConfig::from_env_and_config(cfg).is_ok() {
        let sys = "You are Ultron's Read-Only Challenge Critic. Do NOT write code. Challenge vague scope, over-engineering, and hidden caller risks concisely using the provided real repo facts.";
        let usr = format!(
            "Goal: {message}\nTranslated spec: {}\nTarget metrics: {:?}\nMatched docs: {:?}\nProtected paths: {:?}\nReasons: {:?}",
            translated.technical_spec,
            hotspot_facts,
            grounding.matched_docs,
            protected_rules,
            grounding.reasons
        );
        request_challenge_critique(cfg, sys, &usr).await.ok()
    } else {
        None
    };

    let content = if let Some(critique) = ai_critique {
        used_api = true;
        format!("{}\n\n{critique}", translated.plain_understanding)
    } else {
        let mut lines = vec![translated.plain_understanding.clone()];
        if !translated.mapped_terms.is_empty() {
            let pairs: Vec<String> = translated
                .mapped_terms
                .iter()
                .map(|(k, v)| format!("{k} -> {v}"))
                .collect();
            lines.push(format!("• Translated focus: {}", pairs.join(", ")));
        }
        for fact in &hotspot_facts {
            lines.push(format!("• File check: {fact}"));
        }
        if !grounding.matched_docs.is_empty() {
            lines.push(format!(
                "• Attached docs: {}",
                grounding.matched_docs.join(", ")
            ));
        }
        if !protected_rules.is_empty() {
            lines.push(format!("• Locked rules: {}", protected_rules.join(", ")));
        }
        if !translated.clarifying_questions.is_empty() {
            lines.extend(translated.clarifying_questions.iter().cloned());
        } else {
            lines.push(format!("Next: {}", grounding.recommendation));
        }
        lines.join("\n")
    };

    let meta = json!({
        "kind": "challenge",
        "read_only": true,
        "used_api": used_api,
        "grounding": grounding,
        "translation": translated,
    })
    .to_string();
    (None, content, meta, Vec::new())
}

struct PlanPromptInput<'a> {
    message: &'a str,
    pinned_files: &'a [String],
    grounding: &'a GoalGroundingReport,
    translated: &'a TranslatedIntent,
}

fn handle_plan_posture(
    state: &WebAppState,
    graph: &SystemGraph,
    vision: &VisionDoc,
    input: &PlanPromptInput<'_>,
) -> Result<(Option<String>, String, String, Vec<PlanStep>)> {
    let effective_focus = build_effective_focus(input.pinned_files, input.translated);
    let proposals = propose_steps_with_focus(
        &state.repo_root,
        graph,
        vision,
        input.message,
        &effective_focus,
    );
    let mut step_ids = Vec::with_capacity(proposals.len());
    let mut created_steps = Vec::with_capacity(proposals.len());
    for prop in &proposals {
        let step = state.store.create_step(
            &state.repo_id,
            NewStep {
                id: None,
                title: prop.title.clone(),
                intent: input.translated.technical_spec.clone(),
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
        "{}\n\nDrafted {} step(s):\n{}",
        input.translated.plain_understanding,
        created_steps.len(),
        rationales.join("\n")
    );
    let meta = json!({
        "kind": "plan",
        "grounding": input.grounding,
        "translation": input.translated,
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
    input: &PlanPromptInput<'_>,
) -> Result<(Option<String>, String, String, Vec<PlanStep>)> {
    if let Some(active) = state.store.get_active_step(&state.repo_id)? {
        let steered =
            state
                .store
                .request_step_changes(&state.repo_id, &active.id, input.message)?;
        let content = format!(
            "Sent steer feedback to active step '{}' (`{}`): Antigravity will pick this up on its next check, or click Re-run.",
            steered.title, steered.id
        );
        let meta = json!({
            "kind": "steer",
            "step_id": steered.id,
            "step_ids": [&steered.id],
            "grounding": input.grounding,
            "translation": input.translated,
        })
        .to_string();
        return Ok((Some(steered.id), content, meta, Vec::new()));
    }

    if input.translated.clarity == IntentClarity::NeedsClarification {
        let qs = input.translated.clarifying_questions.join("\n");
        let content = if qs.is_empty() {
            input.translated.plain_understanding.clone()
        } else {
            format!("{}\n\n{qs}", input.translated.plain_understanding)
        };
        let meta = json!({
            "kind": "clarify",
            "needs_clarification": true,
            "grounding": input.grounding,
            "translation": input.translated,
            "suggested_files": input.grounding.suggested_files,
        })
        .to_string();
        return Ok((None, content, meta, Vec::new()));
    }

    let existing_approved = state
        .store
        .list_steps(&state.repo_id)?
        .into_iter()
        .find(|s| s.status == StepStatus::Approved)
        .map(|s| s.id);
    let effective_focus = build_effective_focus(input.pinned_files, input.translated);
    let mut proposals = propose_steps_with_focus(
        &state.repo_root,
        graph,
        vision,
        input.message,
        &effective_focus,
    );
    let primary_pos = input.translated.target_files.first().and_then(|primary| {
        proposals
            .iter()
            .position(|p| p.allowed_files.iter().any(|f| f == primary))
    });
    let mut first = match primary_pos {
        Some(idx) => proposals.swap_remove(idx),
        None => proposals
            .into_iter()
            .next()
            .ok_or_else(|| WebError::Internal("Failed to propose build draft step".into()))?,
    };
    first.title = clean_single_step_title(input.message);
    let step = state.store.create_step(
        &state.repo_id,
        NewStep {
            id: None,
            title: first.title.clone(),
            intent: input.translated.technical_spec.clone(),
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
        "{}\n\nCreated scoped task '{}' (`{}`) targeting {}. Approve to hand off or run.{queue_note}",
        input.translated.plain_understanding,
        first.title,
        sid,
        first.allowed_files.join(", ")
    );
    let meta = json!({
        "kind": "draft",
        "step_id": sid,
        "step_ids": [&sid],
        "queued_approved_step": existing_approved,
        "grounding": input.grounding,
        "translation": input.translated,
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

    let cfg = HarnessConfig::load(&state.repo_root).unwrap_or_default();
    let repo_files: Vec<String> = graph.files.keys().map(|p| p.as_str().to_string()).collect();
    let base_translation =
        translate_user_intent(&graph, &vision, &message, &pinned_files, &grounding);
    let translated = refine_intent_with_api(&cfg, base_translation, &repo_files).await;
    let prompt_input = PlanPromptInput {
        message: &message,
        pinned_files: &pinned_files,
        grounding: &grounding,
        translated: &translated,
    };

    let (step_id_opt, assistant_content, metadata_json, created_steps) = match posture {
        "challenge" => {
            handle_challenge_posture(&cfg, &graph, &vision, &message, &grounding, &translated).await
        }
        "plan" => handle_plan_posture(&state, &graph, &vision, &prompt_input)?,
        _ => handle_build_posture(&state, &graph, &vision, &prompt_input)?,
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
        "translation": translated,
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

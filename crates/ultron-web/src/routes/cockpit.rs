//! Single-Prompt 2-Layer Cockpit routes: bootstrap, settings, grounding, chat, focus pins, docs upload.

use std::fs;
use std::path::{Component, Path};
use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use ultron_core::{
    calculate_blast_radius, calculate_health_score, detect_cycles, scan_anti_patterns,
    strip_windows_verbatim, PosixPath, StepStatus, StructuralRule,
};
use ultron_harness::{
    evaluate_goal_grounding, list_embedded_docs, propose_steps_with_focus, read_docs_index,
    request_challenge_critique, summarize_codebase, sync_inbox_docs, ApiRunnerConfig,
    HarnessConfig,
};
use ultron_store::{validate_pin_kind, validate_posture, NewChatMessage, NewStep};

use super::integrations::build_integrations_value;
use super::{collect_runner_options, sync_vision_or_404};
use crate::{Result, WebAppState, WebError};

const MAX_UPLOAD_RAW_BYTES: usize = 10 * 1024 * 1024;
const MAX_UPLOAD_NAME_LEN: usize = 128;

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

#[derive(Debug, Deserialize)]
pub struct SetFocusPinRequest {
    pub path: String,
    #[serde(default = "default_pin_kind")]
    pub kind: String,
    #[serde(default = "default_pinned_true")]
    pub pinned: bool,
}

fn default_pin_kind() -> String {
    "file".to_string()
}

fn default_pinned_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct UploadDocRequest {
    pub filename: String,
    pub content: Option<String>,
    pub content_base64: Option<String>,
}

fn validate_safe_repo_relpath(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains(['*', '?', '[', '{', ':', '\0'])
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
    {
        return Err(WebError::BadRequest(format!(
            "Invalid repository path '{raw}'"
        )));
    }
    let norm = PosixPath::new(trimmed).as_str().to_string();
    if norm.is_empty() || norm.contains("..") || norm.contains(':') {
        return Err(WebError::BadRequest(format!(
            "Unsafe path traversal rejected: '{raw}'"
        )));
    }
    let rel = Path::new(&norm);
    if rel.is_absolute()
        || rel
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(WebError::BadRequest(format!(
            "Unsafe relative path rejected: '{raw}'"
        )));
    }
    Ok(norm)
}

fn ensure_existing_repo_file_no_symlink(repo_root: &Path, norm_rel: &str) -> Result<()> {
    let Ok(canon_root_raw) = fs::canonicalize(repo_root) else {
        return Err(WebError::BadRequest("Repository root not readable".into()));
    };
    let canon_root = strip_windows_verbatim(canon_root_raw);
    let abs = canon_root.join(Path::new(norm_rel));
    let meta = fs::symlink_metadata(&abs)
        .map_err(|_| WebError::BadRequest(format!("File '{norm_rel}' does not exist")))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(WebError::BadRequest(format!(
            "Focus pin '{norm_rel}' must be a regular workspace file"
        )));
    }
    let canon_abs = fs::canonicalize(&abs)
        .map(strip_windows_verbatim)
        .map_err(|_| WebError::BadRequest(format!("Cannot resolve '{norm_rel}'")))?;
    if !canon_abs.starts_with(&canon_root) {
        return Err(WebError::BadRequest(format!(
            "Focus pin '{norm_rel}' escapes repository root"
        )));
    }
    Ok(())
}

fn is_reserved_upload_stem(stem: &str) -> bool {
    matches!(
        stem.to_ascii_lowercase().as_str(),
        "index"
            | "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    )
}

fn validate_upload_filename(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_UPLOAD_NAME_LEN {
        return Err(WebError::BadRequest(
            "Upload filename must be 1-128 characters".to_string(),
        ));
    }
    if trimmed.starts_with('.')
        || trimmed.ends_with('.')
        || trimmed.ends_with(' ')
        || trimmed.contains("..")
        || trimmed.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*' | '\0'
                )
        })
    {
        return Err(WebError::BadRequest(format!(
            "Invalid or unsafe upload filename: '{trimmed}'"
        )));
    }
    let stem = trimmed.split('.').next().unwrap_or(trimmed);
    if is_reserved_upload_stem(stem) {
        return Err(WebError::BadRequest(format!(
            "Reserved filename '{trimmed}' is not allowed"
        )));
    }
    Ok(trimmed.to_string())
}

fn decode_base64_strict(input: &str) -> Result<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let cleaned: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if cleaned.len() % 4 != 0 {
        return Err(WebError::BadRequest("Invalid base64 payload length".into()));
    }
    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    for (idx, chunk) in cleaned.chunks_exact(4).enumerate() {
        let is_last = (idx + 1) * 4 == cleaned.len();
        let a = val(chunk[0]).ok_or_else(|| WebError::BadRequest("Invalid base64 char".into()))?;
        let b = val(chunk[1]).ok_or_else(|| WebError::BadRequest("Invalid base64 char".into()))?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return Err(WebError::BadRequest("Malformed base64 padding".into()));
            }
            break;
        }
        let c = val(chunk[2]).ok_or_else(|| WebError::BadRequest("Invalid base64 char".into()))?;
        out.push((b << 4) | (c >> 2));
        if chunk[3] == b'=' {
            if !is_last {
                return Err(WebError::BadRequest("Malformed base64 padding".into()));
            }
            break;
        }
        let d = val(chunk[3]).ok_or_else(|| WebError::BadRequest("Invalid base64 char".into()))?;
        out.push((c << 6) | d);
    }
    Ok(out)
}

fn check_no_symlink_entry(path: &Path) -> Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(WebError::BadRequest(format!(
                "Refusing symlink path '{}'",
                path.display()
            )));
        }
    }
    Ok(())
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
        let anti_patterns = scan_anti_patterns(&graph);
        let health = calculate_health_score(&graph, &anti_patterns);
        let cycles = detect_cycles(&graph);
        let overview = summarize_codebase(&graph, &vision);
        (
            overview,
            graph.file_count(),
            graph.edge_count(),
            cycles.len(),
            health,
        )
    };

    let repo_docs = state.repo_root.clone();
    let docs = tokio::task::spawn_blocking(move || list_embedded_docs(&repo_docs).unwrap_or_default())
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
            "vision": vision,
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
    let saved = state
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
    let posture = validate_posture(
        req.posture
            .as_deref()
            .unwrap_or(&current_settings.posture),
    )?;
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

    let mut created_steps = Vec::new();
    let mut step_id_opt = None;
    let assistant_content: String;
    let metadata_json: String;

    if posture == "challenge" {
        // Strictly READ-ONLY: zero steps created, zero file edits.
        let protected_rules: Vec<String> = vision
            .rules
            .iter()
            .filter_map(|r| match r {
                StructuralRule::ProtectedPath(p) => Some(p.clone()),
                _ => None,
            })
            .collect();
        let blast_summary: Vec<String> = grounding
            .pinned_files
            .iter()
            .map(|p| {
                let br = calculate_blast_radius(&graph, &PosixPath::new(p));
                format!("{p} ({} transitive callers)", br.total_impacted_files)
            })
            .collect();

        let cfg = HarnessConfig::load(&state.repo_root).unwrap_or_default();
        let mut used_api = false;
        let ai_critique = if ApiRunnerConfig::from_env_and_config(&cfg).is_ok() {
            let sys = "You are Ultron's Read-Only Challenge Critic. Do NOT write code. Challenge vague scope, over-engineering, and hidden caller risks concisely using the provided real repo facts.";
            let usr = format!(
                "Goal: {message}\nGrounding: {} ({}/100)\nPinned focus: {:?}\nSuggested files: {:?}\nProtected paths: {:?}\nBlast radius: {:?}\nReasons: {:?}",
                grounding.label,
                grounding.score,
                grounding.pinned_files,
                grounding.suggested_files,
                protected_rules,
                blast_summary,
                grounding.reasons
            );
            request_challenge_critique(&cfg, sys, &usr).await.ok()
        } else {
            None
        };

        assistant_content = if let Some(critique) = ai_critique {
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
            for r in &grounding.reasons {
                lines.push(format!("• {r}"));
            }
            if !blast_summary.is_empty() {
                lines.push(format!("• Focus blast radius: {}", blast_summary.join(", ")));
            }
            if !protected_rules.is_empty() {
                lines.push(format!("• Protected guardrails: {}", protected_rules.join(", ")));
            }
            if !grounding.suggested_files.is_empty() {
                lines.push(format!(
                    "• Consider pinning: {}",
                    grounding.suggested_files.join(", ")
                ));
            }
            lines.push(format!("Next: {}", grounding.recommendation));
            lines.join("\n")
        };

        metadata_json = json!({
            "kind": "challenge",
            "read_only": true,
            "used_api": used_api,
            "grounding": grounding,
        })
        .to_string();
    } else if posture == "plan" {
        let proposals = propose_steps_with_focus(
            &state.repo_root,
            &graph,
            &vision,
            &message,
            &pinned_files,
        );
        let mut step_ids = Vec::with_capacity(proposals.len());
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
        step_id_opt = step_ids.first().cloned();
        let rationales: Vec<String> = proposals
            .iter()
            .enumerate()
            .map(|(i, p)| format!("{}. {} — {}", i + 1, p.title, p.rationale))
            .collect();
        assistant_content = format!(
            "Proposed {} draft step(s) (Grounding: {} {}/100):\n{}",
            created_steps.len(),
            grounding.label,
            grounding.score,
            rationales.join("\n")
        );
        metadata_json = json!({
            "kind": "plan",
            "grounding": grounding,
            "step_ids": step_ids,
            "proposals": proposals,
        })
        .to_string();
    } else {
        // "build" posture: steer active Running/Gated step OR create a Draft step (never auto-approve)
        if let Some(active) = state.store.get_active_step(&state.repo_id)? {
            let steered = state
                .store
                .request_step_changes(&state.repo_id, &active.id, &message)?;
            step_id_opt = Some(steered.id.clone());
            assistant_content = format!(
                "Sent steer feedback to active step '{}' (`{}`): Antigravity will receive this on its next MCP check, or click Re-run if using API runner.",
                steered.title, steered.id
            );
            metadata_json = json!({
                "kind": "steer",
                "step_id": steered.id,
                "grounding": grounding,
            })
            .to_string();
        } else {
            let existing_approved = state
                .store
                .list_steps(&state.repo_id)?
                .into_iter()
                .find(|s| s.status == StepStatus::Approved)
                .map(|s| s.id);
            let proposals = propose_steps_with_focus(
                &state.repo_root,
                &graph,
                &vision,
                &message,
                &pinned_files,
            );
            let first = proposals.into_iter().next().ok_or_else(|| {
                WebError::Internal("Failed to propose build draft step".into())
            })?;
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
            step_id_opt = Some(sid.clone());
            created_steps.push(step);
            let queue_note = existing_approved
                .as_deref()
                .map(|id| format!(" (Note: approved step `{id}` is already queued first.)"))
                .unwrap_or_default();
            assistant_content = format!(
                "Created scoped draft '{}' (`{}`) targeting {}. Approve it to hand off to Antigravity or run directly.{queue_note}",
                first.title,
                sid,
                first.allowed_files.join(", ")
            );
            metadata_json = json!({
                "kind": "draft",
                "step_id": sid,
                "queued_approved_step": existing_approved,
                "grounding": grounding,
            })
            .to_string();
        }
    }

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

pub async fn get_focus_pins(State(state): State<Arc<WebAppState>>) -> Result<Json<Value>> {
    let pins = state.store.list_focus_pins(&state.repo_id)?;
    Ok(Json(json!({ "pins": pins })))
}

pub async fn post_focus_pin(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<SetFocusPinRequest>,
) -> Result<Json<Value>> {
    let kind = validate_pin_kind(&req.kind)?;
    let norm = validate_safe_repo_relpath(&req.path)?;
    if req.pinned {
        if kind == "doc" && !norm.starts_with(".ultron/docs/") {
            return Err(WebError::BadRequest(
                "Doc focus pins must reside under '.ultron/docs/'".into(),
            ));
        }
        ensure_existing_repo_file_no_symlink(&state.repo_root, &norm)?;
    }
    let pins = state
        .store
        .set_focus_pin(&state.repo_id, &norm, kind, req.pinned)?;
    Ok(Json(json!({ "pins": pins })))
}

pub async fn get_docs(State(state): State<Arc<WebAppState>>) -> Result<Json<Value>> {
    let repo_root = state.repo_root.clone();
    let (docs, index_md) = tokio::task::spawn_blocking(move || {
        let docs = list_embedded_docs(&repo_root)?;
        let index = read_docs_index(&repo_root)?;
        Ok::<_, ultron_harness::HarnessError>((docs, index))
    })
    .await
    .map_err(|e| WebError::Internal(e.to_string()))??;
    Ok(Json(json!({ "docs": docs, "index": index_md })))
}

pub async fn post_upload_doc(
    State(state): State<Arc<WebAppState>>,
    Json(req): Json<UploadDocRequest>,
) -> Result<Json<Value>> {
    let filename = validate_upload_filename(&req.filename)?;
    let bytes = match (req.content_base64, req.content) {
        (Some(b64), _) => decode_base64_strict(&b64)?,
        (None, Some(text)) => text.into_bytes(),
        (None, None) => {
            return Err(WebError::BadRequest(
                "Provide 'content' or 'content_base64' when uploading a file".into(),
            ));
        }
    };
    if bytes.len() > MAX_UPLOAD_RAW_BYTES {
        return Err(WebError::BadRequest(format!(
            "Uploaded payload ({} bytes) exceeds 10 MiB limit",
            bytes.len()
        )));
    }

    let repo_root = state.repo_root.clone();
    let report = tokio::task::spawn_blocking(move || -> Result<_> {
        let ultron_dir = repo_root.join(".ultron");
        let inbox_dir = ultron_dir.join("inbox");
        check_no_symlink_entry(&ultron_dir)?;
        check_no_symlink_entry(&inbox_dir)?;
        fs::create_dir_all(&inbox_dir)?;
        check_no_symlink_entry(&ultron_dir)?;
        check_no_symlink_entry(&inbox_dir)?;

        let canon_inbox = fs::canonicalize(&inbox_dir)
            .map(strip_windows_verbatim)
            .map_err(|e| WebError::Internal(e.to_string()))?;
        let target = canon_inbox.join(&filename);
        check_no_symlink_entry(&target)?;
        if target.parent().map(Path::to_path_buf).as_ref() != Some(&canon_inbox) {
            return Err(WebError::BadRequest("Invalid upload target path".into()));
        }
        fs::write(&target, &bytes)?;
        let report = sync_inbox_docs(&repo_root)?;
        Ok(report)
    })
    .await
    .map_err(|e| WebError::Internal(e.to_string()))??;

    Ok(Json(serde_json::to_value(report).unwrap_or(Value::Null)))
}

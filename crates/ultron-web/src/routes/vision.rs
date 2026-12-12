//! Vision contract and file-protection routes.

use std::sync::Arc;

use axum::extract::State;
use axum::Json;
use serde::Deserialize;
use ultron_core::{PosixPath, StructuralRule, VisionDoc};

use super::sync_vision_or_404;
use crate::{Result, WebAppState, WebError};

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
pub struct ProtectFileRequest {
    pub path: String,
    pub protected: bool,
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

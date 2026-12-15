//! Thin Axum Control Room web server and embedded SPA backed by real Ultron harness state.

pub mod assets;
pub mod routes;

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::DefaultBodyLimit;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde_json::json;
use thiserror::Error;
use tokio::sync::{Mutex, RwLock};
use ultron_core::{normalize_repo_root, repo_id_for_root, SystemGraph};
use ultron_harness::HarnessError;
use ultron_mcp::McpError;
use ultron_parser::GraphCache;
use ultron_store::{SqliteStore, StoreError};

#[derive(Debug, Error)]
pub enum WebError {
    #[error("{0}")]
    BadRequest(String),

    #[error("{0}")]
    NotFound(String),

    #[error("{0}")]
    Conflict(String),

    #[error("{0}")]
    Internal(String),
}

pub type Result<T> = std::result::Result<T, WebError>;

impl From<StoreError> for WebError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::VisionConflict { .. } | StoreError::ActiveStepExists(_) => {
                Self::Conflict(err.to_string())
            }
            StoreError::StepNotFound(_) | StoreError::NotFound(_) => {
                Self::NotFound(err.to_string())
            }
            StoreError::InvalidVision(_) | StoreError::InvalidStepTransition(_) => {
                Self::BadRequest(err.to_string())
            }
            other => Self::Internal(other.to_string()),
        }
    }
}

impl From<HarnessError> for WebError {
    fn from(err: HarnessError) -> Self {
        match err {
            HarnessError::Store(store_err) => store_err.into(),
            HarnessError::AutoEditOptInRequired(_)
            | HarnessError::InvalidGlob { .. }
            | HarnessError::MalformedDiff(_)
            | HarnessError::NotAGitRepository
            | HarnessError::UnbornHead => Self::BadRequest(err.to_string()),
            HarnessError::DirtyWorkingTree | HarnessError::MergeConflict(_) => {
                Self::Conflict(err.to_string())
            }
            other => Self::Internal(other.to_string()),
        }
    }
}

impl From<std::io::Error> for WebError {
    fn from(err: std::io::Error) -> Self {
        Self::Internal(err.to_string())
    }
}

impl From<McpError> for WebError {
    fn from(err: McpError) -> Self {
        Self::BadRequest(err.to_string())
    }
}

impl IntoResponse for WebError {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, Json(json!({ "error": self.to_string() }))).into_response()
    }
}

/// Shared application state for the Control Room HTTP API.
pub struct WebAppState {
    pub repo_root: PathBuf,
    pub repo_id: String,
    pub store: Arc<SqliteStore>,
    pub graph: Arc<RwLock<SystemGraph>>,
    graph_cache: Arc<std::sync::Mutex<Option<GraphCache>>>,
    pub worktree_lock: Arc<Mutex<()>>,
}

impl WebAppState {
    /// Open a repository, scan its AST graph, open `.ultron/harness.db`, and sync `.ultron/vision.md`.
    pub fn open_repo(repo_root: PathBuf) -> Result<Self> {
        let repo_root = normalize_repo_root(&repo_root);
        let ultron_dir = repo_root.join(".ultron");
        fs::create_dir_all(&ultron_dir)?;

        let store = Arc::new(SqliteStore::open(ultron_dir.join("harness.db"))?);
        let repo_id = repo_id_for_root(&repo_root);
        store.ensure_repository(&repo_id, &repo_root.to_string_lossy())?;
        let _ = ultron_harness::ensure_ultron_git_exclude(&repo_root);
        let _ = store.ensure_starter_vision(&repo_id, &repo_root)?;

        let cache = GraphCache::load(repo_root.clone()).ok();
        let initial_graph = cache
            .as_ref()
            .map(|c| c.graph().clone())
            .unwrap_or_default();

        Ok(Self {
            repo_root,
            repo_id,
            store,
            graph: Arc::new(RwLock::new(initial_graph)),
            graph_cache: Arc::new(std::sync::Mutex::new(cache)),
            worktree_lock: Arc::new(Mutex::new(())),
        })
    }

    pub(crate) fn vision_path(&self) -> PathBuf {
        self.repo_root.join(".ultron").join("vision.md")
    }

    /// Incrementally refresh only files changed since the previous scan via `GraphCache`.
    pub(crate) async fn refresh_graph(&self) {
        let root = self.repo_root.clone();
        let cache_arc = Arc::clone(&self.graph_cache);
        let updated = tokio::task::spawn_blocking(move || {
            let mut guard = cache_arc
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if let Some(cache) = guard.as_mut() {
                if cache.refresh_if_needed().unwrap_or(0) > 0 {
                    return Some(cache.graph().clone());
                }
                return None;
            }
            if let Ok(fresh_cache) = GraphCache::load(root) {
                let cloned = fresh_cache.graph().clone();
                *guard = Some(fresh_cache);
                return Some(cloned);
            }
            None
        })
        .await
        .ok()
        .flatten();

        if let Some(fresh) = updated {
            let mut guard = self.graph.write().await;
            *guard = fresh;
        }
    }
}

/// Build the Control Room Axum router with real API endpoints and embedded static SPA fallback.
pub fn create_router(state: Arc<WebAppState>) -> Router {
    Router::new()
        .route("/api/v1/status", get(routes::get_status))
        .route("/api/v1/revision", get(routes::get_revision))
        .route("/api/v1/codebase", get(routes::get_codebase))
        .route("/api/v1/telemetry", get(routes::get_telemetry))
        .route(
            "/api/v1/vision",
            get(routes::get_vision).put(routes::put_vision),
        )
        .route("/api/v1/vision/lock", post(routes::post_vision_lock))
        .route("/api/v1/vision/unlock", post(routes::post_vision_unlock))
        .route("/api/v1/rules/protect", post(routes::post_protect_file))
        .route("/api/v1/plan/propose", post(routes::post_propose_plan))
        .route(
            "/api/v1/steps",
            get(routes::list_steps).post(routes::create_step),
        )
        .route(
            "/api/v1/steps/{id}",
            put(routes::update_step).delete(routes::delete_step),
        )
        .route(
            "/api/v1/steps/{id}/approve-plan",
            post(routes::approve_step_plan),
        )
        .route("/api/v1/steps/{id}/run", post(routes::run_step))
        .route("/api/v1/steps/{id}/diff", get(routes::get_step_diff))
        .route("/api/v1/steps/{id}/gate", post(routes::gate_step))
        .route(
            "/api/v1/steps/{id}/feedback",
            post(routes::post_step_feedback),
        )
        .route("/api/v1/steps/{id}/merge", post(routes::merge_step))
        .route("/api/v1/steps/{id}/rollback", post(routes::rollback_step))
        .route("/api/v1/steps/{id}/abort", post(routes::abort_step))
        .route("/api/v1/integrations", get(routes::get_integrations))
        .route("/api/v1/connect", post(routes::post_connect_client))
        .route("/api/v1/hook", post(routes::post_toggle_hook))
        .route("/api/v1/cockpit", get(routes::get_cockpit))
        .route(
            "/api/v1/cockpit/settings",
            put(routes::put_cockpit_settings),
        )
        .route(
            "/api/v1/cockpit/grounding",
            post(routes::post_cockpit_grounding),
        )
        .route("/api/v1/cockpit/prompt", post(routes::post_cockpit_prompt))
        .route("/api/v1/chat/{id}", delete(routes::delete_chat_message))
        .route("/api/v1/chat/clear", post(routes::post_clear_chat))
        .route(
            "/api/v1/focus",
            get(routes::get_focus_pins).post(routes::post_focus_pin),
        )
        .route("/api/v1/docs", get(routes::get_docs))
        .route(
            "/api/v1/docs/upload",
            post(routes::post_upload_doc).layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .fallback(assets::serve_spa)
        .with_state(state)
}

/// Bind `preferred` on `127.0.0.1`, falling back through `preferred..=preferred+20` if occupied.
pub async fn bind_available_port(
    preferred: u16,
) -> std::io::Result<(tokio::net::TcpListener, u16)> {
    let end = preferred.saturating_add(20);
    let mut last_err = None;
    for port in preferred..=end {
        match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => {
                let actual = listener.local_addr().map(|a| a.port()).unwrap_or(port);
                return Ok((listener, actual));
            }
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::AddrInUse, "no free port found")
    }))
}

/// Serve the Control Room Axum router on an already-bound TCP listener.
pub async fn serve_listener(
    listener: tokio::net::TcpListener,
    state: Arc<WebAppState>,
) -> std::io::Result<()> {
    axum::serve(listener, create_router(state)).await
}

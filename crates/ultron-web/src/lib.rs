//! Thin Axum Control Room web server and embedded SPA backed by real Ultron harness state.

pub mod assets;
pub mod routes;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;
use thiserror::Error;
use tokio::sync::{Mutex, RwLock};
use ultron_core::SystemGraph;
use ultron_harness::HarnessError;
use ultron_mcp::repo_id_for_root;
use ultron_parser::{parse_source, scan_supported_files, CrossFileResolver};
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

        let vp = ultron_dir.join("vision.md");
        if vp.is_file() {
            let _ = store.sync_and_verify_vision(&repo_id, &vp);
        }

        let graph = Arc::new(RwLock::new(build_graph(&repo_root)));
        Ok(Self {
            repo_root,
            repo_id,
            store,
            graph,
            worktree_lock: Arc::new(Mutex::new(())),
        })
    }

    pub(crate) fn vision_path(&self) -> PathBuf {
        self.repo_root.join(".ultron").join("vision.md")
    }

    pub(crate) async fn refresh_graph(&self) {
        let root = self.repo_root.clone();
        if let Ok(fresh) = tokio::task::spawn_blocking(move || build_graph(&root)).await {
            let mut guard = self.graph.write().await;
            *guard = fresh;
        }
    }
}

/// Build the Control Room Axum router with real API endpoints and embedded static SPA fallback.
pub fn create_router(state: Arc<WebAppState>) -> Router {
    Router::new()
        .route("/api/v1/status", get(routes::get_status))
        .route("/api/v1/telemetry", get(routes::get_telemetry))
        .route(
            "/api/v1/vision",
            get(routes::get_vision).put(routes::put_vision),
        )
        .route("/api/v1/vision/lock", post(routes::post_vision_lock))
        .route("/api/v1/vision/unlock", post(routes::post_vision_unlock))
        .route(
            "/api/v1/steps",
            get(routes::list_steps).post(routes::create_step),
        )
        .route(
            "/api/v1/steps/:id/approve-plan",
            post(routes::approve_step_plan),
        )
        .route("/api/v1/steps/:id/run", post(routes::run_step))
        .route("/api/v1/steps/:id/diff", get(routes::get_step_diff))
        .route("/api/v1/steps/:id/gate", post(routes::gate_step))
        .route("/api/v1/steps/:id/merge", post(routes::merge_step))
        .route("/api/v1/steps/:id/rollback", post(routes::rollback_step))
        .route("/api/v1/steps/:id/abort", post(routes::abort_step))
        .fallback(assets::serve_spa)
        .with_state(state)
}

/// Serve the Control Room Axum router on an already-bound TCP listener.
pub async fn serve_listener(
    listener: tokio::net::TcpListener,
    state: Arc<WebAppState>,
) -> std::io::Result<()> {
    axum::serve(listener, create_router(state)).await
}

fn build_graph(root: &Path) -> SystemGraph {
    let mut graph = SystemGraph::new();
    for (posix_path, lang) in scan_supported_files(root) {
        let abs = root.join(posix_path.to_path_buf());
        if let Ok(content) = fs::read_to_string(&abs) {
            if let Ok(extracted) = parse_source(&posix_path, &content, lang) {
                graph.add_file(extracted.record);
                graph.add_symbols(posix_path, extracted.symbols);
                for edge in extracted.edges {
                    graph.add_edge(edge);
                }
            }
        }
    }
    CrossFileResolver::resolve_graph(&mut graph);
    graph
}

fn normalize_repo_root(path: &Path) -> PathBuf {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_windows_verbatim(canonical)
}

#[cfg(windows)]
fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

#[cfg(not(windows))]
fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    path
}

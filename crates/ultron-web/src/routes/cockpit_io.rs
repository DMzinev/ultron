//! Read-only Focus Context pins, local embedded doc inspection, and validated file uploads.

use std::fs;
use std::path::{Component, Path};
use std::sync::Arc;

use axum::extract::State;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use ultron_core::{strip_windows_verbatim, PosixPath};
use ultron_harness::{list_embedded_docs, read_docs_index, sync_inbox_docs};
use ultron_store::validate_pin_kind;

use crate::{Result, WebAppState, WebError};

const MAX_UPLOAD_RAW_BYTES: usize = 10 * 1024 * 1024;
const MAX_UPLOAD_NAME_LEN: usize = 128;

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
    if rel.is_absolute() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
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
    let has_bad_char = trimmed.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*' | '\0'
            )
    });
    if trimmed.starts_with('.')
        || trimmed.ends_with('.')
        || trimmed.ends_with(' ')
        || trimmed.contains("..")
        || has_bad_char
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

fn b64_nibble(b: u8) -> Result<u8> {
    match b {
        b'A'..=b'Z' => Ok(b - b'A'),
        b'a'..=b'z' => Ok(b - b'a' + 26),
        b'0'..=b'9' => Ok(b - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(WebError::BadRequest("Invalid base64 char".into())),
    }
}

fn decode_base64_strict(input: &str) -> Result<Vec<u8>> {
    let cleaned: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !cleaned.len().is_multiple_of(4) {
        return Err(WebError::BadRequest("Invalid base64 payload length".into()));
    }
    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    for (idx, chunk) in cleaned.as_chunks::<4>().0.iter().enumerate() {
        let is_last = (idx + 1) * 4 == cleaned.len();
        let (a, b) = (b64_nibble(chunk[0])?, b64_nibble(chunk[1])?);
        out.push((a << 2) | (b >> 4));
        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return Err(WebError::BadRequest("Malformed base64 padding".into()));
            }
            break;
        }
        let c = b64_nibble(chunk[2])?;
        out.push((b << 4) | (c >> 2));
        if chunk[3] == b'=' {
            if !is_last {
                return Err(WebError::BadRequest("Malformed base64 padding".into()));
            }
            break;
        }
        out.push((c << 6) | b64_nibble(chunk[3])?);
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

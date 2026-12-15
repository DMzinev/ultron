//! Pre-write diff-gated OpenAI-compatible HTTP API runner with remediation retry.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use ultron_core::{GateVerdict, PlanStep, PosixPath, SystemGraph, VisionDoc};

use crate::config::HarnessConfig;
use crate::diff::{
    apply_patch_in_memory, extract_file_patch, is_file_deleted_in_diff, parse_unified_diff,
};
use crate::error::{HarnessError, Result};
use crate::gate::{evaluate_diff_gate, GateOptions};
use crate::renderers::{render_packet, PacketFormat};
use crate::runner::RunnerRequest;

const DEFAULT_API_BASE: &str = "https://api.openai.com/v1";
const DEFAULT_MODEL: &str = "gpt-4o-mini";
const DEFAULT_MAX_RETRIES: usize = 1;

/// Resolved runtime configuration for the OpenAI-compatible API runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiRunnerConfig {
    pub api_base: String,
    pub api_key: String,
    pub model: String,
    pub max_retries: usize,
}

impl ApiRunnerConfig {
    /// Resolve configuration from environment variables (`ULTRON_API_BASE`, `ULTRON_API_KEY`,
    /// `ULTRON_MODEL`) overriding `[api]` in `.ultron/config.toml` and defaults.
    pub fn from_env_and_config(cfg: &HarnessConfig) -> Result<Self> {
        Self::from_config_with_env(cfg, |name| std::env::var(name).ok())
    }

    /// Resolve configuration using a caller-supplied env lookup (for race-free tests).
    pub fn from_config_with_env<F>(cfg: &HarnessConfig, env_lookup: F) -> Result<Self>
    where
        F: Fn(&str) -> Option<String>,
    {
        let api_sec = cfg.api.as_ref();
        let non_empty =
            |v: Option<String>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());

        let api_key = non_empty(env_lookup("ULTRON_API_KEY"))
            .or_else(|| non_empty(api_sec.and_then(|a| a.api_key.clone())))
            .ok_or_else(|| {
                HarnessError::RunnerFailed(
                    "Missing API key: set ULTRON_API_KEY or [api].api_key in .ultron/config.toml"
                        .to_string(),
                )
            })?;

        let api_base = non_empty(env_lookup("ULTRON_API_BASE"))
            .or_else(|| non_empty(api_sec.and_then(|a| a.api_base.clone())))
            .unwrap_or_else(|| DEFAULT_API_BASE.to_string())
            .trim_end_matches('/')
            .to_string();

        let model = non_empty(env_lookup("ULTRON_MODEL"))
            .or_else(|| non_empty(api_sec.and_then(|a| a.model.clone())))
            .unwrap_or_else(|| DEFAULT_MODEL.to_string());

        let max_retries = api_sec
            .and_then(|a| a.max_retries)
            .unwrap_or(DEFAULT_MAX_RETRIES);

        Ok(Self {
            api_base,
            api_key,
            model,
            max_retries,
        })
    }
}

/// Output produced when the pre-write gated API runner succeeds and applies a patch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiRunResult {
    pub attempts: usize,
    pub model: String,
    pub diff_text: String,
    pub pre_write_verdict: GateVerdict,
    pub applied_files: Vec<PosixPath>,
}

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ChatMessage,
}

#[derive(Debug, Deserialize)]
struct ChatMessage {
    content: Option<String>,
}

/// Strip optional markdown ```diff / ``` fences from a model completion response.
pub fn strip_diff_fences(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let mut blocks: Vec<String> = Vec::new();
    let mut in_fence = false;
    let mut current: Vec<&str> = Vec::new();

    for line in trimmed.lines() {
        let t = line.trim();
        if !in_fence {
            if t.starts_with("```") {
                in_fence = true;
                current.clear();
            }
        } else if t == "```" {
            blocks.push(current.join("\n"));
            in_fence = false;
            current.clear();
        } else {
            current.push(line);
        }
    }

    if in_fence && !current.is_empty() {
        blocks.push(current.join("\n"));
    }

    if let Some(best) = blocks
        .iter()
        .find(|b| b.contains("--- ") && b.contains("+++ "))
        .or_else(|| blocks.first())
    {
        return best.trim().to_string();
    }

    trimmed.to_string()
}

fn validate_relative_worktree_path(rel: &PosixPath) -> Result<()> {
    let raw = rel.as_str();
    if raw.is_empty()
        || raw.starts_with('/')
        || raw.contains('\\')
        || raw.contains(':')
        || raw == ".ultron"
        || raw.starts_with(".ultron/")
    {
        return Err(HarnessError::RunnerFailed(format!(
            "Unsafe target path rejected: '{raw}'"
        )));
    }
    for comp in Path::new(raw).components() {
        match comp {
            Component::Normal(_) => {}
            _ => {
                return Err(HarnessError::RunnerFailed(format!(
                    "Path traversal rejected in diff target: '{raw}'"
                )));
            }
        }
    }
    Ok(())
}

fn check_prewrite_structural_sanity(diff: &str) -> Option<GateVerdict> {
    let parsed = parse_unified_diff(diff);
    let mut blocking_reasons = Vec::new();

    if parsed.touched_files.is_empty() {
        blocking_reasons.push(
            "Model response did not contain a valid unified diff (missing ---/+++ file headers)."
                .to_string(),
        );
    }

    for file in &parsed.touched_files {
        if let Err(err) = validate_relative_worktree_path(file) {
            blocking_reasons.push(err.to_string());
            continue;
        }
        if !is_file_deleted_in_diff(diff, file) && extract_file_patch(diff, file).is_none() {
            blocking_reasons.push(format!(
                "Unified diff for '{}' is missing valid @@ hunk headers.",
                file
            ));
        }
    }

    if blocking_reasons.is_empty() {
        None
    } else {
        let remediation_advice = format!(
            "Resolve the following blocking diff format violation(s):\n- {}",
            blocking_reasons.join("\n- ")
        );
        Some(GateVerdict {
            passed: false,
            blocking_reasons,
            warnings: Vec::new(),
            touched_files: parsed.touched_files,
            verify_exit_code: None,
            verify_output_tail: String::new(),
            remediation_advice,
        })
    }
}

fn ensure_within_worktree(worktree_root: &Path, target: &Path) -> Result<()> {
    let canon_root = std::fs::canonicalize(worktree_root)?;
    let mut check = target.parent();
    while let Some(dir) = check {
        if dir.exists() {
            let canon_dir = std::fs::canonicalize(dir)?;
            if !canon_dir.starts_with(&canon_root) {
                return Err(HarnessError::RunnerFailed(format!(
                    "Target '{}' resolves outside worktree '{}'",
                    target.display(),
                    worktree_root.display()
                )));
            }
            break;
        }
        check = dir.parent();
    }
    Ok(())
}

fn apply_approved_diff(
    worktree_path: &Path,
    diff_text: &str,
    touched_files: &[PosixPath],
) -> Result<()> {
    let mut staged: Vec<(PathBuf, Option<String>)> = Vec::with_capacity(touched_files.len());

    for file in touched_files {
        validate_relative_worktree_path(file)?;
        let abs_path = worktree_path.join(file.to_path_buf());
        ensure_within_worktree(worktree_path, &abs_path)?;

        if is_file_deleted_in_diff(diff_text, file) {
            staged.push((abs_path, None));
            continue;
        }

        let file_patch = extract_file_patch(diff_text, file).ok_or_else(|| {
            HarnessError::MalformedDiff(format!("No patch hunks found for '{file}'"))
        })?;
        let base_content = match std::fs::read_to_string(&abs_path) {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e.into()),
        };
        let mut patched = apply_patch_in_memory(&base_content, &file_patch)?;
        if !patched.is_empty() && !patched.ends_with('\n') {
            patched.push('\n');
        }
        staged.push((abs_path, Some(patched)));
    }

    for (abs_path, content_opt) in staged {
        match content_opt {
            None => {
                if abs_path.exists() {
                    std::fs::remove_file(&abs_path)?;
                }
            }
            Some(content) => {
                if let Some(parent) = abs_path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&abs_path, content)?;
            }
        }
    }

    Ok(())
}

async fn request_completion(
    client: &reqwest::Client,
    api_cfg: &ApiRunnerConfig,
    messages: &[serde_json::Value],
) -> Result<String> {
    let url = format!(
        "{}/chat/completions",
        api_cfg.api_base.trim_end_matches('/')
    );
    let body = json!({
        "model": api_cfg.model,
        "temperature": 0.0,
        "messages": messages,
    });

    let resp = client
        .post(&url)
        .bearer_auth(&api_cfg.api_key)
        .json(&body)
        .send()
        .await
        .map_err(|e| HarnessError::RunnerFailed(format!("API request to '{url}' failed: {e}")))?;

    let status = resp.status();
    if !status.is_success() {
        let err_body = resp.text().await.unwrap_or_default();
        return Err(HarnessError::RunnerFailed(format!(
            "API endpoint '{url}' returned HTTP {status}: {err_body}"
        )));
    }

    let parsed: ChatCompletionResponse = resp.json().await.map_err(|e| {
        HarnessError::RunnerFailed(format!("Failed to decode API JSON response: {e}"))
    })?;

    parsed
        .choices
        .into_iter()
        .next()
        .and_then(|c| c.message.content)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            HarnessError::RunnerFailed(
                "API response did not contain choices[0].message.content".to_string(),
            )
        })
}

/// Execute the OpenAI-compatible HTTP API runner with pre-write `evaluate_diff_gate` validation
/// and remediation retry before touching any file in `req.worktree_path`.
pub async fn execute_api_runner(
    req: &RunnerRequest,
    cfg: &HarnessConfig,
    graph: &SystemGraph,
    vision: &VisionDoc,
    step: &PlanStep,
) -> Result<ApiRunResult> {
    let api_cfg = ApiRunnerConfig::from_env_and_config(cfg)?;
    execute_api_runner_with_config(req, cfg, &api_cfg, graph, vision, step).await
}

/// Execute the API runner with an explicit `ApiRunnerConfig` (enabling env-free parallel tests).
pub async fn execute_api_runner_with_config(
    req: &RunnerRequest,
    cfg: &HarnessConfig,
    api_cfg: &ApiRunnerConfig,
    graph: &SystemGraph,
    vision: &VisionDoc,
    step: &PlanStep,
) -> Result<ApiRunResult> {
    if api_cfg.api_key.trim().is_empty() {
        return Err(HarnessError::RunnerFailed(
            "Missing API key: set ULTRON_API_KEY or [api].api_key in .ultron/config.toml"
                .to_string(),
        ));
    }

    let timeout_secs = if req.timeout_secs > 0 {
        req.timeout_secs
    } else {
        cfg.timeout_secs.max(1)
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .map_err(|e| HarnessError::RunnerFailed(format!("Failed to build HTTP client: {e}")))?;

    let packet_md = render_packet(&req.packet, PacketFormat::Markdown);
    let system_prompt = "You are a surgical coding assistant. Respond with ONLY a valid unified diff (--- a/<path>, +++ b/<path>, @@ hunks) touching only the allowed_files in the contract. Do not include prose outside the diff.";

    let mut messages = vec![
        json!({ "role": "system", "content": system_prompt }),
        json!({ "role": "user", "content": packet_md }),
    ];

    let max_attempts = api_cfg.max_retries.saturating_add(1);
    let gate_opts = GateOptions {
        strict_heuristics: cfg.strict_heuristics,
        run_verify_cmd: false,
        verify_timeout_secs: cfg.timeout_secs,
        diff_already_applied: false,
    };

    for attempt in 1..=max_attempts {
        let raw_content = request_completion(&client, api_cfg, &messages).await?;
        let diff = strip_diff_fences(&raw_content);

        let verdict = match check_prewrite_structural_sanity(&diff) {
            Some(bad_format_verdict) => bad_format_verdict,
            None => evaluate_diff_gate(&req.worktree_path, graph, vision, step, &diff, &gate_opts)?,
        };

        if verdict.passed {
            let applied_files = verdict.touched_files.clone();
            apply_approved_diff(&req.worktree_path, &diff, &applied_files)?;
            return Ok(ApiRunResult {
                attempts: attempt,
                model: api_cfg.model.clone(),
                diff_text: diff,
                pre_write_verdict: verdict,
                applied_files,
            });
        }

        if attempt < max_attempts {
            messages.push(json!({ "role": "assistant", "content": raw_content }));
            let feedback = format!(
                "Your previous diff was REJECTED by Ultron's pre-write guardrail gate and nothing was written to disk.\nBlocking reasons:\n- {}\n\n{}\n\nReturn a corrected unified diff ONLY.",
                verdict.blocking_reasons.join("\n- "),
                verdict.remediation_advice
            );
            messages.push(json!({ "role": "user", "content": feedback }));
        } else {
            return Err(HarnessError::RunnerFailed(format!(
                "Pre-write guardrail gate rejected API diff after {attempt} attempt(s):\n{}",
                verdict.remediation_advice
            )));
        }
    }

    unreachable!("attempt loop always returns on final attempt")
}

/// Request a read-only architectural critique using `[api]` / `ULTRON_API_*` settings.
pub async fn request_challenge_critique(
    cfg: &HarnessConfig,
    system_prompt: &str,
    user_prompt: &str,
) -> Result<String> {
    let api_cfg = ApiRunnerConfig::from_env_and_config(cfg)?;
    let timeout = cfg.timeout_secs.clamp(1, 30);
    request_challenge_critique_with_config(&api_cfg, timeout, system_prompt, user_prompt).await
}

/// Execute a bounded challenge critique against an explicit `ApiRunnerConfig` (for race-free tests).
pub async fn request_challenge_critique_with_config(
    api_cfg: &ApiRunnerConfig,
    timeout_secs: u64,
    system_prompt: &str,
    user_prompt: &str,
) -> Result<String> {
    if api_cfg.api_key.trim().is_empty() {
        return Err(HarnessError::RunnerFailed(
            "Missing API key: set ULTRON_API_KEY or [api].api_key in .ultron/config.toml"
                .to_string(),
        ));
    }
    let bounded_timeout = timeout_secs.clamp(1, 30);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(bounded_timeout))
        .build()
        .map_err(|e| HarnessError::RunnerFailed(format!("Failed to build HTTP client: {e}")))?;

    let messages = vec![
        json!({ "role": "system", "content": system_prompt }),
        json!({ "role": "user", "content": user_prompt }),
    ];
    request_completion(&client, api_cfg, &messages).await
}

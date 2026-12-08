//! Harness MCP tools exposed to coding agents across multi-repo workspaces.

use std::fs;
use std::path::PathBuf;

use serde_json::{json, Value};
use ultron_core::{ExecutionMode, PlanStep, PosixPath, StepStatus, TelemetryEvent, VisionDoc};
use ultron_harness::{
    compile_surgical_context, evaluate_diff_gate, render_packet, GateOptions, HarnessConfig,
    PacketFormat, WorktreeManager,
};
use ultron_store::{NewStep, SqliteStore};

use crate::error::{McpError, Result};
use crate::protocol::{ToolCallResult, ToolDefinition};
use crate::RepoContext;

pub struct ToolRegistry {
    definitions: Vec<ToolDefinition>,
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self {
            definitions: vec![
                ToolDefinition {
                    name: "get_vision".to_string(),
                    description: "Returns the repository's parsed .ultron/vision.md contract, lock status, and structural rules."
                        .to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "repo_path": { "type": "string", "description": "Optional repository root path." }
                        }
                    }),
                },
                ToolDefinition {
                    name: "list_steps".to_string(),
                    description: "Lists all sequential plan steps and their statuses for the repository."
                        .to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "repo_path": { "type": "string", "description": "Optional repository root path." }
                        }
                    }),
                },
                ToolDefinition {
                    name: "get_active_step".to_string(),
                    description: "Returns the active (running/gated) step, or optionally claims the next approved step into running (direct mode) when vision is locked."
                        .to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "repo_path": { "type": "string", "description": "Optional repository root path." },
                            "claim": { "type": "boolean", "description": "If true and no step is active, claim the next approved step into running." },
                            "step_id": { "type": "string", "description": "Optional specific approved step ID to claim." }
                        }
                    }),
                },
                ToolDefinition {
                    name: "propose_plan".to_string(),
                    description: "Creates one or more draft plan steps (never approved) for human review."
                        .to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "repo_path": { "type": "string", "description": "Optional repository root path." },
                            "steps": {
                                "type": "array",
                                "description": "Array of draft step definitions.",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "id": { "type": "string" },
                                        "title": { "type": "string" },
                                        "intent": { "type": "string" },
                                        "allowed_files": { "type": "array", "items": { "type": "string" } },
                                        "forbidden_files": { "type": "array", "items": { "type": "string" } },
                                        "acceptance_criteria": { "type": "array", "items": { "type": "string" } },
                                        "verify_cmd": { "type": "string" },
                                        "token_budget": { "type": "integer" }
                                    },
                                    "required": ["title"]
                                }
                            }
                        },
                        "required": ["steps"]
                    }),
                },
                ToolDefinition {
                    name: "get_surgical_context".to_string(),
                    description: "Compiles a token-budgeted surgical context packet and records compression telemetry."
                        .to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "repo_path": { "type": "string", "description": "Optional repository root path." },
                            "step_id": { "type": "string", "description": "Plan step ID to compile context for." },
                            "target_file": { "type": "string", "description": "Target file path for ad-hoc context." },
                            "format": { "type": "string", "enum": ["markdown", "claude_xml", "cursor", "json"] },
                            "budget": { "type": "integer", "description": "Optional token budget override." }
                        }
                    }),
                },
                ToolDefinition {
                    name: "validate_diff".to_string(),
                    description: "Evaluates a proposed unified diff in-memory against vision lock, step boundaries, and AST rules without touching disk."
                        .to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "repo_path": { "type": "string", "description": "Optional repository root path." },
                            "diff_text": { "type": "string", "description": "Unified diff text to validate." },
                            "step_id": { "type": "string", "description": "Optional step ID for boundary scope." },
                            "allowed_files": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": "Optional allowed file globs when no step_id is supplied."
                            },
                            "strict_heuristics": { "type": "boolean" }
                        },
                        "required": ["diff_text"]
                    }),
                },
                ToolDefinition {
                    name: "record_step_result".to_string(),
                    description: "Independently captures git diff HEAD + untracked files, runs the full guardrail gate + verify_cmd, and transitions the step to gated (never merged)."
                        .to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "repo_path": { "type": "string", "description": "Optional repository root path." },
                            "step_id": { "type": "string", "description": "Optional step ID (defaults to active step)." },
                            "summary": { "type": "string", "description": "Optional agent summary of changes made." }
                        }
                    }),
                },
            ],
        }
    }

    pub fn list_tools(&self) -> &[ToolDefinition] {
        &self.definitions
    }

    /// Execute a harness tool against a refreshed `RepoContext`.
    pub fn dispatch_in_repo(name: &str, args: &Value, ctx: &RepoContext) -> ToolCallResult {
        let outcome = match name {
            "get_vision" => handle_get_vision(ctx),
            "list_steps" => handle_list_steps(ctx),
            "get_active_step" => handle_get_active_step(args, ctx),
            "propose_plan" => handle_propose_plan(args, ctx),
            "get_surgical_context" => handle_get_surgical_context(args, ctx),
            "validate_diff" => handle_validate_diff(args, ctx),
            "record_step_result" => handle_record_step_result(args, ctx),
            unknown => return ToolCallResult::error(format!("Unknown tool: {unknown}")),
        };

        match outcome {
            Ok(res) => res,
            Err(err) => ToolCallResult::error(err.to_string()),
        }
    }
}

fn json_result(val: Value) -> ToolCallResult {
    ToolCallResult::text(serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".to_string()))
}

fn open_repo_store(ctx: &RepoContext) -> Result<SqliteStore> {
    let ultron_dir = ctx.root.join(".ultron");
    fs::create_dir_all(&ultron_dir)?;
    let store = SqliteStore::open(ultron_dir.join("harness.db"))?;
    store.ensure_repository(&ctx.repo_id, &ctx.root.to_string_lossy())?;
    Ok(store)
}

fn sync_vision_required(ctx: &RepoContext, store: &SqliteStore) -> Result<VisionDoc> {
    let vision_path = ctx.root.join(".ultron").join("vision.md");
    if !vision_path.is_file() {
        return Err(McpError::Protocol(format!(
            "No .ultron/vision.md found in '{}'. Run `ultron init` first.",
            ctx.root.display()
        )));
    }
    Ok(store.sync_and_verify_vision(&ctx.repo_id, &vision_path)?)
}

fn find_repo_step(store: &SqliteStore, repo_id: &str, step_id: &str) -> Result<PlanStep> {
    store
        .list_steps(repo_id)?
        .into_iter()
        .find(|s| s.id == step_id)
        .ok_or_else(|| {
            McpError::Protocol(format!(
                "Step '{step_id}' not found in repository '{repo_id}'"
            ))
        })
}

fn handle_get_vision(ctx: &RepoContext) -> Result<ToolCallResult> {
    let store = open_repo_store(ctx)?;
    let vision = sync_vision_required(ctx, &store)?;
    Ok(json_result(serde_json::to_value(vision)?))
}

fn handle_list_steps(ctx: &RepoContext) -> Result<ToolCallResult> {
    let store = open_repo_store(ctx)?;
    let steps = store.list_steps(&ctx.repo_id)?;
    Ok(json_result(json!({
        "repo_id": ctx.repo_id,
        "steps": steps,
    })))
}

fn handle_get_active_step(args: &Value, ctx: &RepoContext) -> Result<ToolCallResult> {
    let store = open_repo_store(ctx)?;
    let claim = args.get("claim").and_then(|v| v.as_bool()).unwrap_or(false);
    let requested_id = args
        .get("step_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let active = store.get_active_step(&ctx.repo_id)?;
    if !claim {
        return Ok(json_result(json!({
            "active_step": active,
            "claimed": false,
        })));
    }

    // Claiming requires a locked, untampered vision contract (fail closed).
    let vision = sync_vision_required(ctx, &store)?;
    if !vision.locked || vision.dirty {
        return Err(McpError::Protocol(
            "Vision lock check failed: .ultron/vision.md is unlocked or modified (dirty). Lock vision before claiming a step."
                .to_string(),
        ));
    }

    if let Some(existing) = active {
        if let Some(req) = requested_id {
            if existing.id != req {
                return Err(McpError::Protocol(format!(
                    "Cannot claim '{req}': step '{}' is already '{}'",
                    existing.id,
                    existing.status.as_str()
                )));
            }
        }
        return Ok(json_result(json!({
            "active_step": existing,
            "claimed": false,
        })));
    }

    let target = match requested_id {
        Some(id) => {
            let step = find_repo_step(&store, &ctx.repo_id, id)?;
            if step.status != StepStatus::Approved {
                return Err(McpError::Protocol(format!(
                    "Step '{}' cannot be claimed from status '{}' (must be 'approved')",
                    step.id,
                    step.status.as_str()
                )));
            }
            step
        }
        None => match store
            .list_steps(&ctx.repo_id)?
            .into_iter()
            .find(|s| s.status == StepStatus::Approved)
        {
            Some(step) => step,
            None => {
                return Ok(json_result(json!({
                    "active_step": Value::Null,
                    "claimed": false,
                    "message": "No approved step available to claim."
                })));
            }
        },
    };

    let started = store.start_step(
        &ctx.repo_id,
        &target.id,
        ExecutionMode::Direct,
        None,
        None,
        None,
    )?;

    Ok(json_result(json!({
        "active_step": started,
        "claimed": true,
    })))
}

fn string_array_arg(obj: &Value, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn handle_propose_plan(args: &Value, ctx: &RepoContext) -> Result<ToolCallResult> {
    let steps_arr = args
        .get("steps")
        .and_then(|v| v.as_array())
        .filter(|arr| !arr.is_empty())
        .ok_or_else(|| {
            McpError::Protocol("'steps' must be a non-empty array of step definitions".to_string())
        })?;

    let store = open_repo_store(ctx)?;
    let mut created_steps = Vec::with_capacity(steps_arr.len());

    for raw_step in steps_arr {
        let title = raw_step
            .get("title")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| McpError::Protocol("Each step requires a non-empty 'title'".into()))?
            .to_string();

        let intent = raw_step
            .get("intent")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| title.clone());

        let id = raw_step
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        let verify_cmd = raw_step
            .get("verify_cmd")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        let token_budget = raw_step
            .get("token_budget")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .filter(|&n| n > 0)
            .unwrap_or(1200);

        let created = store.create_step(
            &ctx.repo_id,
            NewStep {
                id,
                title,
                intent,
                allowed_files: string_array_arg(raw_step, "allowed_files"),
                forbidden_files: string_array_arg(raw_step, "forbidden_files"),
                acceptance_criteria: string_array_arg(raw_step, "acceptance_criteria"),
                verify_cmd,
                token_budget,
            },
        )?;
        created_steps.push(created);
    }

    Ok(json_result(json!({
        "created_steps": created_steps,
    })))
}

fn parse_packet_format(raw: Option<&str>) -> Result<PacketFormat> {
    match raw
        .unwrap_or("markdown")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "markdown" | "md" => Ok(PacketFormat::Markdown),
        "claude_xml" | "xml" | "claude" => Ok(PacketFormat::ClaudeXml),
        "cursor" => Ok(PacketFormat::Cursor),
        "json" => Ok(PacketFormat::Json),
        other => Err(McpError::Protocol(format!(
            "Unsupported packet format '{other}'. Expected markdown, claude_xml, cursor, or json."
        ))),
    }
}

fn ad_hoc_step(allowed_files: Vec<String>, budget: usize) -> PlanStep {
    PlanStep {
        id: "ad-hoc".to_string(),
        seq: 0,
        title: "Ad-hoc context".to_string(),
        intent: "Inspect surgical context".to_string(),
        allowed_files: allowed_files
            .into_iter()
            .map(|p| PosixPath::new(p).as_str().to_string())
            .collect(),
        forbidden_files: Vec::new(),
        acceptance_criteria: Vec::new(),
        verify_cmd: None,
        token_budget: budget,
        status: StepStatus::Draft,
        execution_mode: ExecutionMode::Direct,
        worktree_branch: None,
        worktree_path: None,
        runner_pid: None,
        started_at: None,
        last_gate: None,
        created_at: String::new(),
        updated_at: String::new(),
    }
}

fn default_empty_vision() -> VisionDoc {
    VisionDoc {
        summary: String::new(),
        goals: Vec::new(),
        non_goals: Vec::new(),
        decisions: Vec::new(),
        rules: Vec::new(),
        locked: false,
        dirty: false,
        content_hash: String::new(),
    }
}

fn handle_get_surgical_context(args: &Value, ctx: &RepoContext) -> Result<ToolCallResult> {
    let store = open_repo_store(ctx)?;
    let budget_override = args
        .get("budget")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .filter(|&n| n > 0);
    let format = parse_packet_format(args.get("format").and_then(|v| v.as_str()))?;

    let step_id = args
        .get("step_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let target_file = args
        .get("target_file")
        .or_else(|| args.get("file_path"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut step = if let Some(id) = step_id {
        find_repo_step(&store, &ctx.repo_id, id)?
    } else if let Some(target) = target_file {
        ad_hoc_step(vec![target.to_string()], budget_override.unwrap_or(1200))
    } else if let Some(active) = store.get_active_step(&ctx.repo_id)? {
        active
    } else {
        return Err(McpError::Protocol(
            "Provide 'step_id' or 'target_file', or have an active step.".to_string(),
        ));
    };

    if let Some(budget) = budget_override {
        step.token_budget = budget;
    }

    let vision_path = ctx.root.join(".ultron").join("vision.md");
    let vision = if vision_path.is_file() {
        store.sync_and_verify_vision(&ctx.repo_id, &vision_path)?
    } else {
        default_empty_vision()
    };

    let packet = compile_surgical_context(&ctx.root, &ctx.graph, &vision, &step)?;
    let rendered = render_packet(&packet, format);

    let event = TelemetryEvent {
        step_id: (step.id != "ad-hoc").then(|| step.id.clone()),
        actor: "mcp".to_string(),
        packet_tokens: packet.packet_tokens,
        neighborhood_baseline_tokens: packet.neighborhood_baseline_tokens,
        gate_passed: step.last_gate.as_ref().is_none_or(|g| g.passed),
        blocked_count: 0,
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    store.record_telemetry(&ctx.repo_id, &event)?;

    Ok(json_result(json!({
        "packet": packet,
        "rendered": rendered,
    })))
}

fn handle_validate_diff(args: &Value, ctx: &RepoContext) -> Result<ToolCallResult> {
    let diff_text = args
        .get("diff_text")
        .and_then(|v| v.as_str())
        .ok_or_else(|| McpError::Protocol("Missing required parameter 'diff_text'".to_string()))?;

    let store = open_repo_store(ctx)?;
    let vision = sync_vision_required(ctx, &store)?;

    let step = if let Some(id) = args
        .get("step_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        find_repo_step(&store, &ctx.repo_id, id)?
    } else {
        let allowed = string_array_arg(args, "allowed_files");
        if !allowed.is_empty() {
            ad_hoc_step(allowed, 1200)
        } else if let Some(active) = store.get_active_step(&ctx.repo_id)? {
            active
        } else {
            return Err(McpError::Protocol(
                "Provide 'step_id' or 'allowed_files', or have an active step.".to_string(),
            ));
        }
    };

    let cfg = HarnessConfig::load(&ctx.root)?;
    let strict_heuristics = args
        .get("strict_heuristics")
        .and_then(|v| v.as_bool())
        .unwrap_or(cfg.strict_heuristics);

    let verdict = evaluate_diff_gate(
        &ctx.root,
        &ctx.graph,
        &vision,
        &step,
        diff_text,
        &GateOptions {
            strict_heuristics,
            run_verify_cmd: false,
            verify_timeout_secs: cfg.timeout_secs,
            diff_already_applied: false,
        },
    )?;

    Ok(json_result(json!({
        "status": if verdict.passed { "APPROVED" } else { "REJECTED" },
        "passed": verdict.passed,
        "touched_files": verdict.touched_files,
        "blocking_reasons": verdict.blocking_reasons,
        "warnings": verdict.warnings,
        "remediation_advice": verdict.remediation_advice,
    })))
}

fn handle_record_step_result(args: &Value, ctx: &RepoContext) -> Result<ToolCallResult> {
    let store = open_repo_store(ctx)?;
    let step = if let Some(id) = args
        .get("step_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        find_repo_step(&store, &ctx.repo_id, id)?
    } else {
        store.get_active_step(&ctx.repo_id)?.ok_or_else(|| {
            McpError::Protocol(format!("No active step for repository '{}'", ctx.repo_id))
        })?
    };

    if !matches!(step.status, StepStatus::Running | StepStatus::Gated) {
        return Err(McpError::Protocol(format!(
            "Step '{}' has status '{}' and cannot be gated (expected 'running' or 'gated')",
            step.id,
            step.status.as_str()
        )));
    }

    let vision = sync_vision_required(ctx, &store)?;
    let diff_root = match (step.execution_mode, step.worktree_path.as_deref()) {
        (ExecutionMode::Worktree, Some(wt)) => {
            let p = PathBuf::from(wt);
            if p.is_absolute() {
                p
            } else {
                ctx.root.join(p)
            }
        }
        _ => ctx.root.clone(),
    };

    let diff_text = WorktreeManager::capture_worktree_diff(&diff_root)?;
    let cfg = HarnessConfig::load(&ctx.root)?;
    let verdict = evaluate_diff_gate(
        &diff_root,
        &ctx.graph,
        &vision,
        &step,
        &diff_text,
        &GateOptions {
            strict_heuristics: cfg.strict_heuristics,
            run_verify_cmd: true,
            verify_timeout_secs: cfg.timeout_secs,
            diff_already_applied: true,
        },
    )?;

    let gated_step = store.mark_step_gated(&step.id, &verdict)?;
    let event = TelemetryEvent {
        step_id: Some(step.id.clone()),
        actor: "mcp".to_string(),
        packet_tokens: 0,
        neighborhood_baseline_tokens: 0,
        gate_passed: verdict.passed,
        blocked_count: verdict.blocking_reasons.len(),
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    store.record_telemetry(&ctx.repo_id, &event)?;

    let summary = args
        .get("summary")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    Ok(json_result(json!({
        "step": gated_step,
        "verdict": verdict,
        "summary": summary,
        "diff_bytes": diff_text.len(),
    })))
}

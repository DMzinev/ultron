//! Harness MCP tools exposed to coding agents across multi-repo workspaces.

use serde_json::{json, Value};
use ultron_core::{ExecutionMode, GraphQuery, PlanStep, PosixPath, StepStatus};
use ultron_harness::{
    detect_verify_command, evaluate_diff_gate, humanize_gate_verdict, propose_steps_with_focus,
    read_target_file_contents, render_packet, step_diff_root, summarize_codebase,
    summarize_diff_changes, GateOptions, HarnessConfig, HarnessWorkspace, PacketFormat,
    WorktreeManager,
};
use ultron_store::NewStep;

use crate::error::{McpError, Result};
use crate::protocol::{ToolCallResult, ToolDefinition};
use crate::RepoContext;

const MAX_INLINE_FILE_BYTES: usize = 32 * 1024;
const MAX_INLINE_TOTAL_BYTES: usize = 96 * 1024;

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
                    name: "start_next_step".to_string(),
                    description: "One-call agent handoff: verifies locked vision, returns any active step (including human review feedback) or claims the next approved step, compiles its surgical context, and optionally includes small target files."
                        .to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "repo_path": { "type": "string", "description": "Optional repository root path." },
                            "step_id": { "type": "string", "description": "Optional specific approved step ID to claim." },
                            "mode": { "type": "string", "enum": ["direct", "worktree"], "description": "Execution mode when claiming a new step (defaults to 'direct')." },
                            "format": { "type": "string", "enum": ["markdown", "claude_xml", "cursor", "json"] },
                            "include_target_contents": { "type": "boolean", "description": "Include full contents of small allowed target files (default true)." }
                        }
                    }),
                },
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
                    name: "get_codebase_overview".to_string(),
                    description: "Returns Ultron's plain-English codebase map: areas, high-impact shared files, symbols, callers, dependencies, protected files, and architecture warnings."
                        .to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "repo_path": { "type": "string", "description": "Optional repository root path." },
                            "area": { "type": "string", "description": "Optional area prefix filter (e.g. 'crates/ultron-mcp' or 'src')." }
                        }
                    }),
                },
                ToolDefinition {
                    name: "get_blast_radius".to_string(),
                    description: "Calculates direct callers, transitive impacted files, and risk level for a target file from the live AST graph."
                        .to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "repo_path": { "type": "string", "description": "Optional repository root path." },
                            "target_file": { "type": "string", "description": "Repository-relative file path." }
                        },
                        "required": ["target_file"]
                    }),
                },
                ToolDefinition {
                    name: "list_steps".to_string(),
                    description: "Lists all sequential plan steps, statuses, agent summaries, and human review feedback for the repository."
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
                    description: "Returns the active (running/gated) step, or optionally claims the next approved step when vision is locked."
                        .to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "repo_path": { "type": "string", "description": "Optional repository root path." },
                            "claim": { "type": "boolean", "description": "If true and no step is active, claim the next approved step into running." },
                            "step_id": { "type": "string", "description": "Optional specific approved step ID to claim." },
                            "mode": { "type": "string", "enum": ["direct", "worktree"], "description": "Optional execution mode when claiming ('direct' default or 'worktree')." }
                        }
                    }),
                },
                ToolDefinition {
                    name: "propose_plan".to_string(),
                    description: "Creates one or more draft plan steps (never approved) for human review. Accepts either explicit 'steps' or a plain-English 'goal' to auto-propose via the codebase graph."
                        .to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "repo_path": { "type": "string", "description": "Optional repository root path." },
                            "goal": { "type": "string", "description": "Optional plain-English goal to auto-propose steps when 'steps' is omitted." },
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
                        }
                    }),
                },
                ToolDefinition {
                    name: "get_surgical_context".to_string(),
                    description: "Compiles a surgical context packet (including step goal, human review feedback, rules, and neighborhood signatures) and records compression telemetry."
                        .to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "repo_path": { "type": "string", "description": "Optional repository root path." },
                            "step_id": { "type": "string", "description": "Plan step ID to compile context for." },
                            "target_file": { "type": "string", "description": "Target file path for ad-hoc context." },
                            "format": { "type": "string", "enum": ["markdown", "claude_xml", "cursor", "json"] },
                            "budget": { "type": "integer", "description": "Optional token budget override." },
                            "include_target_contents": { "type": "boolean", "description": "Optionally include full source of small allowed target files." }
                        }
                    }),
                },
                ToolDefinition {
                    name: "validate_diff".to_string(),
                    description: "Evaluates either a proposed unified diff ('diff_text') OR your live workspace/worktree edits (when 'diff_text' is omitted) against vision lock, step boundaries, and AST rules."
                        .to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "repo_path": { "type": "string", "description": "Optional repository root path." },
                            "diff_text": { "type": "string", "description": "Optional unified diff text. Omit to validate live git diff HEAD + untracked files directly." },
                            "step_id": { "type": "string", "description": "Optional step ID for boundary scope." },
                            "allowed_files": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": "Optional allowed file globs when no step_id is supplied."
                            },
                            "strict_heuristics": { "type": "boolean" }
                        }
                    }),
                },
                ToolDefinition {
                    name: "record_step_result".to_string(),
                    description: "Independently captures git diff HEAD + untracked files, runs the full guardrail gate + verify_cmd, persists your summary, and transitions the step to gated (never merged)."
                        .to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": {
                            "repo_path": { "type": "string", "description": "Optional repository root path." },
                            "step_id": { "type": "string", "description": "Optional step ID (defaults to active step)." },
                            "summary": { "type": "string", "description": "Concise human-readable summary of changes made (persisted for UI review)." }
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
            "start_next_step" => handle_start_next_step(args, ctx),
            "get_vision" => handle_get_vision(ctx),
            "get_codebase_overview" => handle_get_codebase_overview(args, ctx),
            "get_blast_radius" => handle_get_blast_radius(args, ctx),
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

fn non_empty_str<'a>(obj: &'a Value, key: &str) -> Option<&'a str> {
    obj.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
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

fn parse_execution_mode(args: &Value) -> Result<ExecutionMode> {
    match non_empty_str(args, "mode") {
        None => Ok(ExecutionMode::Direct),
        Some(raw) => raw
            .parse::<ExecutionMode>()
            .map_err(|e| McpError::Protocol(e.to_string())),
    }
}

fn parse_format_arg(args: &Value) -> Result<PacketFormat> {
    non_empty_str(args, "format")
        .unwrap_or("markdown")
        .parse::<PacketFormat>()
        .map_err(|e| McpError::Protocol(e.to_string()))
}

fn handle_start_next_step(args: &Value, ctx: &RepoContext) -> Result<ToolCallResult> {
    let ws = HarnessWorkspace::open(&ctx.root)?;
    let vision = ws.require_locked_clean_vision()?;
    let requested_id = non_empty_str(args, "step_id");
    let mode = parse_execution_mode(args)?;
    let format = parse_format_arg(args)?;
    let include_contents = args
        .get("include_target_contents")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let claim_out = ws.claim_or_get_active(true, requested_id, mode)?;
    let Some(step) = claim_out.active_step else {
        let draft_count = ws
            .store
            .list_steps(&ws.repo_id)?
            .iter()
            .filter(|s| s.status == StepStatus::Draft)
            .count();
        let next_action = if draft_count > 0 {
            format!(
                "There are {draft_count} draft step(s) awaiting human approval in Ultron. Ask the user to approve one in Ultron, or propose additional steps with `propose_plan`."
            )
        } else {
            "No approved step is ready. Call `get_codebase_overview` and `propose_plan` to draft scoped steps for human approval.".to_string()
        };
        return Ok(json_result(json!({
            "active_step": Value::Null,
            "claimed": false,
            "vision": vision,
            "next_action": next_action,
        })));
    };

    let packet = ws.compile_context_and_record(ctx.graph(), &vision, &step, "mcp", true)?;
    let rendered = render_packet(&packet, format);
    let diff_root = step_diff_root(&ws.repo_root, &step);
    let target_files = if include_contents {
        read_target_file_contents(
            &diff_root,
            &step.allowed_files,
            MAX_INLINE_FILE_BYTES,
            MAX_INLINE_TOTAL_BYTES,
        )
    } else {
        Default::default()
    };
    let focus_candidates: Vec<String> = packet
        .pinned_files
        .iter()
        .filter(|p| !target_files.contains_key(*p))
        .cloned()
        .collect();
    let focus_files = if include_contents && !focus_candidates.is_empty() {
        read_target_file_contents(
            &ws.repo_root,
            &focus_candidates,
            MAX_INLINE_FILE_BYTES,
            MAX_INLINE_TOTAL_BYTES,
        )
    } else {
        Default::default()
    };

    let next_action = if let Some(ref fb) = step.human_feedback {
        format!(
            "Address the human's requested changes: \"{fb}\". Edit only allowed_files inside '{}', validate with `validate_diff` (omitting `diff_text`), and re-submit with `record_step_result`.",
            diff_root.display()
        )
    } else if step.status == StepStatus::Gated {
        if step.last_gate.as_ref().is_some_and(|g| g.passed) {
            "Step is already gated and passed all checks; awaiting human acceptance in Ultron."
                .to_string()
        } else {
            "Step failed its previous guardrail gate. Review `packet.prior_remediation`, fix the issues within `allowed_files`, verify with `validate_diff`, and call `record_step_result`."
                .to_string()
        }
    } else {
        format!(
            "Implement '{}' strictly inside `allowed_files` under '{}', check with `validate_diff` (omitting `diff_text`), and finish with `record_step_result(summary=...)`.",
            step.title,
            diff_root.display()
        )
    };

    Ok(json_result(json!({
        "active_step": step,
        "claimed": claim_out.claimed,
        "working_dir": diff_root.to_string_lossy(),
        "vision": vision,
        "packet": packet,
        "rendered_context": rendered,
        "target_file_contents": target_files,
        "focus_file_contents": focus_files,
        "focus_read_only": true,
        "doc_slices": packet.doc_slices,
        "next_action": next_action,
    })))
}

fn handle_get_vision(ctx: &RepoContext) -> Result<ToolCallResult> {
    let ws = HarnessWorkspace::open(&ctx.root)?;
    let vision = ws.require_vision()?;
    Ok(json_result(serde_json::to_value(vision)?))
}

fn handle_get_codebase_overview(args: &Value, ctx: &RepoContext) -> Result<ToolCallResult> {
    let ws = HarnessWorkspace::open(&ctx.root)?;
    let vision = ws.load_vision_or_empty()?;
    let mut overview = summarize_codebase(ctx.graph(), &vision);
    if let Some(area_filter) = non_empty_str(args, "area") {
        let needle = area_filter.to_ascii_lowercase();
        overview
            .files
            .retain(|f| f.area.to_ascii_lowercase().contains(&needle));
    }
    Ok(json_result(serde_json::to_value(overview)?))
}

fn handle_get_blast_radius(args: &Value, ctx: &RepoContext) -> Result<ToolCallResult> {
    let raw = non_empty_str(args, "target_file").ok_or_else(|| {
        McpError::Protocol("Missing required parameter 'target_file'".to_string())
    })?;
    let target = PosixPath::new(raw);
    let graph = ctx.graph();
    if !graph.files.contains_key(&target) {
        return Err(McpError::Protocol(format!(
            "File '{target}' not found in indexed codebase graph."
        )));
    }
    let blast = graph.calculate_blast_radius(&target);
    let risk = graph.evaluate_risk(&target);
    let deps = graph.immediate_dependencies(&target);
    Ok(json_result(json!({
        "target_file": target,
        "direct_callers": blast.direct_callers,
        "direct_dependencies": deps,
        "total_impacted_files": blast.total_impacted_files,
        "risk_level": risk.risk_level,
        "is_load_bearing_pillar": risk.is_load_bearing_pillar,
    })))
}

fn handle_list_steps(ctx: &RepoContext) -> Result<ToolCallResult> {
    let ws = HarnessWorkspace::open(&ctx.root)?;
    let steps = ws.store.list_steps(&ws.repo_id)?;
    Ok(json_result(json!({
        "repo_id": ws.repo_id,
        "steps": steps,
    })))
}

fn handle_get_active_step(args: &Value, ctx: &RepoContext) -> Result<ToolCallResult> {
    let ws = HarnessWorkspace::open(&ctx.root)?;
    let claim = args.get("claim").and_then(|v| v.as_bool()).unwrap_or(false);
    let requested_id = non_empty_str(args, "step_id");
    let mode = parse_execution_mode(args)?;

    let out = ws.claim_or_get_active(claim, requested_id, mode)?;
    if claim && out.active_step.is_none() {
        return Ok(json_result(json!({
            "active_step": Value::Null,
            "claimed": false,
            "message": "No approved step available to claim."
        })));
    }
    Ok(json_result(json!({
        "active_step": out.active_step,
        "claimed": out.claimed,
    })))
}

fn handle_propose_plan(args: &Value, ctx: &RepoContext) -> Result<ToolCallResult> {
    let ws = HarnessWorkspace::open(&ctx.root)?;
    let default_verify = detect_verify_command(&ws.repo_root);

    if let Some(steps_arr) = args
        .get("steps")
        .and_then(|v| v.as_array())
        .filter(|arr| !arr.is_empty())
    {
        let mut created_steps = Vec::with_capacity(steps_arr.len());
        for raw_step in steps_arr {
            let title = non_empty_str(raw_step, "title")
                .ok_or_else(|| McpError::Protocol("Each step requires a non-empty 'title'".into()))?
                .to_string();
            let intent = non_empty_str(raw_step, "intent")
                .map(String::from)
                .unwrap_or_else(|| title.clone());
            let id = non_empty_str(raw_step, "id").map(String::from);
            let verify_cmd = non_empty_str(raw_step, "verify_cmd")
                .map(String::from)
                .or_else(|| default_verify.clone());
            let token_budget = raw_step
                .get("token_budget")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize)
                .unwrap_or(0);

            let created = ws.store.create_step(
                &ws.repo_id,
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

        return Ok(json_result(json!({ "created_steps": created_steps })));
    }

    let goal = non_empty_str(args, "goal").ok_or_else(|| {
        McpError::Protocol(
            "Provide a non-empty 'steps' array or a plain-English 'goal' string".to_string(),
        )
    })?;
    let vision = ws.load_vision_or_empty()?;
    let pinned_files: Vec<String> = ws
        .store
        .list_focus_pins(&ws.repo_id)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.kind == "file")
        .map(|p| p.path)
        .collect();
    let proposals =
        propose_steps_with_focus(&ws.repo_root, ctx.graph(), &vision, goal, &pinned_files);
    let mut created_steps = Vec::with_capacity(proposals.len());
    for prop in &proposals {
        let created = ws.store.create_step(
            &ws.repo_id,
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
        created_steps.push(created);
    }

    Ok(json_result(json!({
        "created_steps": created_steps,
        "proposals": proposals,
    })))
}

fn handle_get_surgical_context(args: &Value, ctx: &RepoContext) -> Result<ToolCallResult> {
    let ws = HarnessWorkspace::open(&ctx.root)?;
    let budget_override = args
        .get("budget")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .filter(|&n| n > 0);
    let format = parse_format_arg(args)?;
    let include_contents = args
        .get("include_target_contents")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let step_id = non_empty_str(args, "step_id");
    let target_file =
        non_empty_str(args, "target_file").or_else(|| non_empty_str(args, "file_path"));

    let mut step = if let Some(id) = step_id {
        ws.get_step(id)?
    } else if let Some(target) = target_file {
        PlanStep::ad_hoc(vec![target.to_string()], budget_override.unwrap_or(0))
    } else if let Some(active) = ws.store.get_active_step(&ws.repo_id)? {
        active
    } else {
        return Err(McpError::Protocol(
            "Provide 'step_id' or 'target_file', or have an active step.".to_string(),
        ));
    };

    if let Some(budget) = budget_override {
        step.token_budget = budget;
    }

    let vision = ws.load_vision_or_empty()?;
    let packet = ws.compile_context_and_record(ctx.graph(), &vision, &step, "mcp", true)?;
    let rendered = render_packet(&packet, format);
    let mut payload = json!({
        "packet": packet,
        "rendered": rendered,
        "doc_slices": packet.doc_slices,
    });
    if include_contents {
        let diff_root = step_diff_root(&ws.repo_root, &step);
        let contents = read_target_file_contents(
            &diff_root,
            &step.allowed_files,
            MAX_INLINE_FILE_BYTES,
            MAX_INLINE_TOTAL_BYTES,
        );
        let focus_candidates: Vec<String> = packet
            .pinned_files
            .iter()
            .filter(|p| !contents.contains_key(*p))
            .cloned()
            .collect();
        let focus_contents = read_target_file_contents(
            &ws.repo_root,
            &focus_candidates,
            MAX_INLINE_FILE_BYTES,
            MAX_INLINE_TOTAL_BYTES,
        );
        payload["target_file_contents"] = json!(contents);
        payload["focus_file_contents"] = json!(focus_contents);
        payload["focus_read_only"] = json!(true);
    }

    Ok(json_result(payload))
}

fn handle_validate_diff(args: &Value, ctx: &RepoContext) -> Result<ToolCallResult> {
    let ws = HarnessWorkspace::open(&ctx.root)?;
    let vision = ws.require_vision()?;

    let step = if let Some(id) = non_empty_str(args, "step_id") {
        ws.get_step(id)?
    } else {
        let allowed = string_array_arg(args, "allowed_files");
        if !allowed.is_empty() {
            PlanStep::ad_hoc(allowed, 0)
        } else if let Some(active) = ws.store.get_active_step(&ws.repo_id)? {
            active
        } else {
            return Err(McpError::Protocol(
                "Provide 'step_id' or 'allowed_files', or have an active step.".to_string(),
            ));
        }
    };

    let diff_root = step_diff_root(&ws.repo_root, &step);
    let (diff_text, diff_already_applied) = match args.get("diff_text").and_then(|v| v.as_str()) {
        Some(raw) if !raw.trim().is_empty() => (raw.to_string(), false),
        _ => (WorktreeManager::capture_worktree_diff(&diff_root)?, true),
    };

    let cfg = HarnessConfig::load(&ws.repo_root)?;
    let strict_heuristics =
        ws.effective_strict_heuristics(args.get("strict_heuristics").and_then(|v| v.as_bool()));

    let verdict = evaluate_diff_gate(
        &diff_root,
        ctx.graph(),
        &vision,
        &step,
        &diff_text,
        &GateOptions {
            strict_heuristics,
            run_verify_cmd: false,
            verify_timeout_secs: cfg.timeout_secs,
            diff_already_applied,
        },
    )?;

    Ok(json_result(json!({
        "status": if verdict.passed { "APPROVED" } else { "REJECTED" },
        "passed": verdict.passed,
        "source": if diff_already_applied { "live_workspace" } else { "proposed_diff" },
        "touched_files": verdict.touched_files,
        "blocking_reasons": verdict.blocking_reasons,
        "warnings": verdict.warnings,
        "remediation_advice": verdict.remediation_advice,
    })))
}

fn handle_record_step_result(args: &Value, ctx: &RepoContext) -> Result<ToolCallResult> {
    let ws = HarnessWorkspace::open(&ctx.root)?;
    let step = if let Some(id) = non_empty_str(args, "step_id") {
        ws.get_step(id)?
    } else {
        ws.store.get_active_step(&ws.repo_id)?.ok_or_else(|| {
            McpError::Protocol(format!("No active step for repository '{}'", ws.repo_id))
        })?
    };

    let summary = non_empty_str(args, "summary");
    let gated = ws.gate_step(ctx.graph(), &step.id, "mcp", None, true, summary)?;
    let plain_checks = humanize_gate_verdict(&gated.verdict, &gated.step);
    let change_summary =
        summarize_diff_changes(&gated.diff_root, ctx.graph(), &gated.diff_text, true);

    Ok(json_result(json!({
        "step": gated.step,
        "verdict": gated.verdict,
        "plain_checks": plain_checks,
        "change_summary": change_summary,
        "summary": summary,
        "diff_bytes": gated.diff_text.len(),
    })))
}

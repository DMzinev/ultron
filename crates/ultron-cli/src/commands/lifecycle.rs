//! Step execution, context compilation, gating, merge, rollback, and abort CLI commands.

use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::process::Command;

use anyhow::{bail, Context, Result};
use colored::Colorize;
use ultron_core::{
    calculate_health_score, detect_cycles, scan_anti_patterns, ExecutionMode, PlanStep, StepStatus,
    TelemetryEvent,
};
use ultron_harness::{
    compile_surgical_context, evaluate_diff_gate, execute_api_runner, execute_runner,
    execute_runner_with_pid_hook, render_packet, step_diff_root, ApiRunnerConfig, GateOptions,
    HarnessConfig, HarnessWorkspace, PacketFormat, RunnerRequest, WorktreeManager,
    BUILTIN_CLI_RUNNERS,
};
use ultron_parser::build_repo_graph;

use super::{print_gate_verdict, to_relative_posix, ExitCodeError};

pub fn handle_context(
    root: &Path,
    target: &str,
    format: &str,
    budget: Option<usize>,
) -> Result<()> {
    let fmt: PacketFormat = format.parse()?;
    let ws = HarnessWorkspace::open(root)?;

    let (mut step, is_step) =
        if let Some(found) = ws.store.get_step_for_repo(&ws.repo_id, target)? {
            (found, true)
        } else {
            let rel = to_relative_posix(&ws.repo_root, Path::new(target));
            (
                PlanStep::ad_hoc(vec![rel.as_str().to_string()], budget.unwrap_or(0)),
                false,
            )
        };

    if let Some(b) = budget {
        step.token_budget = b;
    }

    let vision = ws.load_vision_or_empty()?;
    let graph = build_repo_graph(&ws.repo_root)?;
    let packet = ws.compile_context_and_record(&graph, &vision, &step, "cli", is_step)?;

    let rendered = render_packet(&packet, fmt);
    print!("{rendered}");
    match fmt {
        PacketFormat::Json => println!(),
        PacketFormat::ClaudeXml => println!(
            "<!-- Context compression: {} tokens vs {} neighborhood baseline ({:.1}% saved) -->",
            packet.packet_tokens, packet.neighborhood_baseline_tokens, packet.compression_pct
        ),
        PacketFormat::Markdown | PacketFormat::Cursor => println!(
            "\n---\n_Context compression: {} tokens vs {} neighborhood baseline ({:.1}% saved)_",
            packet.packet_tokens, packet.neighborhood_baseline_tokens, packet.compression_pct
        ),
    }

    Ok(())
}

pub fn handle_run(
    root: &Path,
    step_id: &str,
    runner_arg: Option<String>,
    auto_edit: bool,
) -> Result<()> {
    let ws = HarnessWorkspace::open(root)?;
    let vision = ws.require_locked_clean_vision()?;
    let step = ws.get_step(step_id)?;

    if !matches!(step.status, StepStatus::Approved | StepStatus::Gated) {
        bail!(
            "Step '{}' is in status '{}' and cannot be run (approve it first with 'ultron plan approve {}').",
            step.id,
            step.status.as_str(),
            step.id
        );
    }

    if let Some(active) = ws.store.get_active_step(&ws.repo_id)? {
        if active.id != step.id {
            bail!(
                "Active step '{}' is already '{}'; approve, rollback, or abort it before starting '{}'.",
                active.id,
                active.status.as_str(),
                step.id
            );
        }
    }

    let cfg = HarnessConfig::load(&ws.repo_root)?;
    let runner = runner_arg.unwrap_or_else(|| cfg.default_runner.clone());
    let graph = build_repo_graph(&ws.repo_root)?;
    let packet = compile_surgical_context(&ws.repo_root, &graph, &vision, &step)?;

    if runner == "packet" {
        let outcome = execute_runner(
            &RunnerRequest {
                runner: "packet".to_string(),
                allow_auto_edit_flag: auto_edit,
                packet: packet.clone(),
                worktree_path: ws.repo_root.clone(),
                timeout_secs: cfg.timeout_secs,
            },
            &cfg,
        )?;
        ws.store.record_telemetry(
            &ws.repo_id,
            &TelemetryEvent {
                step_id: Some(step.id.clone()),
                actor: "packet".to_string(),
                packet_tokens: packet.packet_tokens,
                neighborhood_baseline_tokens: packet.neighborhood_baseline_tokens,
                gate_passed: true,
                blocked_count: 0,
                created_at: chrono::Utc::now().to_rfc3339(),
            },
        )?;
        if let Some(rendered) = outcome.packet_only_output {
            print!("{rendered}");
        }
        println!(
            "\n---\n_Context compression: {} tokens vs {} neighborhood baseline ({:.1}% saved)_",
            packet.packet_tokens, packet.neighborhood_baseline_tokens, packet.compression_pct
        );
        return Ok(());
    }

    if runner == "api" {
        ApiRunnerConfig::from_env_and_config(&cfg)?;
    } else {
        let profile = cfg.runners.get(&runner);
        if profile.is_none() && !BUILTIN_CLI_RUNNERS.contains(&runner.as_str()) {
            bail!("Unknown runner '{runner}'");
        }
        if !(auto_edit || profile.is_some_and(|p| p.allow_auto_edit)) {
            bail!(
                "Runner '{runner}' requires explicit --auto-edit opt-in (or allow_auto_edit = true in .ultron/config.toml)."
            );
        }
    }

    let mut wt_mgr = WorktreeManager::new(ws.repo_root.clone());
    let wt = wt_mgr.spawn_step_worktree(&step.id)?;

    ws.store.start_step(
        &ws.repo_id,
        &step.id,
        ExecutionMode::Worktree,
        Some(&wt.branch),
        Some(&wt.path.to_string_lossy()),
        None,
    )?;

    let run_req = RunnerRequest {
        runner: runner.clone(),
        allow_auto_edit_flag: auto_edit,
        packet: packet.clone(),
        worktree_path: wt.path.clone(),
        timeout_secs: cfg.timeout_secs,
    };

    let exec_res: Result<()> = if runner == "api" {
        let rt = tokio::runtime::Runtime::new()
            .context("failed to initialize tokio runtime for API runner")?;
        rt.block_on(execute_api_runner(&run_req, &cfg, &graph, &vision, &step))
            .map(|api_res| {
                println!(
                    "API runner ({}) applied {} file(s) after {} attempt(s).",
                    api_res.model,
                    api_res.applied_files.len(),
                    api_res.attempts
                );
            })
            .map_err(Into::into)
    } else {
        execute_runner_with_pid_hook(&run_req, &cfg, |pid| {
            let _ = ws
                .store
                .update_step_runner_pid(&ws.repo_id, &step.id, Some(pid));
        })
        .map(|outcome| {
            if !outcome.stdout_tail.is_empty() {
                println!("{}", outcome.stdout_tail);
            }
        })
        .map_err(Into::into)
    };

    // Never leave a failed or timed-out run stranded in 'running' state.
    if let Err(err) = exec_res {
        let _ = ws.store.abort_active_step(&ws.repo_id, Some(&step.id));
        return Err(err);
    }

    let diff_text = WorktreeManager::capture_worktree_diff(&wt.path)?;
    let verdict = evaluate_diff_gate(
        &wt.path,
        &graph,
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

    ws.store.mark_step_gated(&step.id, &verdict)?;
    ws.store.record_telemetry(
        &ws.repo_id,
        &TelemetryEvent {
            step_id: Some(step.id.clone()),
            actor: runner,
            packet_tokens: packet.packet_tokens,
            neighborhood_baseline_tokens: packet.neighborhood_baseline_tokens,
            gate_passed: verdict.passed,
            blocked_count: verdict.blocking_reasons.len(),
            created_at: chrono::Utc::now().to_rfc3339(),
        },
    )?;

    print_gate_verdict(&verdict, false)?;
    if verdict.passed {
        println!(
            "Step '{}' is now {}. Run `ultron approve {}` to merge.",
            step.id,
            "gated".green().bold(),
            step.id
        );
        Ok(())
    } else {
        Err(ExitCodeError(1).into())
    }
}

fn resolve_gate_step(
    ws: &HarnessWorkspace,
    step_id: Option<&str>,
    default_allowed: Vec<String>,
) -> Result<(PlanStep, bool)> {
    if let Some(id) = step_id {
        return Ok((ws.get_step(id)?, true));
    }
    if let Some(active) = ws.store.get_active_step(&ws.repo_id)? {
        return Ok((active, true));
    }
    if let Some(approved) = ws
        .store
        .list_steps(&ws.repo_id)?
        .into_iter()
        .find(|s| s.status == StepStatus::Approved)
    {
        return Ok((approved, false));
    }
    Ok((PlanStep::ad_hoc(default_allowed, 0), false))
}

#[allow(clippy::too_many_arguments)]
pub fn handle_gate(
    root: &Path,
    staged: bool,
    step_id: Option<String>,
    diff_src: Option<String>,
    strict: bool,
    json: bool,
    min_health: f64,
    max_cycles: usize,
) -> Result<()> {
    if staged || diff_src.is_some() || step_id.is_some() {
        let ws = HarnessWorkspace::open(root)?;
        let vision = ws.require_vision()?;
        let cfg = HarnessConfig::load(&ws.repo_root)?;
        let graph = build_repo_graph(&ws.repo_root)?;
        let strict_heuristics = strict || cfg.strict_heuristics;

        let (diff_root, step, should_persist, diff_text, opts) = if staged {
            let out = Command::new("git")
                .current_dir(&ws.repo_root)
                .args(["diff", "--cached"])
                .output()
                .context("failed to execute git diff --cached")?;
            if !out.status.success() {
                bail!(
                    "git diff --cached failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            let (step, _) = resolve_gate_step(&ws, step_id.as_deref(), Vec::new())?;
            (
                ws.repo_root.clone(),
                step,
                false,
                String::from_utf8_lossy(&out.stdout).to_string(),
                GateOptions {
                    strict_heuristics,
                    run_verify_cmd: false,
                    verify_timeout_secs: cfg.timeout_secs,
                    diff_already_applied: true,
                },
            )
        } else if let Some(ref src) = diff_src {
            let diff_text = if src == "-" {
                let mut buf = String::new();
                io::stdin().read_to_string(&mut buf)?;
                buf
            } else {
                fs::read_to_string(src)?
            };
            let (step, _) = resolve_gate_step(&ws, step_id.as_deref(), vec!["**".into()])?;
            (
                ws.repo_root.clone(),
                step,
                false,
                diff_text,
                GateOptions {
                    strict_heuristics,
                    run_verify_cmd: false,
                    verify_timeout_secs: cfg.timeout_secs,
                    diff_already_applied: false,
                },
            )
        } else {
            let id = step_id.as_deref().expect("checked above");
            let step = ws.get_step(id)?;
            let diff_root = step_diff_root(&ws.repo_root, &step);
            let diff_text = WorktreeManager::capture_worktree_diff(&diff_root)?;
            let persist = matches!(step.status, StepStatus::Running | StepStatus::Gated);
            (
                diff_root,
                step,
                persist,
                diff_text,
                GateOptions {
                    strict_heuristics,
                    run_verify_cmd: true,
                    verify_timeout_secs: cfg.timeout_secs,
                    diff_already_applied: true,
                },
            )
        };

        let verdict = evaluate_diff_gate(&diff_root, &graph, &vision, &step, &diff_text, &opts)?;
        if should_persist {
            ws.store.mark_step_gated(&step.id, &verdict)?;
            ws.store.record_telemetry(
                &ws.repo_id,
                &TelemetryEvent {
                    step_id: Some(step.id),
                    actor: "cli-gate".to_string(),
                    packet_tokens: 0,
                    neighborhood_baseline_tokens: 0,
                    gate_passed: verdict.passed,
                    blocked_count: verdict.blocking_reasons.len(),
                    created_at: chrono::Utc::now().to_rfc3339(),
                },
            )?;
        }

        print_gate_verdict(&verdict, json)?;
        if verdict.passed {
            return Ok(());
        }
        return Err(ExitCodeError(1).into());
    }

    // Fallback architectural health/cycle gate
    let graph = build_repo_graph(root)?;
    let anti_patterns = scan_anti_patterns(&graph);
    let health_score = calculate_health_score(&graph, &anti_patterns);
    let cycles = detect_cycles(&graph);
    let passed = health_score >= min_health && cycles.len() <= max_cycles;

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "passed": passed,
                "health_score": health_score,
                "min_health": min_health,
                "cycles_count": cycles.len(),
                "max_cycles": max_cycles,
            }))?
        );
    } else if passed {
        println!(
            "{} (Health: {:.1}%, Cycles: {})",
            "QUALITY GATE PASSED".green().bold(),
            health_score,
            cycles.len()
        );
    } else {
        eprintln!(
            "{} (Health: {:.1}% vs {:.1}%, Cycles: {} vs max {})",
            "QUALITY GATE FAILED".red().bold(),
            health_score,
            min_health,
            cycles.len(),
            max_cycles
        );
    }

    if !passed {
        return Err(ExitCodeError(1).into());
    }
    Ok(())
}

pub fn handle_approve(root: &Path, step_id: &str, force: bool) -> Result<()> {
    let ws = HarnessWorkspace::open(root)?;
    let merged = ws.merge_step(step_id, force)?;
    println!(
        "{} {} -> {}",
        "Merged step:".green().bold(),
        merged.id,
        merged.status.as_str()
    );
    Ok(())
}

pub fn handle_rollback(root: &Path, step_id: Option<String>) -> Result<()> {
    let ws = HarnessWorkspace::open(root)?;
    let rolled = ws.rollback_step(step_id.as_deref())?;
    println!(
        "{} {} -> {}",
        "Rolled back step:".yellow().bold(),
        rolled.id,
        rolled.status.as_str()
    );
    Ok(())
}

pub fn handle_abort(root: &Path, step_id: Option<String>) -> Result<()> {
    let ws = HarnessWorkspace::open(root)?;
    let recovered = ws.abort_step(step_id.as_deref())?;
    println!(
        "{} {} -> {}",
        "Aborted step:".yellow().bold(),
        recovered.id,
        recovered.status.as_str()
    );
    Ok(())
}

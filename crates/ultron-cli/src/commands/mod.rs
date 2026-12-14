//! Modular CLI command handlers backed by `HarnessWorkspace`.

mod docs;
mod inspect;
mod lifecycle;
mod plan;
mod setup;
mod vision;

use std::path::Path;
use std::process::Command;

use anyhow::Result;
use colored::Colorize;
use ultron_core::{
    calculate_health_score, scan_anti_patterns, GateVerdict, PosixPath, RunId, StepStatus,
};
use ultron_harness::{detect_verify_command, ensure_ultron_git_exclude, HarnessWorkspace};
use ultron_parser::build_repo_graph;

pub use docs::{handle_docs_list, handle_docs_slice, handle_docs_sync};
pub use inspect::{handle_blast_radius, handle_scan};
pub use lifecycle::{
    handle_abort, handle_approve, handle_context, handle_gate, handle_rollback, handle_run,
};
pub use plan::{
    handle_plan_add, handle_plan_approve, handle_plan_feedback, handle_plan_list, handle_plan_show,
};
pub use setup::{handle_connect, handle_hook, handle_mcp, handle_ui};
pub use vision::handle_vision;

/// Sentinel error signaling that a CLI handler already printed its diagnostic and wants `main`
/// to terminate with `code` after RAII destructors run cleanly.
#[derive(Debug)]
pub struct ExitCodeError(pub i32);

impl std::fmt::Display for ExitCodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "exited with code {}", self.0)
    }
}

impl std::error::Error for ExitCodeError {}

pub fn to_relative_posix(root: &Path, target: &Path) -> PosixPath {
    let rel = target.strip_prefix(root).unwrap_or(target);
    PosixPath::from_path(rel)
}

pub(crate) fn print_gate_verdict(verdict: &GateVerdict, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(verdict)?);
        return Ok(());
    }
    if verdict.passed {
        println!("{}", "GUARDRAIL GATE PASSED".green().bold());
    } else {
        eprintln!("{}", "GUARDRAIL GATE BLOCKED".red().bold());
        for reason in &verdict.blocking_reasons {
            eprintln!("  - {}", reason.red());
        }
        if !verdict.remediation_advice.is_empty() {
            eprintln!("{}", verdict.remediation_advice);
        }
        if !verdict.verify_output_tail.trim().is_empty() {
            eprintln!("Verification output:\n{}", verdict.verify_output_tail);
        }
    }
    for warn in &verdict.warnings {
        eprintln!("  [warn] {}", warn.yellow());
    }
    Ok(())
}

#[cfg(windows)]
fn is_pid_alive(pid: u32) -> bool {
    let filter = format!("PID eq {pid}");
    let Ok(out) = Command::new("tasklist")
        .args(["/FI", &filter, "/NH", "/FO", "CSV"])
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let needle = format!(",\"{pid}\",");
    String::from_utf8_lossy(&out.stdout).contains(&needle)
}

#[cfg(not(windows))]
fn is_pid_alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

pub fn handle_init(root: &Path) -> Result<()> {
    let graph = build_repo_graph(root)?;
    let anti_patterns = scan_anti_patterns(&graph);
    let health_score = calculate_health_score(&graph, &anti_patterns);

    let ws = HarnessWorkspace::open(root)?;
    ws.store.save_graph_snapshot(
        &RunId::generate(),
        &ws.repo_id,
        &ws.repo_root.to_string_lossy(),
        health_score,
        &graph,
    )?;
    let _ = ensure_ultron_git_exclude(&ws.repo_root);

    let vp = ws.vision_path();
    let created_vision = ws.store.ensure_starter_vision(&ws.repo_id, &ws.repo_root)?;

    let verify_cmd = detect_verify_command(&ws.repo_root);
    println!("{}", "Initialized Ultron v2 Harness".green().bold());
    println!("  Repository : {}", ws.repo_root.display());
    println!(
        "  Graph      : {} files, {} edges (Health: {:.1}%)",
        graph.file_count(),
        graph.edge_count(),
        health_score
    );
    println!(
        "  Database   : {}",
        ws.repo_root.join(".ultron/harness.db").display()
    );
    println!(
        "  Vision     : {} ({})",
        vp.display(),
        if created_vision {
            "created"
        } else {
            "existing"
        }
    );
    println!(
        "  Verify Cmd : {}",
        verify_cmd.as_deref().unwrap_or("none detected")
    );
    println!("  Next step  : review .ultron/vision.md and run `ultron vision lock`");
    Ok(())
}

pub fn handle_status(root: &Path, json: bool) -> Result<()> {
    let ws = HarnessWorkspace::open(root)?;
    let vp = ws.vision_path();
    let vision = if vp.is_file() {
        Some(ws.store.sync_and_verify_vision(&ws.repo_id, &vp)?)
    } else {
        None
    };

    let steps = ws.store.list_steps(&ws.repo_id)?;
    let active_step = ws.store.get_active_step(&ws.repo_id)?;
    let telemetry = ws.store.telemetry_summary(&ws.repo_id)?;

    let dead_pid = active_step
        .as_ref()
        .filter(|s| s.status == StepStatus::Running)
        .and_then(|s| s.runner_pid)
        .filter(|&pid| !is_pid_alive(pid));

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "repo_id": ws.repo_id,
                "vision": vision,
                "active_step": active_step,
                "dead_runner_pid": dead_pid,
                "steps_count": steps.len(),
                "telemetry": telemetry,
            }))?
        );
        return Ok(());
    }

    let vision_str = match &vision {
        Some(v) if v.dirty => "dirty (tampered while locked)".red().bold().to_string(),
        Some(v) if v.locked => format!(
            "locked ({})",
            &v.content_hash[..12.min(v.content_hash.len())]
        )
        .green()
        .bold()
        .to_string(),
        Some(_) => "unlocked".yellow().bold().to_string(),
        None => "uninitialized".dimmed().to_string(),
    };
    println!("Vision    : {vision_str}");

    match &active_step {
        Some(step) => {
            println!(
                "Active    : {} [{}] ({})",
                step.id.cyan().bold(),
                step.status.as_str(),
                step.title
            );
            if let Some(ref fb) = step.human_feedback {
                println!("Feedback  : {}", fb.yellow());
            }
            if let Some(pid) = dead_pid {
                println!(
                    "{}",
                    format!(
                        "WARNING: Runner PID {pid} is no longer active. Run 'ultron abort' to recover."
                    )
                    .red()
                    .bold()
                );
            } else if step.status == StepStatus::Running {
                println!(
                    "{}",
                    "Note: Step is running. Run 'ultron abort' to recover if stuck.".yellow()
                );
            }
        }
        None => println!("Active    : none ({} total step(s))", steps.len()),
    }

    println!(
        "Telemetry : {} event(s), {} packet tokens vs {} baseline tokens ({:.1}% compression), gate {} pass / {} fail",
        telemetry.total_events,
        telemetry.total_packet_tokens,
        telemetry.total_baseline_tokens,
        telemetry.avg_compression_pct,
        telemetry.gate_pass_count,
        telemetry.gate_fail_count
    );

    Ok(())
}

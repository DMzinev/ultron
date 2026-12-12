//! Plan step CLI commands (`ultron plan add|list|show|approve|feedback`).

use std::path::Path;

use anyhow::Result;
use colored::Colorize;
use ultron_harness::{detect_verify_command, HarnessWorkspace};
use ultron_store::NewStep;

#[allow(clippy::too_many_arguments)]
pub fn handle_plan_add(
    root: &Path,
    id: Option<String>,
    title: String,
    intent: Option<String>,
    allow: Vec<String>,
    forbid: Vec<String>,
    criteria: Vec<String>,
    verify: Option<String>,
    budget: usize,
    json: bool,
) -> Result<()> {
    let ws = HarnessWorkspace::open(root)?;
    let verify_cmd = verify.or_else(|| detect_verify_command(&ws.repo_root));
    let step = ws.store.create_step(
        &ws.repo_id,
        NewStep {
            id,
            title: title.clone(),
            intent: intent.unwrap_or(title),
            allowed_files: allow,
            forbidden_files: forbid,
            acceptance_criteria: criteria,
            verify_cmd,
            token_budget: budget,
        },
    )?;

    if json {
        println!("{}", serde_json::to_string_pretty(&step)?);
        return Ok(());
    }
    println!(
        "{} {} ({})",
        "Created step:".green().bold(),
        step.id,
        step.status.as_str()
    );
    println!("  Title   : {}", step.title);
    println!("  Allowed : {}", step.allowed_files.join(", "));
    println!(
        "  Verify  : {}",
        step.verify_cmd.as_deref().unwrap_or("none")
    );
    Ok(())
}

pub fn handle_plan_list(root: &Path, json: bool) -> Result<()> {
    let ws = HarnessWorkspace::open(root)?;
    let steps = ws.store.list_steps(&ws.repo_id)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&steps)?);
        return Ok(());
    }
    if steps.is_empty() {
        println!("No plan steps recorded. Run `ultron plan add` to create one.");
        return Ok(());
    }
    for s in steps {
        println!(
            "#{:<2} {:<10} [{:<11}] {} (allow: {})",
            s.seq,
            s.id,
            s.status.as_str(),
            s.title,
            if s.allowed_files.is_empty() {
                "-".to_string()
            } else {
                s.allowed_files.join(", ")
            }
        );
    }
    Ok(())
}

pub fn handle_plan_show(root: &Path, step_id: &str, json: bool) -> Result<()> {
    let ws = HarnessWorkspace::open(root)?;
    let step = ws.get_step(step_id)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&step)?);
        return Ok(());
    }
    println!(
        "Step   : {} (#{}, {})",
        step.id,
        step.seq,
        step.status.as_str()
    );
    println!("Title  : {}", step.title);
    println!("Intent : {}", step.intent);
    println!("Mode   : {}", step.execution_mode.as_str());
    println!("Allow  : {}", step.allowed_files.join(", "));
    if !step.forbidden_files.is_empty() {
        println!("Forbid : {}", step.forbidden_files.join(", "));
    }
    println!("Verify : {}", step.verify_cmd.as_deref().unwrap_or("none"));
    if let Some(ref summary) = step.agent_summary {
        println!("Agent  : {summary}");
    }
    if let Some(ref feedback) = step.human_feedback {
        println!("Feedback: {}", feedback.yellow());
    }
    if let Some(ref gate) = step.last_gate {
        println!("Gate   : {}", if gate.passed { "PASSED" } else { "FAILED" });
        for reason in &gate.blocking_reasons {
            println!("  - {reason}");
        }
    }
    Ok(())
}

pub fn handle_plan_approve(root: &Path, step_id: &str, json: bool) -> Result<()> {
    let ws = HarnessWorkspace::open(root)?;
    let _ = ws.get_step(step_id)?;
    let updated = ws.store.approve_step_plan(step_id)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&updated)?);
        return Ok(());
    }
    println!(
        "{} {} -> {}",
        "Approved plan step:".green().bold(),
        updated.id,
        updated.status.as_str()
    );
    Ok(())
}

pub fn handle_plan_feedback(root: &Path, step_id: &str, message: &str, json: bool) -> Result<()> {
    let ws = HarnessWorkspace::open(root)?;
    let updated = ws
        .store
        .request_step_changes(&ws.repo_id, step_id, message)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&updated)?);
        return Ok(());
    }
    println!(
        "{} {} -> {} (agent will receive feedback on next MCP call)",
        "Requested changes on step:".yellow().bold(),
        updated.id,
        updated.status.as_str()
    );
    Ok(())
}

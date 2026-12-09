//! Command handlers for the Ultron v2 anti-drift harness CLI.

use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use colored::Colorize;
use ultron_core::{
    calculate_health_score, detect_cycles, scan_anti_patterns, ExecutionMode, GateVerdict,
    GraphQuery, PlanStep, PosixPath, RunId, StepStatus, StructuralRule, SystemGraph,
    TelemetryEvent, VisionDoc,
};
use ultron_harness::{
    compile_surgical_context, detect_verify_command, evaluate_diff_gate, install_pre_commit_hook,
    pre_commit_hook_status, render_packet, uninstall_pre_commit_hook, GateOptions, HarnessConfig,
    HookStatus, PacketFormat, RunnerRequest, WorktreeManager,
};
use ultron_mcp::{repo_id_for_root, McpInstaller, McpServerState};
use ultron_parser::{parse_source, scan_supported_files, CrossFileResolver};
use ultron_store::{NewStep, SqliteStore};

use crate::{RuleAction, VisionAction};

const BUILTIN_CLI_RUNNERS: &[&str] = &["claude", "codex", "aider", "gemini"];

pub fn normalize_root(path: &Path) -> PathBuf {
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

pub fn to_relative_posix(root: &Path, target: &Path) -> PosixPath {
    let rel = target.strip_prefix(root).unwrap_or(target);
    PosixPath::from_path(rel)
}

pub fn build_graph(root: &Path) -> Result<SystemGraph> {
    let mut graph = SystemGraph::new();
    for (posix_path, lang) in scan_supported_files(root) {
        let abs_path = root.join(posix_path.to_path_buf());
        if let Ok(content) = fs::read_to_string(&abs_path) {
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
    Ok(graph)
}

fn open_store(root: &Path) -> Result<(SqliteStore, String)> {
    let ultron_dir = root.join(".ultron");
    fs::create_dir_all(&ultron_dir)?;
    let store = SqliteStore::open(ultron_dir.join("harness.db"))?;
    let repo_id = repo_id_for_root(root);
    store.ensure_repository(&repo_id, &root.to_string_lossy())?;
    Ok((store, repo_id))
}

fn vision_file_path(root: &Path) -> PathBuf {
    root.join(".ultron").join("vision.md")
}

fn require_vision(root: &Path, store: &SqliteStore, repo_id: &str) -> Result<VisionDoc> {
    let vp = vision_file_path(root);
    if !vp.is_file() {
        bail!(
            "No .ultron/vision.md found in '{}'. Run 'ultron init' first.",
            root.display()
        );
    }
    Ok(store.sync_and_verify_vision(repo_id, &vp)?)
}

fn find_repo_step(store: &SqliteStore, repo_id: &str, step_id: &str) -> Result<PlanStep> {
    store
        .list_steps(repo_id)?
        .into_iter()
        .find(|s| s.id == step_id)
        .ok_or_else(|| anyhow::anyhow!("Step '{step_id}' not found in repository"))
}

fn ensure_ultron_git_exclude(root: &Path) {
    let Ok(out) = Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "--git-path", "info/exclude"])
        .output()
    else {
        return;
    };
    if !out.status.success() {
        return;
    }
    let rel = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let exclude_path = if Path::new(&rel).is_absolute() {
        PathBuf::from(rel)
    } else {
        root.join(rel)
    };
    if let Ok(content) = fs::read_to_string(&exclude_path) {
        if !content
            .lines()
            .any(|l| l.trim() == ".ultron/" || l.trim() == ".ultron")
        {
            let trimmed = content.trim_end();
            let updated = if trimmed.is_empty() {
                ".ultron/\n".to_string()
            } else {
                format!("{trimmed}\n.ultron/\n")
            };
            let _ = fs::write(&exclude_path, updated);
        }
    }
}

pub fn handle_init(root: &Path) -> Result<()> {
    let graph = build_graph(root)?;
    let anti_patterns = scan_anti_patterns(&graph);
    let health_score = calculate_health_score(&graph, &anti_patterns);

    let (store, repo_id) = open_store(root)?;
    store.save_graph_snapshot(
        &RunId::generate(),
        &repo_id,
        &root.to_string_lossy(),
        health_score,
        &graph,
    )?;
    ensure_ultron_git_exclude(root);

    let vp = vision_file_path(root);
    let created_vision = if !vp.is_file() {
        let repo_name = root
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("repository");
        let starter = VisionDoc {
            summary: format!(
                "Maintain clean architectural boundaries and verified incremental changes in {repo_name}."
            ),
            goals: vec!["Ship scoped, verified changes without breaking callers".to_string()],
            non_goals: vec!["Unplanned cross-module refactors outside step scope".to_string()],
            decisions: vec!["Enforce vision lock and diff gating before merge".to_string()],
            rules: Vec::new(),
            locked: false,
            dirty: false,
            content_hash: String::new(),
        };
        store.save_vision_atomic(&repo_id, &vp, &starter, None)?;
        true
    } else {
        let _ = store.sync_and_verify_vision(&repo_id, &vp)?;
        false
    };

    let verify_cmd = detect_verify_command(root);
    println!("{}", "Initialized Ultron v2 Harness".green().bold());
    println!("  Repository : {}", root.display());
    println!(
        "  Graph      : {} files, {} edges (Health: {:.1}%)",
        graph.file_count(),
        graph.edge_count(),
        health_score
    );
    println!(
        "  Database   : {}",
        root.join(".ultron/harness.db").display()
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

pub fn handle_vision(root: &Path, action: Option<VisionAction>) -> Result<()> {
    let (store, repo_id) = open_store(root)?;
    let vp = vision_file_path(root);

    match action.unwrap_or(VisionAction::Show { json: false }) {
        VisionAction::Show { json } => {
            let doc = require_vision(root, &store, &repo_id)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&doc)?);
                return Ok(());
            }
            let status_label = if doc.dirty {
                "DIRTY (tampered while locked)".red().bold()
            } else if doc.locked {
                "LOCKED".green().bold()
            } else {
                "UNLOCKED".yellow().bold()
            };
            println!("Vision Status : {status_label}");
            println!("Content Hash  : {}", doc.content_hash);
            println!("Summary       : {}", doc.summary);
            if !doc.rules.is_empty() {
                println!("Rules         :");
                for rule in &doc.rules {
                    println!("  - {}", format_rule(rule));
                }
            }
        }
        VisionAction::Lock => {
            if !vp.is_file() {
                bail!(
                    "No .ultron/vision.md found in '{}'. Run 'ultron init' first.",
                    root.display()
                );
            }
            let doc = store.lock_vision(&repo_id, &vp)?;
            println!(
                "{} (hash: {})",
                "Vision LOCKED".green().bold(),
                doc.content_hash
            );
        }
        VisionAction::Unlock => {
            store.unlock_vision(&repo_id)?;
            println!("{}", "Vision UNLOCKED".yellow().bold());
        }
        VisionAction::AddRule { rule } => {
            let mut doc = require_vision(root, &store, &repo_id)?;
            let new_rule = match rule {
                RuleAction::Protected { glob } => {
                    StructuralRule::ProtectedPath(PosixPath::new(glob).as_str().to_string())
                }
                RuleAction::ForbidImport { from, to } => StructuralRule::ForbidImport {
                    from: PosixPath::new(from).as_str().to_string(),
                    to: PosixPath::new(to).as_str().to_string(),
                },
                RuleAction::MaxComplexity { limit } => StructuralRule::MaxComplexity(limit),
            };
            if !doc.rules.contains(&new_rule) {
                doc.rules.push(new_rule.clone());
            }
            let expected = doc.content_hash.clone();
            let saved = store.save_vision_atomic(&repo_id, &vp, &doc, Some(&expected))?;
            println!(
                "{} {} (hash: {})",
                "Added structural rule:".green().bold(),
                format_rule(&new_rule),
                saved.content_hash
            );
        }
    }
    Ok(())
}

fn format_rule(rule: &StructuralRule) -> String {
    match rule {
        StructuralRule::ProtectedPath(p) => format!("protected: {p}"),
        StructuralRule::ForbidImport { from, to } => format!("forbid_import: {from} -> {to}"),
        StructuralRule::MaxComplexity(max) => format!("max_complexity: {max}"),
    }
}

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
    let (store, repo_id) = open_store(root)?;
    let verify_cmd = verify.or_else(|| detect_verify_command(root));
    let step = store.create_step(
        &repo_id,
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
    let (store, repo_id) = open_store(root)?;
    let steps = store.list_steps(&repo_id)?;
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
    let (store, repo_id) = open_store(root)?;
    let step = find_repo_step(&store, &repo_id, step_id)?;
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
    if let Some(ref gate) = step.last_gate {
        println!("Gate   : {}", if gate.passed { "PASSED" } else { "FAILED" });
        for reason in &gate.blocking_reasons {
            println!("  - {reason}");
        }
    }
    Ok(())
}

pub fn handle_plan_approve(root: &Path, step_id: &str, json: bool) -> Result<()> {
    let (store, repo_id) = open_store(root)?;
    let _ = find_repo_step(&store, &repo_id, step_id)?;
    let updated = store.approve_step_plan(step_id)?;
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

fn parse_packet_format(raw: &str) -> Result<PacketFormat> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "markdown" | "md" => Ok(PacketFormat::Markdown),
        "claude" | "claude_xml" | "xml" => Ok(PacketFormat::ClaudeXml),
        "cursor" => Ok(PacketFormat::Cursor),
        "json" => Ok(PacketFormat::Json),
        other => bail!("Unsupported format '{other}'. Expected markdown, claude, cursor, or json."),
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

fn load_vision_or_empty(root: &Path, store: &SqliteStore, repo_id: &str) -> Result<VisionDoc> {
    let vp = vision_file_path(root);
    if vp.is_file() {
        Ok(store.sync_and_verify_vision(repo_id, &vp)?)
    } else {
        Ok(VisionDoc {
            summary: String::new(),
            goals: Vec::new(),
            non_goals: Vec::new(),
            decisions: Vec::new(),
            rules: Vec::new(),
            locked: false,
            dirty: false,
            content_hash: String::new(),
        })
    }
}

pub fn handle_context(
    root: &Path,
    target: &str,
    format: &str,
    budget: Option<usize>,
) -> Result<()> {
    let fmt = parse_packet_format(format)?;
    let (store, repo_id) = open_store(root)?;
    let steps = store.list_steps(&repo_id)?;

    let (mut step, is_step) = if let Some(found) = steps.into_iter().find(|s| s.id == target) {
        (found, true)
    } else {
        let rel = to_relative_posix(root, Path::new(target));
        (
            ad_hoc_step(vec![rel.as_str().to_string()], budget.unwrap_or(1500)),
            false,
        )
    };

    if let Some(b) = budget {
        step.token_budget = b;
    }

    let vision = load_vision_or_empty(root, &store, &repo_id)?;
    let graph = build_graph(root)?;
    let packet = compile_surgical_context(root, &graph, &vision, &step)?;

    if is_step {
        store.record_telemetry(
            &repo_id,
            &TelemetryEvent {
                step_id: Some(step.id.clone()),
                actor: "cli".to_string(),
                packet_tokens: packet.packet_tokens,
                neighborhood_baseline_tokens: packet.neighborhood_baseline_tokens,
                gate_passed: step.last_gate.as_ref().is_none_or(|g| g.passed),
                blocked_count: 0,
                created_at: chrono::Utc::now().to_rfc3339(),
            },
        )?;
    }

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
    let (store, repo_id) = open_store(root)?;
    let vision = require_vision(root, &store, &repo_id)?;
    if !vision.locked || vision.dirty {
        bail!("Vision lock check failed: .ultron/vision.md is unlocked or dirty. Run 'ultron vision lock' first.");
    }

    let step = find_repo_step(&store, &repo_id, step_id)?;
    if !matches!(step.status, StepStatus::Approved | StepStatus::Gated) {
        bail!(
            "Step '{}' is in status '{}' and cannot be run (approve it first with 'ultron plan approve {}').",
            step.id,
            step.status.as_str(),
            step.id
        );
    }

    if let Some(active) = store.get_active_step(&repo_id)? {
        if active.id != step.id {
            bail!(
                "Active step '{}' is already '{}'; approve, rollback, or abort it before starting '{}'.",
                active.id,
                active.status.as_str(),
                step.id
            );
        }
    }

    let cfg = HarnessConfig::load(root)?;
    let runner = runner_arg.unwrap_or_else(|| cfg.default_runner.clone());
    let graph = build_graph(root)?;
    let packet = compile_surgical_context(root, &graph, &vision, &step)?;

    if runner == "packet" {
        let outcome = ultron_harness::execute_runner(
            &RunnerRequest {
                runner: "packet".to_string(),
                allow_auto_edit_flag: auto_edit,
                packet: packet.clone(),
                worktree_path: root.to_path_buf(),
                timeout_secs: cfg.timeout_secs,
            },
            &cfg,
        )?;
        store.record_telemetry(
            &repo_id,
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
        ultron_harness::ApiRunnerConfig::from_env_and_config(&cfg)?;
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

    let mut wt_mgr = WorktreeManager::new(root.to_path_buf());
    let wt = wt_mgr.spawn_step_worktree(&step.id)?;

    store.start_step(
        &repo_id,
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

    if runner == "api" {
        let rt = tokio::runtime::Runtime::new()
            .context("failed to initialize tokio runtime for API runner")?;
        let api_res = rt.block_on(ultron_harness::execute_api_runner(
            &run_req, &cfg, &graph, &vision, &step,
        ))?;
        println!(
            "API runner ({}) applied {} file(s) after {} attempt(s).",
            api_res.model,
            api_res.applied_files.len(),
            api_res.attempts
        );
    } else {
        let outcome = ultron_harness::execute_runner(&run_req, &cfg)?;
        if !outcome.stdout_tail.is_empty() {
            println!("{}", outcome.stdout_tail);
        }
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

    store.mark_step_gated(&step.id, &verdict)?;
    store.record_telemetry(
        &repo_id,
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
        std::process::exit(1);
    }
}

fn resolve_gate_step(
    store: &SqliteStore,
    repo_id: &str,
    step_id: Option<&str>,
    default_allowed: Vec<String>,
) -> Result<(PlanStep, bool)> {
    if let Some(id) = step_id {
        return Ok((find_repo_step(store, repo_id, id)?, true));
    }
    if let Some(active) = store.get_active_step(repo_id)? {
        return Ok((active, true));
    }
    if let Some(approved) = store
        .list_steps(repo_id)?
        .into_iter()
        .find(|s| s.status == StepStatus::Approved)
    {
        return Ok((approved, false));
    }
    Ok((ad_hoc_step(default_allowed, 1500), false))
}

fn print_gate_verdict(verdict: &GateVerdict, json: bool) -> Result<()> {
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
        let (store, repo_id) = open_store(root)?;
        let vision = require_vision(root, &store, &repo_id)?;
        let cfg = HarnessConfig::load(root)?;
        let graph = build_graph(root)?;
        let strict_heuristics = strict || cfg.strict_heuristics;

        let (diff_root, step, should_persist, diff_text, opts) = if staged {
            let out = Command::new("git")
                .current_dir(root)
                .args(["diff", "--cached"])
                .output()
                .context("failed to execute git diff --cached")?;
            if !out.status.success() {
                bail!(
                    "git diff --cached failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            let (step, _) = resolve_gate_step(&store, &repo_id, step_id.as_deref(), Vec::new())?;
            (
                root.to_path_buf(),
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
            let (step, _) =
                resolve_gate_step(&store, &repo_id, step_id.as_deref(), vec!["**".into()])?;
            (
                root.to_path_buf(),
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
            let step = find_repo_step(&store, &repo_id, id)?;
            let diff_root = match (step.execution_mode, step.worktree_path.as_deref()) {
                (ExecutionMode::Worktree, Some(wt)) => {
                    let p = PathBuf::from(wt);
                    if p.is_absolute() {
                        p
                    } else {
                        root.join(p)
                    }
                }
                _ => root.to_path_buf(),
            };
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
            store.mark_step_gated(&step.id, &verdict)?;
            store.record_telemetry(
                &repo_id,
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
        std::process::exit(1);
    }

    // Fallback architectural health/cycle gate
    let graph = build_graph(root)?;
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
        std::process::exit(1);
    }
    Ok(())
}

pub fn handle_approve(root: &Path, step_id: &str, force: bool) -> Result<()> {
    let (store, repo_id) = open_store(root)?;
    let vision = require_vision(root, &store, &repo_id)?;
    if (!vision.locked || vision.dirty) && !force {
        bail!("Cannot approve step while vision is unlocked or dirty (use --force to override).");
    }

    let step = find_repo_step(&store, &repo_id, step_id)?;
    if step.status != StepStatus::Gated {
        bail!(
            "Step '{}' has status '{}' (must be 'gated' before approval).",
            step.id,
            step.status.as_str()
        );
    }

    let gate_passed = step.last_gate.as_ref().is_some_and(|g| g.passed);
    if !gate_passed && !force {
        bail!(
            "Step '{}' has not passed its guardrail gate (pass --force to override).",
            step.id
        );
    }

    if step.execution_mode == ExecutionMode::Worktree {
        let mut wt_mgr = WorktreeManager::new(root.to_path_buf());
        let msg = format!("ultron({}): {}", step.id, step.title);
        wt_mgr.atomic_squash_merge(&step.id, &msg)?;
    }

    let merged = store.mark_step_merged(&step.id)?;
    println!(
        "{} {} -> {}",
        "Merged step:".green().bold(),
        merged.id,
        merged.status.as_str()
    );
    Ok(())
}

pub fn handle_rollback(root: &Path, step_id: Option<String>) -> Result<()> {
    let (store, repo_id) = open_store(root)?;
    let step = match step_id {
        Some(id) => find_repo_step(&store, &repo_id, &id)?,
        None => store
            .get_active_step(&repo_id)?
            .ok_or_else(|| anyhow::anyhow!("No active step to roll back"))?,
    };

    if !matches!(step.status, StepStatus::Running | StepStatus::Gated) {
        bail!(
            "Step '{}' has status '{}' and cannot be rolled back",
            step.id,
            step.status.as_str()
        );
    }

    if step.execution_mode == ExecutionMode::Worktree {
        let mut wt_mgr = WorktreeManager::new(root.to_path_buf());
        wt_mgr.remove_worktree(&step.id)?;
    }

    let rolled = store.mark_step_rolled_back(&step.id)?;
    println!(
        "{} {} -> {}",
        "Rolled back step:".yellow().bold(),
        rolled.id,
        rolled.status.as_str()
    );
    Ok(())
}

pub fn handle_abort(root: &Path, step_id: Option<String>) -> Result<()> {
    let (store, repo_id) = open_store(root)?;
    let step = match step_id {
        Some(id) => find_repo_step(&store, &repo_id, &id)?,
        None => store
            .get_active_step(&repo_id)?
            .ok_or_else(|| anyhow::anyhow!("No active step to abort"))?,
    };

    if step.status != StepStatus::Running {
        bail!(
            "Step '{}' has status '{}' (only 'running' steps can be aborted)",
            step.id,
            step.status.as_str()
        );
    }

    if step.execution_mode == ExecutionMode::Worktree
        || root.join(".ultron/worktrees").join(&step.id).exists()
    {
        let _ = WorktreeManager::new(root.to_path_buf()).remove_worktree(&step.id);
    }

    let recovered = store.abort_active_step(&repo_id, Some(&step.id))?;
    println!(
        "{} {} -> {}",
        "Aborted step:".yellow().bold(),
        recovered.id,
        recovered.status.as_str()
    );
    Ok(())
}

pub fn handle_hook(root: &Path, action: crate::HookAction) -> Result<()> {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ultron"));
    match action {
        crate::HookAction::Install => {
            let path = install_pre_commit_hook(root, &exe)?;
            println!(
                "{} {}",
                "Installed pre-commit hook:".green().bold(),
                path.display()
            );
        }
        crate::HookAction::Uninstall => {
            let removed = uninstall_pre_commit_hook(root)?;
            if removed {
                println!("{}", "Removed Ultron pre-commit hook.".green());
            } else {
                println!("No Ultron pre-commit hook installed.");
            }
        }
        crate::HookAction::Status => {
            let status = pre_commit_hook_status(root)?;
            let label = match status {
                HookStatus::Installed => "installed",
                HookStatus::NotInstalled => "not_installed",
                HookStatus::ForeignHook => "foreign_hook",
            };
            println!("Pre-commit hook: {label}");
        }
    }
    Ok(())
}

pub fn handle_connect(
    root: &Path,
    client: &str,
    global: bool,
    sync_instructions: bool,
) -> Result<()> {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ultron"));
    if client.eq_ignore_ascii_case("all") {
        let outcomes = McpInstaller::connect_all(root, global, &exe)?;
        for o in outcomes {
            if let Some(path) = o.path {
                println!(
                    "{} {} -> {}",
                    "Connected".green().bold(),
                    o.client,
                    path.display()
                );
            }
        }
    } else {
        let outcome = McpInstaller::connect_client(client, root, global, &exe)?;
        if let Some(path) = outcome.path {
            println!(
                "{} {} -> {}",
                "Connected".green().bold(),
                outcome.client,
                path.display()
            );
        } else {
            println!("MCP snippet for {}:\n{}", outcome.client, outcome.snippet);
        }
    }

    if sync_instructions {
        let path = McpInstaller::sync_harness_instructions(root)?;
        println!(
            "{} {}",
            "Synced harness instructions:".green().bold(),
            path.display()
        );
    }
    Ok(())
}

pub fn handle_mcp(root: &Path) -> Result<()> {
    let mut state = McpServerState::new(root.to_path_buf());
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut stdout_lock = stdout.lock();

    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(response) = ultron_mcp::handle_json_rpc_request(&line, &mut state) {
            writeln!(stdout_lock, "{response}")?;
            stdout_lock.flush()?;
        }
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

pub fn handle_status(root: &Path, json: bool) -> Result<()> {
    let (store, repo_id) = open_store(root)?;
    let vp = vision_file_path(root);
    let vision = if vp.is_file() {
        Some(store.sync_and_verify_vision(&repo_id, &vp)?)
    } else {
        None
    };

    let steps = store.list_steps(&repo_id)?;
    let active_step = store.get_active_step(&repo_id)?;
    let telemetry = store.telemetry_summary(&repo_id)?;

    let dead_pid = active_step
        .as_ref()
        .filter(|s| s.status == StepStatus::Running)
        .and_then(|s| s.runner_pid)
        .filter(|&pid| !is_pid_alive(pid));

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "repo_id": repo_id,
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

pub fn handle_scan(root: &Path, format: &str) -> Result<()> {
    let start = std::time::Instant::now();
    let graph = build_graph(root)?;
    let elapsed = start.elapsed();

    let anti_patterns = scan_anti_patterns(&graph);
    let health_score = calculate_health_score(&graph, &anti_patterns);
    let cycles = detect_cycles(&graph);

    if root.join(".ultron/harness.db").is_file() {
        let (store, repo_id) = open_store(root)?;
        let _ = store.save_graph_snapshot(
            &RunId::generate(),
            &repo_id,
            &root.to_string_lossy(),
            health_score,
            &graph,
        );
    }

    if format == "json" {
        let report = serde_json::json!({
            "repository": root.to_string_lossy(),
            "scan_duration_ms": elapsed.as_millis(),
            "files_count": graph.file_count(),
            "edges_count": graph.edge_count(),
            "health_score": health_score,
            "cycles_count": cycles.len(),
            "anti_patterns_count": anti_patterns.len(),
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    println!(
        "{} {}",
        "Repository:".bold(),
        root.display().to_string().cyan()
    );
    println!(
        "{} {:?} ({} files, {} edges)",
        "Scan Duration:".bold(),
        elapsed,
        graph.file_count(),
        graph.edge_count()
    );
    let health_colored = if health_score >= 80.0 {
        format!("{health_score:.1}% [NOMINAL]").green().bold()
    } else if health_score >= 60.0 {
        format!("{health_score:.1}% [WARNING]").yellow().bold()
    } else {
        format!("{health_score:.1}% [CRITICAL]").red().bold()
    };
    println!("{} {}", "Health Score:".bold(), health_colored);

    if cycles.is_empty() {
        println!("{}", "Zero Circular Cycles Detected (Clean DAG)".green());
    } else {
        println!("\n{}", "Circular Dependency Cycles:".red().bold());
        for (i, cycle) in cycles.iter().enumerate() {
            let cycle_str = cycle
                .iter()
                .map(|p| p.as_str())
                .collect::<Vec<_>>()
                .join(" -> ");
            println!("  {}. {}", i + 1, cycle_str.red());
        }
    }

    println!("\n{}", "Top Load-Bearing Pillars:".bold());
    let mut files_with_blast: Vec<_> = graph
        .files
        .keys()
        .map(|p| (p, graph.calculate_blast_radius(p), graph.evaluate_risk(p)))
        .collect();
    files_with_blast.sort_by_key(|a| std::cmp::Reverse(a.1.total_impacted_files));

    for (p, blast, risk) in files_with_blast.iter().take(5) {
        let pillar_mark = if risk.is_load_bearing_pillar {
            "[PILLAR]".cyan().bold()
        } else {
            "".normal()
        };
        println!(
            "  - {:<35} Impact: {:>3} files  {}",
            p.as_str(),
            blast.total_impacted_files,
            pillar_mark
        );
    }

    Ok(())
}

pub fn handle_blast_radius(root: &Path, target_file: &str) -> Result<()> {
    let graph = build_graph(root)?;
    let posix_target = to_relative_posix(root, Path::new(target_file));

    if !graph.files.contains_key(&posix_target) {
        eprintln!(
            "{}",
            format!("Error: File '{posix_target}' not found in indexed project graph.")
                .red()
                .bold()
        );
        std::process::exit(1);
    }

    let blast = graph.calculate_blast_radius(&posix_target);
    let risk = graph.evaluate_risk(&posix_target);

    println!(
        "\n{} {}",
        "Target File:".bold(),
        posix_target.as_str().cyan()
    );
    println!("{} {:?}", "Risk Level:".bold(), risk.risk_level);
    println!(
        "{} {}",
        "Is Load-Bearing Pillar:".bold(),
        risk.is_load_bearing_pillar
    );
    println!(
        "{} {}",
        "Direct Callers:".bold(),
        blast.direct_callers.len()
    );
    for caller in &blast.direct_callers {
        println!("  <- {}", caller.as_str().dimmed());
    }
    println!(
        "{} {}",
        "Total Transitive Impacted:".bold(),
        blast.total_impacted_files
    );
    Ok(())
}

pub fn handle_ui(root: &Path, port: u16, no_open: bool) -> Result<()> {
    let rt = tokio::runtime::Runtime::new()
        .context("failed to initialize tokio runtime for Control Room UI")?;
    rt.block_on(async move {
        let state = std::sync::Arc::new(
            ultron_web::WebAppState::open_repo(root.to_path_buf())
                .map_err(|e| anyhow::anyhow!("{e}"))?,
        );
        let addr = format!("127.0.0.1:{port}");
        let listener = tokio::net::TcpListener::bind(&addr)
            .await
            .with_context(|| format!("failed to bind {addr}"))?;
        let actual_addr = listener.local_addr()?;
        let url = format!("http://{actual_addr}");

        println!(
            "{} {}",
            "Ultron v2 Control Room listening at".green().bold(),
            url.cyan().underline()
        );
        println!("  Repository : {}", state.repo_root.display());
        println!("  Press Ctrl+C to stop.");

        if !no_open {
            launch_browser(&url);
        }

        ultron_web::serve_listener(listener, state)
            .await
            .context("Control Room server error")?;
        Ok(())
    })
}

fn launch_browser(url: &str) {
    #[cfg(target_os = "windows")]
    let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();
    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = Command::new("xdg-open").arg(url).spawn();
}

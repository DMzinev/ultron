//! Read-only architecture inspection CLI commands (`ultron scan`, `ultron blast-radius`).

use std::path::Path;

use anyhow::Result;
use colored::Colorize;
use ultron_core::{calculate_health_score, detect_cycles, scan_anti_patterns, GraphQuery, RunId};
use ultron_harness::HarnessWorkspace;
use ultron_parser::build_repo_graph;

use super::{to_relative_posix, ExitCodeError};

pub fn handle_scan(root: &Path, format: &str) -> Result<()> {
    let start = std::time::Instant::now();
    let graph = build_repo_graph(root)?;
    let elapsed = start.elapsed();

    let anti_patterns = scan_anti_patterns(&graph);
    let health_score = calculate_health_score(&graph, &anti_patterns);
    let cycles = detect_cycles(&graph);

    if root.join(".ultron/harness.db").is_file() {
        let ws = HarnessWorkspace::open(root)?;
        let _ = ws.store.save_graph_snapshot(
            &RunId::generate(),
            &ws.repo_id,
            &ws.repo_root.to_string_lossy(),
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
    let graph = build_repo_graph(root)?;
    let posix_target = to_relative_posix(root, Path::new(target_file));

    if !graph.files.contains_key(&posix_target) {
        eprintln!(
            "{}",
            format!("Error: File '{posix_target}' not found in indexed project graph.")
                .red()
                .bold()
        );
        return Err(ExitCodeError(1).into());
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

//! Ultron 2.0: Unified Single-Binary CLI Runner and Engine.

use anyhow::Result;
use clap::{Parser, Subcommand};
use colored::Colorize;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use ultron_core::{detect_cycles, scan_anti_patterns, GraphQuery, PosixPath, SystemGraph};
use ultron_mcp::{McpInstaller, ToolRegistry};
use ultron_parser::{parse_source, scan_supported_files, CrossFileResolver};

#[derive(Parser)]
#[command(
    name = "ultron",
    version = "2.0.0",
    author = "Ultron Team",
    about = "Ultron 2.0: Anti-Drift AI Coding Harness"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    /// Target repository path (default: current directory)
    #[arg(short, long, global = true)]
    path: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Commands {
    /// Scan repository, construct SystemGraph, and compute architectural health
    Scan {
        /// Target path to scan (defaults to current directory)
        target: Option<PathBuf>,

        /// Output format (table, json)
        #[arg(short, long, default_value = "table")]
        format: String,
    },

    /// Run native async JSON-RPC 2.0 stdio MCP server for Cursor, Windsurf, Claude
    Mcp {
        /// Auto-configure IDE client config (cursor, windsurf, vscode, claude)
        #[arg(short, long)]
        install: Option<String>,

        /// Auto-configure all detected IDE clients in workspace
        #[arg(long)]
        auto_install: bool,
    },

    /// Headless CI quality gate check
    Gate {
        /// Minimum acceptable health score (0.0 to 100.0)
        #[arg(long, default_value_t = 80.0)]
        min_health: f64,

        /// Maximum allowed circular dependency cycles
        #[arg(long, default_value_t = 0)]
        max_cycles: usize,
    },

    /// Calculate transitive blast radius and risk profile for a specific file
    BlastRadius {
        /// Target file path
        target: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let root_path = cli
        .path
        .clone()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

    let canonical_root = root_path.canonicalize().unwrap_or(root_path.clone());

    match cli.command {
        Some(Commands::Mcp {
            install,
            auto_install,
        }) => {
            // Strict Stdio Firewall: Bind all logging strictly to stderr
            tracing_subscriber::fmt().with_writer(io::stderr).init();

            handle_mcp_command(&canonical_root, install, auto_install).await?;
        }
        Some(Commands::Scan { target, format }) => {
            init_default_logging();
            let scan_root = target
                .unwrap_or_else(|| canonical_root.clone())
                .canonicalize()
                .unwrap_or(canonical_root);
            handle_scan_command(&scan_root, &format)?;
        }
        Some(Commands::Gate {
            min_health,
            max_cycles,
        }) => {
            init_default_logging();
            handle_gate_command(&canonical_root, min_health, max_cycles)?;
        }
        Some(Commands::BlastRadius { target }) => {
            init_default_logging();
            handle_blast_radius_command(&canonical_root, &target)?;
        }
        None => {
            init_default_logging();
            handle_scan_command(&canonical_root, "table")?;
        }
    }

    Ok(())
}

fn init_default_logging() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .try_init();
}

/// Convert an OS path into a normalized PosixPath relative to root.
fn to_relative_posix(root: &Path, target: &Path) -> PosixPath {
    let rel = if let Ok(stripped) = target.strip_prefix(root) {
        stripped
    } else {
        target
    };
    PosixPath::from_path(rel)
}

/// Build in-memory SystemGraph from repository files.
fn build_graph(root: &Path) -> Result<SystemGraph> {
    let mut graph = SystemGraph::new();
    let discovered = scan_supported_files(root);

    for (posix_path, lang) in discovered {
        let abs_path = root.join(posix_path.as_str());
        if let Ok(content) = std::fs::read_to_string(&abs_path) {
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

fn handle_scan_command(root: &Path, format: &str) -> Result<()> {
    let start = std::time::Instant::now();
    let graph = build_graph(root)?;
    let elapsed = start.elapsed();

    let anti_patterns = scan_anti_patterns(&graph);
    let health_score = ultron_core::calculate_health_score(&graph, &anti_patterns);
    let cycles = detect_cycles(&graph);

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
        format!("{:.1}% [NOMINAL]", health_score).green().bold()
    } else if health_score >= 60.0 {
        format!("{:.1}% [WARNING]", health_score).yellow().bold()
    } else {
        format!("{:.1}% [CRITICAL]", health_score).red().bold()
    };
    println!("{} {}", "Health Score:".bold(), health_colored);

    if !cycles.is_empty() {
        println!("\n{}", "Circular Dependency Cycles:".red().bold());
        for (i, cycle) in cycles.iter().enumerate() {
            let cycle_str = cycle
                .iter()
                .map(|p| p.as_str())
                .collect::<Vec<_>>()
                .join(" -> ");
            println!("  {}. {}", i + 1, cycle_str.red());
        }
    } else {
        println!("{}", "Zero Circular Cycles Detected (Clean DAG)".green());
    }

    println!("\n{}", "Top Load-Bearing Pillars:".bold());
    let mut files_with_blast: Vec<_> = graph
        .files
        .keys()
        .map(|p| {
            let blast = graph.calculate_blast_radius(p);
            let risk = graph.evaluate_risk(p);
            (p, blast, risk)
        })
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

async fn handle_mcp_command(
    root: &Path,
    install: Option<String>,
    auto_install: bool,
) -> Result<()> {
    if let Some(client) = install {
        let path = McpInstaller::configure_client(&client, root)?;
        eprintln!(
            "{}",
            format!(
                "Successfully configured MCP client '{}' at: {}",
                client,
                path.display()
            )
            .green()
        );
        return Ok(());
    }

    if auto_install {
        let configured = McpInstaller::auto_configure_all(root);
        for (client, path) in configured {
            eprintln!(
                "{}",
                format!("Configured '{}' at: {}", client, path.display()).green()
            );
        }
        return Ok(());
    }

    // Build knowledge graph for MCP tool execution
    let graph = build_graph(root)?;
    let tools = ToolRegistry::new();

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut stdout_lock = stdout.lock();

    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }

        if let Some(response) = ultron_mcp::handle_json_rpc(&line, &tools, &graph) {
            writeln!(stdout_lock, "{}", response)?;
            stdout_lock.flush()?;
        }
    }

    Ok(())
}

fn handle_gate_command(root: &Path, min_health: f64, max_cycles: usize) -> Result<()> {
    let graph = build_graph(root)?;
    let anti_patterns = scan_anti_patterns(&graph);
    let health_score = ultron_core::calculate_health_score(&graph, &anti_patterns);
    let cycles = detect_cycles(&graph);

    let health_passed = health_score >= min_health;
    let cycles_passed = cycles.len() <= max_cycles;

    if health_passed && cycles_passed {
        println!("{}", "QUALITY GATE PASSED".green().bold());
        println!(
            "  Health: {:.1}% (min: {:.1}%) | Cycles: {} (max: {})",
            health_score,
            min_health,
            cycles.len(),
            max_cycles
        );
        std::process::exit(0);
    } else {
        eprintln!("{}", "QUALITY GATE FAILED".red().bold());
        if !health_passed {
            eprintln!(
                "  Health Score {:.1}% is below threshold {:.1}%",
                health_score, min_health
            );
        }
        if !cycles_passed {
            eprintln!(
                "  Detected {} circular cycle(s) exceeding max {}",
                cycles.len(),
                max_cycles
            );
        }
        std::process::exit(1);
    }
}

fn handle_blast_radius_command(root: &Path, target_file: &str) -> Result<()> {
    let graph = build_graph(root)?;
    let target_path = PathBuf::from(target_file);
    let posix_target = to_relative_posix(root, &target_path);

    if !graph.files.contains_key(&posix_target) {
        eprintln!(
            "{}",
            format!(
                "Error: File '{}' not found in indexed project graph.",
                posix_target
            )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_to_relative_posix_windows_and_unix() {
        let root = Path::new("C:/Users/test/repo");
        let target = Path::new("C:/Users/test/repo/src/core/engine.rs");
        let posix = to_relative_posix(root, target);
        assert_eq!(posix.as_str(), "src/core/engine.rs");
    }

    #[test]
    fn test_cli_parsing_smoke() {
        let args = vec!["ultron", "scan", "--format", "json"];
        let parsed = Cli::try_parse_from(args);
        assert!(parsed.is_ok());
    }

    #[test]
    fn test_polyglot_system_graph_cross_file_resolution() {
        use ultron_core::Language;

        let mut graph = SystemGraph::new();

        // 1. Rust file
        let rust_code = "pub fn execute() { println!(\"Run\"); }";
        let rust_ext =
            parse_source(&PosixPath::new("src/main.rs"), rust_code, Language::Rust).unwrap();
        graph.add_file(rust_ext.record);
        graph.add_symbols(PosixPath::new("src/main.rs"), rust_ext.symbols);

        // 2. Go file
        let go_code = "package worker\nfunc Process() {}";
        let go_ext = parse_source(&PosixPath::new("pkg/worker.go"), go_code, Language::Go).unwrap();
        graph.add_file(go_ext.record);
        graph.add_symbols(PosixPath::new("pkg/worker.go"), go_ext.symbols);

        // 3. C++ file
        let cpp_code = "#include \"worker.go\"\nvoid handle() {}";
        let cpp_ext = parse_source(
            &PosixPath::new("native/handle.cpp"),
            cpp_code,
            Language::Cpp,
        )
        .unwrap();
        graph.add_file(cpp_ext.record);
        graph.add_symbols(PosixPath::new("native/handle.cpp"), cpp_ext.symbols);
        for edge in cpp_ext.edges {
            graph.add_edge(edge);
        }

        // 4. Java file
        let java_code = "package svc;\npublic class Manager { public void start() {} }";
        let java_ext = parse_source(
            &PosixPath::new("svc/Manager.java"),
            java_code,
            Language::Java,
        )
        .unwrap();
        graph.add_file(java_ext.record);
        graph.add_symbols(PosixPath::new("svc/Manager.java"), java_ext.symbols);

        // 5. SQL file
        let sql_code =
            "CREATE TABLE records (id INT);\nCREATE VIEW active_records AS SELECT * FROM records;";
        let sql_ext =
            parse_source(&PosixPath::new("schema/db.sql"), sql_code, Language::Sql).unwrap();
        graph.add_file(sql_ext.record);
        graph.add_symbols(PosixPath::new("schema/db.sql"), sql_ext.symbols);

        // Resolve graph
        CrossFileResolver::resolve_graph(&mut graph);

        assert_eq!(graph.files.len(), 5);
        assert!(graph
            .symbols
            .get(&PosixPath::new("pkg/worker.go"))
            .unwrap()
            .iter()
            .any(|s| s.name == "Process"));
        assert!(graph
            .symbols
            .get(&PosixPath::new("svc/Manager.java"))
            .unwrap()
            .iter()
            .any(|s| s.name == "Manager"));
        assert!(graph
            .symbols
            .get(&PosixPath::new("schema/db.sql"))
            .unwrap()
            .iter()
            .any(|s| s.name == "records"));

        // C++ file included "worker.go", resolver should have connected them
        let callers = graph.immediate_callers(&PosixPath::new("pkg/worker.go"));
        assert!(callers.contains(&PosixPath::new("native/handle.cpp")));
    }
}

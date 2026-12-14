//! Ultron 2.0: Unified Single-Binary Anti-Drift AI Coding Harness CLI.

mod commands;

use std::io;
use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

use commands::{
    handle_abort, handle_approve, handle_blast_radius, handle_connect, handle_context,
    handle_docs_list, handle_docs_slice, handle_docs_sync, handle_gate, handle_hook, handle_init,
    handle_mcp, handle_plan_add, handle_plan_approve, handle_plan_feedback, handle_plan_list,
    handle_plan_show, handle_rollback, handle_run, handle_scan, handle_status, handle_ui,
    handle_vision, ExitCodeError,
};
use ultron_core::normalize_repo_root;

#[derive(Parser)]
#[command(
    name = "ultron",
    version = env!("CARGO_PKG_VERSION"),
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
    /// Initialize .ultron/harness.db and .ultron/vision.md in the repository
    Init,

    /// Inspect, lock, unlock, or add structural rules to .ultron/vision.md
    Vision {
        #[command(subcommand)]
        action: Option<VisionAction>,
    },

    /// Create, list, inspect, or approve sequential plan steps
    Plan {
        #[command(subcommand)]
        action: PlanAction,
    },

    /// Compile a token-budgeted surgical context packet for a step or file
    Context {
        /// Plan step ID (e.g. step-1) or file path
        target: String,

        /// Output format (markdown, claude, cursor, json)
        #[arg(short, long, default_value = "markdown")]
        format: String,

        /// Token budget override
        #[arg(short, long)]
        budget: Option<usize>,
    },

    /// Execute a step via offline packet renderer, pre-write gated API runner, or opt-in external CLI runner
    Run {
        /// Approved step ID (e.g. step-1)
        step_id: String,

        /// Runner name (packet, api, claude, codex, aider, gemini, or custom profile)
        #[arg(long)]
        runner: Option<String>,

        /// Opt in to allowing external CLI runner to modify files inside step worktree
        #[arg(long)]
        auto_edit: bool,
    },

    /// Evaluate guardrail gate against staged changes, step worktree, unified diff, or repo health
    Gate {
        /// Evaluate staged git changes (`git diff --cached`)
        #[arg(long)]
        staged: bool,

        /// Evaluate worktree/direct diff + verify_cmd for a specific step ID
        #[arg(long)]
        step: Option<String>,

        /// Evaluate a unified diff from file path or '-' for stdin
        #[arg(long)]
        diff: Option<String>,

        /// Promote heuristic warnings (breaking signatures, silent catch/except) to blocking
        #[arg(long)]
        strict: bool,

        /// Output machine-readable JSON verdict
        #[arg(long)]
        json: bool,

        /// Fallback architectural gate: minimum acceptable health score
        #[arg(long, default_value_t = 80.0)]
        min_health: f64,

        /// Fallback architectural gate: maximum allowed circular cycles
        #[arg(long, default_value_t = 0)]
        max_cycles: usize,
    },

    /// Atomically squash-merge a gated step to the main branch and clean up its worktree
    Approve {
        /// Gated step ID to merge
        step_id: String,

        /// Override failed gate or vision check
        #[arg(long)]
        force: bool,
    },

    /// Roll back an active (running or gated) step and remove its worktree
    Rollback {
        /// Step ID (defaults to active step)
        step_id: Option<String>,
    },

    /// Recover a stuck 'running' step back to 'approved'
    Abort {
        /// Step ID (defaults to active running step)
        step_id: Option<String>,
    },

    /// Manage Ultron's .git/hooks/pre-commit guardrail hook
    Hook {
        #[command(subcommand)]
        action: HookAction,
    },

    /// Configure MCP client connectivity (claude-code, cursor, windsurf, vscode, codex, antigravity, grok, all)
    Connect {
        /// Target client name or 'all'
        client: String,

        /// Allow updating user-global config files (required for codex, claude-desktop, antigravity)
        #[arg(long)]
        global: bool,

        /// Also write .ultron/HARNESS_INSTRUCTIONS.md
        #[arg(long)]
        sync_instructions: bool,
    },

    /// Run native stdio JSON-RPC 2.0 MCP server
    Mcp,

    /// Launch local Control Room web UI backed by real harness state
    Ui {
        /// Port to bind on 127.0.0.1
        #[arg(long, default_value_t = 8000)]
        port: u16,

        /// Do not automatically open the browser
        #[arg(long)]
        no_open: bool,
    },

    /// Show vision lock state, active step, dead-PID warnings, and compression telemetry
    Status {
        /// Output machine-readable JSON status
        #[arg(long)]
        json: bool,
    },

    /// Scan repository, construct SystemGraph, and compute architectural health
    Scan {
        /// Target path to scan (defaults to repository root)
        target: Option<PathBuf>,

        /// Output format (table, json)
        #[arg(short, long, default_value = "table")]
        format: String,
    },

    /// Calculate transitive blast radius and risk profile for a specific file
    BlastRadius {
        /// Target file path
        target: String,
    },

    /// Convert .ultron/inbox/ files to strict Markdown and slice sections for zero-compute context
    Docs {
        #[command(subcommand)]
        action: DocsAction,
    },
}

#[derive(Subcommand)]
enum DocsAction {
    /// Convert new or modified files in .ultron/inbox/ into .ultron/docs/*.md
    Sync {
        #[arg(long)]
        json: bool,
    },
    /// List embedded Markdown documents in .ultron/docs/
    List {
        #[arg(long)]
        json: bool,
    },
    /// Extract highest-relevance Markdown sections matching a query within token budget
    Slice {
        query: String,
        #[arg(short, long, default_value_t = 1200)]
        budget: usize,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub enum VisionAction {
    /// Display vision contract and lock status
    Show {
        #[arg(long)]
        json: bool,
    },
    /// Lock current .ultron/vision.md SHA-256 hash in SQLite
    Lock,
    /// Unlock vision contract for editing
    Unlock,
    /// Append a structural rule to .ultron/vision.md and sync DB
    AddRule {
        #[command(subcommand)]
        rule: RuleAction,
    },
}

#[derive(Subcommand)]
pub enum RuleAction {
    /// Protect a file or glob pattern from edits
    Protected { glob: String },
    /// Forbid imports from matching source glob to matching target glob
    #[command(alias = "forbid_import")]
    ForbidImport { from: String, to: String },
    /// Enforce maximum cyclomatic complexity per symbol
    #[command(alias = "max_complexity")]
    MaxComplexity { limit: u32 },
}

#[derive(Subcommand)]
enum PlanAction {
    /// Create a new draft plan step
    Add {
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        title: String,
        #[arg(long)]
        intent: Option<String>,
        #[arg(long = "allow")]
        allow: Vec<String>,
        #[arg(long = "forbid")]
        forbid: Vec<String>,
        #[arg(long = "criteria")]
        criteria: Vec<String>,
        #[arg(long)]
        verify: Option<String>,
        #[arg(long, default_value_t = 0)]
        budget: usize,
        #[arg(long)]
        json: bool,
    },
    /// List all plan steps for the repository
    List {
        #[arg(long)]
        json: bool,
    },
    /// Show details for a single plan step
    Show {
        step_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Approve a draft plan step for execution
    Approve {
        step_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Send human review feedback on an active or gated step for the coding agent to address
    Feedback {
        step_id: String,
        /// Requested changes for the coding agent
        message: String,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub enum HookAction {
    /// Install .git/hooks/pre-commit calling `ultron gate --staged`
    Install,
    /// Uninstall Ultron-managed pre-commit hook
    Uninstall,
    /// Inspect pre-commit hook status
    Status,
}

fn main() -> Result<()> {
    match run_cli() {
        Ok(()) => Ok(()),
        Err(err) => {
            if let Some(exit) = err.downcast_ref::<ExitCodeError>() {
                std::process::exit(exit.0);
            }
            Err(err)
        }
    }
}

fn run_cli() -> Result<()> {
    let cli = Cli::parse();
    let raw_root = cli
        .path
        .clone()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let root = normalize_repo_root(&raw_root);

    match cli.command {
        Some(Commands::Mcp) => {
            // Strict Stdio Firewall: bind logs strictly to stderr
            tracing_subscriber::fmt().with_writer(io::stderr).init();
            handle_mcp(&root)?;
        }
        Some(cmd) => {
            init_default_logging();
            match cmd {
                Commands::Init => handle_init(&root)?,
                Commands::Vision { action } => handle_vision(&root, action)?,
                Commands::Plan { action } => match action {
                    PlanAction::Add {
                        id,
                        title,
                        intent,
                        allow,
                        forbid,
                        criteria,
                        verify,
                        budget,
                        json,
                    } => handle_plan_add(
                        &root, id, title, intent, allow, forbid, criteria, verify, budget, json,
                    )?,
                    PlanAction::List { json } => handle_plan_list(&root, json)?,
                    PlanAction::Show { step_id, json } => handle_plan_show(&root, &step_id, json)?,
                    PlanAction::Approve { step_id, json } => {
                        handle_plan_approve(&root, &step_id, json)?
                    }
                    PlanAction::Feedback {
                        step_id,
                        message,
                        json,
                    } => handle_plan_feedback(&root, &step_id, &message, json)?,
                },
                Commands::Context {
                    target,
                    format,
                    budget,
                } => handle_context(&root, &target, &format, budget)?,
                Commands::Run {
                    step_id,
                    runner,
                    auto_edit,
                } => handle_run(&root, &step_id, runner, auto_edit)?,
                Commands::Gate {
                    staged,
                    step,
                    diff,
                    strict,
                    json,
                    min_health,
                    max_cycles,
                } => handle_gate(
                    &root, staged, step, diff, strict, json, min_health, max_cycles,
                )?,
                Commands::Approve { step_id, force } => handle_approve(&root, &step_id, force)?,
                Commands::Rollback { step_id } => handle_rollback(&root, step_id)?,
                Commands::Abort { step_id } => handle_abort(&root, step_id)?,
                Commands::Hook { action } => handle_hook(&root, action)?,
                Commands::Connect {
                    client,
                    global,
                    sync_instructions,
                } => handle_connect(&root, &client, global, sync_instructions)?,
                Commands::Status { json } => handle_status(&root, json)?,
                Commands::Scan { target, format } => {
                    let scan_root = target.map(|p| normalize_repo_root(&p)).unwrap_or(root);
                    handle_scan(&scan_root, &format)?;
                }
                Commands::BlastRadius { target } => handle_blast_radius(&root, &target)?,
                Commands::Docs { action } => match action {
                    DocsAction::Sync { json } => handle_docs_sync(&root, json)?,
                    DocsAction::List { json } => handle_docs_list(&root, json)?,
                    DocsAction::Slice {
                        query,
                        budget,
                        json,
                    } => handle_docs_slice(&root, &query, budget, json)?,
                },
                Commands::Ui { port, no_open } => handle_ui(&root, port, no_open)?,
                Commands::Mcp => unreachable!(),
            }
        }
        None => {
            init_default_logging();
            handle_ui(&root, 8000, false)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use commands::to_relative_posix;
    use std::path::Path;
    use ultron_core::{Language, PosixPath, SystemGraph};
    use ultron_parser::{build_repo_graph, parse_source, CrossFileResolver};

    #[test]
    fn test_to_relative_posix_windows_and_unix() {
        let root = Path::new("C:/Users/test/repo");
        let target = Path::new("C:/Users/test/repo/src/core/engine.rs");
        let posix = to_relative_posix(root, target);
        assert_eq!(posix.as_str(), "src/core/engine.rs");
    }

    #[test]
    fn test_cli_parsing_smoke() {
        assert!(Cli::try_parse_from(["ultron"]).is_ok());
        assert!(Cli::try_parse_from(["ultron", "scan", "--format", "json"]).is_ok());
        assert!(Cli::try_parse_from(["ultron", "init"]).is_ok());
        assert!(Cli::try_parse_from(["ultron", "vision", "lock"]).is_ok());
        assert!(Cli::try_parse_from([
            "ultron",
            "plan",
            "add",
            "--title",
            "Helper",
            "--allow",
            "src/lib.rs"
        ])
        .is_ok());
        assert!(Cli::try_parse_from(["ultron", "gate", "--staged"]).is_ok());
        assert!(Cli::try_parse_from(["ultron", "abort"]).is_ok());
        assert!(Cli::try_parse_from(["ultron", "status", "--json"]).is_ok());
        assert!(Cli::try_parse_from(["ultron", "ui", "--port", "8080", "--no-open"]).is_ok());
        assert!(Cli::try_parse_from(["ultron", "docs", "sync", "--json"]).is_ok());
        assert!(Cli::try_parse_from(["ultron", "docs", "list"]).is_ok());
        assert!(
            Cli::try_parse_from(["ultron", "docs", "slice", "pricing", "--budget", "400"]).is_ok()
        );
        let _ = build_repo_graph;
    }

    #[test]
    fn test_polyglot_system_graph_cross_file_resolution() {
        let mut graph = SystemGraph::new();

        let rust_code = "pub fn execute() { println!(\"Run\"); }";
        let rust_ext =
            parse_source(&PosixPath::new("src/main.rs"), rust_code, Language::Rust).unwrap();
        graph.add_file(rust_ext.record);
        graph.add_symbols(PosixPath::new("src/main.rs"), rust_ext.symbols);

        let go_code = "package worker\nfunc Process() {}";
        let go_ext = parse_source(&PosixPath::new("pkg/worker.go"), go_code, Language::Go).unwrap();
        graph.add_file(go_ext.record);
        graph.add_symbols(PosixPath::new("pkg/worker.go"), go_ext.symbols);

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

        let java_code = "package svc;\npublic class Manager { public void start() {} }";
        let java_ext = parse_source(
            &PosixPath::new("svc/Manager.java"),
            java_code,
            Language::Java,
        )
        .unwrap();
        graph.add_file(java_ext.record);
        graph.add_symbols(PosixPath::new("svc/Manager.java"), java_ext.symbols);

        let sql_code =
            "CREATE TABLE records (id INT);\nCREATE VIEW active_records AS SELECT * FROM records;";
        let sql_ext =
            parse_source(&PosixPath::new("schema/db.sql"), sql_code, Language::Sql).unwrap();
        graph.add_file(sql_ext.record);
        graph.add_symbols(PosixPath::new("schema/db.sql"), sql_ext.symbols);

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

        let callers = graph.immediate_callers(&PosixPath::new("pkg/worker.go"));
        assert!(callers.contains(&PosixPath::new("native/handle.cpp")));
    }
}

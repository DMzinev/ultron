//! Setup, integration, MCP stdio server, and Control Room UI launcher commands.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use colored::Colorize;
use ultron_harness::{
    install_pre_commit_hook, pre_commit_hook_status, uninstall_pre_commit_hook, HookStatus,
};
use ultron_mcp::{McpInstaller, McpServerState};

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
        let paths = McpInstaller::sync_client_instructions(client, root)?;
        for path in paths {
            println!(
                "{} {}",
                "Synced agent instructions:".green().bold(),
                path.display()
            );
        }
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

pub fn handle_ui(root: &Path, port: u16, no_open: bool) -> Result<()> {
    let rt = tokio::runtime::Runtime::new()
        .context("failed to initialize tokio runtime for Control Room UI")?;
    rt.block_on(async move {
        let state = std::sync::Arc::new(
            ultron_web::WebAppState::open_repo(root.to_path_buf())
                .map_err(|e| anyhow::anyhow!("{e}"))?,
        );
        let (listener, actual_port) = ultron_web::bind_available_port(port)
            .await
            .with_context(|| format!("failed to bind any loopback port near {port}"))?;
        let url = format!("http://127.0.0.1:{actual_port}");

        if actual_port != port {
            println!("  Note       : port {port} busy; switched to {actual_port}");
        }
        println!(
            "{} {}",
            "Ultron workspace listening at".green().bold(),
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

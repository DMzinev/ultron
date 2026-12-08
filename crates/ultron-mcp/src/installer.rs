//! Multi-client auto-configuration for Cursor, Windsurf, Claude Desktop, Claude Code, and VS Code.

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{McpError, Result};

pub struct McpInstaller;

impl McpInstaller {
    pub fn configure_client(client: &str, repo_root: &Path) -> Result<PathBuf> {
        let config_path = match client.to_lowercase().as_str() {
            "cursor" => repo_root.join(".cursor").join("mcp.json"),
            "windsurf" => repo_root.join(".windsurf").join("mcp.json"),
            "vscode" => repo_root.join(".vscode").join("mcp.json"),
            "claude" | "claude-desktop" => {
                if cfg!(target_os = "windows") {
                    if let Ok(appdata) = std::env::var("APPDATA") {
                        PathBuf::from(appdata)
                            .join("Claude")
                            .join("claude_desktop_config.json")
                    } else {
                        repo_root.join(".claude").join("claude_desktop_config.json")
                    }
                } else if cfg!(target_os = "macos") {
                    if let Ok(home) = std::env::var("HOME") {
                        PathBuf::from(home)
                            .join("Library")
                            .join("Application Support")
                            .join("Claude")
                            .join("claude_desktop_config.json")
                    } else {
                        repo_root.join(".claude").join("claude_desktop_config.json")
                    }
                } else if let Ok(home) = std::env::var("HOME") {
                    PathBuf::from(home)
                        .join(".config")
                        .join("Claude")
                        .join("claude_desktop_config.json")
                } else {
                    repo_root.join(".claude").join("claude_desktop_config.json")
                }
            }
            other => {
                return Err(McpError::Protocol(format!(
                    "Unsupported IDE client: '{}'",
                    other
                )));
            }
        };

        if let Some(parent) = config_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut config: Value = if config_path.exists() {
            let content = fs::read_to_string(&config_path)?;
            serde_json::from_str(&content).unwrap_or_else(|_| json!({}))
        } else {
            json!({})
        };

        if !config.is_object() {
            config = json!({});
        }

        if config.get("mcpServers").is_none() {
            config["mcpServers"] = json!({});
        }

        let exe_path = std::env::current_exe()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| "ultron".to_string());

        config["mcpServers"]["ultron"] = json!({
            "command": exe_path,
            "args": ["mcp"]
        });

        let serialized = serde_json::to_string_pretty(&config)?;
        fs::write(&config_path, serialized)?;

        Ok(config_path)
    }

    pub fn auto_configure_all(repo_root: &Path) -> Vec<(String, PathBuf)> {
        let clients = ["cursor", "windsurf", "vscode", "claude"];
        let mut results = Vec::new();
        for client in clients {
            if let Ok(path) = Self::configure_client(client, repo_root) {
                results.push((client.to_string(), path));
            }
        }
        results
    }
}

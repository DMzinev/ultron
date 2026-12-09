//! Safe MCP client configuration installer for repo-local, global, and snippet-only targets.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::{McpError, Result};

/// Outcome of connecting an AI coding client to Ultron's MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectOutcome {
    pub client: String,
    pub path: Option<PathBuf>,
    pub snippet: String,
    pub global: bool,
    pub written: bool,
}

pub struct McpInstaller;

impl McpInstaller {
    /// Configure an MCP client for `ultron mcp`.
    ///
    /// Repo-local clients (`claude-code`, `cursor`, `windsurf`, `vscode`) write inside `repo_root`
    /// by default. Global clients (`codex`, `claude-desktop`, `antigravity`) refuse unless
    /// `global == true`. `grok` and `generic` return printable JSON snippets without disk writes.
    pub fn connect_client(
        client: &str,
        repo_root: &Path,
        global: bool,
        binary_path: &Path,
    ) -> Result<ConnectOutcome> {
        let normalized = client.trim().to_ascii_lowercase();
        let bin_str = binary_path.to_string_lossy().to_string();
        let json_snippet = serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "ultron": {
                    "command": bin_str,
                    "args": ["mcp"]
                }
            }
        }))?;

        match normalized.as_str() {
            "claude-code" | "cursor" | "windsurf" | "vscode" => {
                let path = match normalized.as_str() {
                    "claude-code" => repo_root.join(".mcp.json"),
                    "cursor" => repo_root.join(".cursor").join("mcp.json"),
                    "windsurf" => repo_root.join(".windsurf").join("mcp.json"),
                    "vscode" => repo_root.join(".vscode").join("mcp.json"),
                    _ => unreachable!(),
                };
                merge_json_mcp_config(&path, binary_path)?;
                Ok(ConnectOutcome {
                    client: normalized,
                    path: Some(path),
                    snippet: json_snippet,
                    global: false,
                    written: true,
                })
            }
            "codex" => {
                if !global {
                    return Err(McpError::Protocol(
                        "Client 'codex' writes to user-global ~/.codex/config.toml; pass --global to update it."
                            .to_string(),
                    ));
                }
                let path = resolve_home_dir()?.join(".codex").join("config.toml");
                Self::merge_toml_mcp_config(&path, binary_path)?;
                let toml_snippet = format!(
                    "[mcp_servers.ultron]\ncommand = {}\nargs = [\"mcp\"]\n",
                    toml::Value::String(bin_str)
                );
                Ok(ConnectOutcome {
                    client: "codex".to_string(),
                    path: Some(path),
                    snippet: toml_snippet,
                    global: true,
                    written: true,
                })
            }
            "claude-desktop" | "claude" => {
                if !global {
                    return Err(McpError::Protocol(
                        "Client 'claude-desktop' writes to user-global config; pass --global to update claude_desktop_config.json."
                            .to_string(),
                    ));
                }
                let path = claude_desktop_global_path()?;
                merge_json_mcp_config(&path, binary_path)?;
                Ok(ConnectOutcome {
                    client: "claude-desktop".to_string(),
                    path: Some(path),
                    snippet: json_snippet,
                    global: true,
                    written: true,
                })
            }
            "antigravity" => {
                if !global {
                    return Err(McpError::Protocol(
                        "Client 'antigravity' writes to user-global ~/.gemini/antigravity/mcp_config.json; pass --global to update it."
                            .to_string(),
                    ));
                }
                let path = resolve_home_dir()?
                    .join(".gemini")
                    .join("antigravity")
                    .join("mcp_config.json");
                merge_json_mcp_config(&path, binary_path)?;
                Ok(ConnectOutcome {
                    client: "antigravity".to_string(),
                    path: Some(path),
                    snippet: json_snippet,
                    global: true,
                    written: true,
                })
            }
            "grok" | "generic" => Ok(ConnectOutcome {
                client: normalized,
                path: None,
                snippet: json_snippet,
                global,
                written: false,
            }),
            other => Err(McpError::Protocol(format!(
                "Unsupported MCP client: '{other}'. Supported: claude-code, cursor, windsurf, vscode, codex, claude-desktop, antigravity, grok, generic."
            ))),
        }
    }

    /// Connect all repo-local clients (and global clients only when `global == true`).
    pub fn connect_all(
        repo_root: &Path,
        global: bool,
        binary_path: &Path,
    ) -> Result<Vec<ConnectOutcome>> {
        let mut clients: Vec<&str> = vec!["claude-code", "cursor", "windsurf", "vscode"];
        if global {
            clients.extend(["codex", "claude-desktop", "antigravity"]);
        }

        let mut outcomes = Vec::with_capacity(clients.len());
        for client in clients {
            outcomes.push(Self::connect_client(
                client,
                repo_root,
                global,
                binary_path,
            )?);
        }
        Ok(outcomes)
    }

    /// Merge `[mcp_servers.ultron]` into a TOML config file while preserving existing entries.
    pub fn merge_toml_mcp_config(config_path: &Path, binary_path: &Path) -> Result<()> {
        if let Some(parent) = config_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut doc = if config_path.exists() {
            let raw = fs::read_to_string(config_path)?;
            if raw.trim().is_empty() {
                toml::map::Map::new()
            } else {
                match toml::from_str::<toml::Value>(&raw)? {
                    toml::Value::Table(tbl) => tbl,
                    _ => {
                        return Err(McpError::Protocol(format!(
                            "Expected TOML table at root of {}",
                            config_path.display()
                        )));
                    }
                }
            }
        } else {
            toml::map::Map::new()
        };

        let servers_entry = doc
            .entry("mcp_servers".to_string())
            .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
        let servers_table = servers_entry.as_table_mut().ok_or_else(|| {
            McpError::Protocol(format!(
                "Expected [mcp_servers] to be a TOML table in {}",
                config_path.display()
            ))
        })?;

        let mut ultron_table = toml::map::Map::new();
        ultron_table.insert(
            "command".to_string(),
            toml::Value::String(binary_path.to_string_lossy().to_string()),
        );
        ultron_table.insert(
            "args".to_string(),
            toml::Value::Array(vec![toml::Value::String("mcp".to_string())]),
        );
        servers_table.insert("ultron".to_string(), toml::Value::Table(ultron_table));

        let serialized = toml::to_string_pretty(&toml::Value::Table(doc))?;
        fs::write(config_path, serialized)?;
        Ok(())
    }

    /// Write `.ultron/HARNESS_INSTRUCTIONS.md` guiding MCP agents through the anti-drift loop.
    pub fn sync_harness_instructions(repo_root: &Path) -> Result<PathBuf> {
        let ultron_dir = repo_root.join(".ultron");
        fs::create_dir_all(&ultron_dir)?;
        let path = ultron_dir.join("HARNESS_INSTRUCTIONS.md");
        let content = r#"# Ultron v2 Anti-Drift Harness Instructions

Follow this strict MCP workflow for every task in this repository:

1. `get_vision` — Read the locked product vision, non-goals, and structural rules before planning or editing. Never edit `.ultron/vision.md`.
2. `list_steps` / `propose_plan` — Check existing steps or propose small scoped `draft` steps. Wait for human approval (`ultron plan approve`) before claiming.
3. `get_active_step` (`claim: true`) — Claim the next approved step into `running` (`direct` mode). Fails closed if the vision is unlocked or modified.
4. `get_surgical_context` — Fetch the token-budgeted signature packet and acceptance criteria for the active step.
5. `validate_diff` — Pre-flight check candidate unified diffs in-memory against allowed/forbidden boundaries and AST rules before writing files.
6. `record_step_result` — After editing allowed files, call this so Ultron independently captures `git diff HEAD`, runs the full AST/boundary gate + `verify_cmd`, and marks the step `gated`. Human review (`ultron approve`) performs the final merge.
"#;
        fs::write(&path, content)?;
        Ok(path)
    }

    /// Compatibility wrapper used by legacy CLI entrypoint.
    pub fn configure_client(client: &str, repo_root: &Path) -> Result<PathBuf> {
        let exe = current_binary_path();
        let outcome = Self::connect_client(client, repo_root, false, &exe)?;
        outcome.path.ok_or_else(|| {
            McpError::Protocol(format!(
                "Client '{client}' only provides a snippet and does not write a config file"
            ))
        })
    }

    /// Compatibility wrapper used by legacy CLI entrypoint.
    pub fn auto_configure_all(repo_root: &Path) -> Vec<(String, PathBuf)> {
        let exe = current_binary_path();
        Self::connect_all(repo_root, false, &exe)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|o| o.path.map(|p| (o.client, p)))
            .collect()
    }
}

fn current_binary_path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ultron"))
}

fn resolve_home_dir() -> Result<PathBuf> {
    std::env::var("HOME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("USERPROFILE")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .map(PathBuf::from)
        .ok_or_else(|| {
            McpError::Protocol("Could not resolve user home directory (HOME/USERPROFILE)".into())
        })
}

fn claude_desktop_global_path() -> Result<PathBuf> {
    if cfg!(target_os = "windows") {
        let base = std::env::var("APPDATA")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                resolve_home_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
                    .join("AppData")
                    .join("Roaming")
            });
        Ok(base.join("Claude").join("claude_desktop_config.json"))
    } else if cfg!(target_os = "macos") {
        Ok(resolve_home_dir()?
            .join("Library")
            .join("Application Support")
            .join("Claude")
            .join("claude_desktop_config.json"))
    } else {
        Ok(resolve_home_dir()?
            .join(".config")
            .join("Claude")
            .join("claude_desktop_config.json"))
    }
}

fn merge_json_mcp_config(config_path: &Path, binary_path: &Path) -> Result<()> {
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut config: Value = if config_path.exists() {
        let content = fs::read_to_string(config_path)?;
        if content.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&content)?
        }
    } else {
        json!({})
    };

    if !config.is_object() {
        return Err(McpError::Protocol(format!(
            "Expected JSON object at root of {}",
            config_path.display()
        )));
    }

    if config.get("mcpServers").is_none() {
        config["mcpServers"] = json!({});
    }
    if !config["mcpServers"].is_object() {
        return Err(McpError::Protocol(format!(
            "Expected 'mcpServers' to be a JSON object in {}",
            config_path.display()
        )));
    }

    config["mcpServers"]["ultron"] = json!({
        "command": binary_path.to_string_lossy().to_string(),
        "args": ["mcp"]
    });

    let mut serialized = serde_json::to_string_pretty(&config)?;
    serialized.push('\n');
    fs::write(config_path, serialized)?;
    Ok(())
}

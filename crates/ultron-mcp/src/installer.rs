//! Safe MCP client configuration installer and auto-loaded agent instruction syncing.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ultron_core::normalize_repo_root;

use crate::error::{McpError, Result};

const ULTRON_BLOCK_START: &str = "<!-- ultron:start -->";
const ULTRON_BLOCK_END: &str = "<!-- ultron:end -->";

const HARNESS_INSTRUCTIONS_BODY: &str = "\
# Ultron Anti-Drift Harness Protocol

Use the connected `ultron` MCP server directly for all planning, scoping, and verification in this repository — never ask the user to copy-paste prompts or rules:

1. **Start work in 1 call**: Call `start_next_step` (checks locked vision, returns any active step + human review feedback or claims the next approved step, and returns surgical context + target files).
2. **Understand & plan via Ultron**: Call `get_codebase_overview`, `get_blast_radius`, and `propose_plan` to draft small scoped steps for human approval before editing.
3. **Stay strictly in scope**: Never edit `.ultron/vision.md`, protected files, or files outside the active step's `allowed_files`.
4. **Verify live edits**: Call `validate_diff` (omit `diff_text` to check your live workspace edits directly against vision rules and AST checks).
5. **Submit for review**: Call `record_step_result` with a concise `summary` so Ultron runs the full gate + test command and updates the human's Review tab automatically.";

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
    /// Return the config file path and global flag for a known MCP client.
    pub fn client_config_target(client: &str, repo_root: &Path) -> Option<(PathBuf, bool)> {
        let normalized = client.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "claude-code" => Some((repo_root.join(".mcp.json"), false)),
            "cursor" => Some((repo_root.join(".cursor").join("mcp.json"), false)),
            "windsurf" => Some((repo_root.join(".windsurf").join("mcp.json"), false)),
            "vscode" => Some((repo_root.join(".vscode").join("mcp.json"), false)),
            "codex" => resolve_home_dir()
                .ok()
                .map(|h| (h.join(".codex").join("config.toml"), true)),
            "claude-desktop" | "claude" => claude_desktop_global_path().ok().map(|p| (p, true)),
            "antigravity" => resolve_home_dir().ok().map(|h| {
                (
                    h.join(".gemini").join("config").join("mcp_config.json"),
                    true,
                )
            }),
            _ => None,
        }
    }

    /// Check structurally (JSON/TOML) whether `client` currently has an `ultron` MCP server entry.
    pub fn is_client_configured(client: &str, repo_root: &Path) -> bool {
        let Some((path, _)) = Self::client_config_target(client, repo_root) else {
            return false;
        };
        let Ok(raw) = fs::read_to_string(&path) else {
            return false;
        };
        if path.extension().and_then(|e| e.to_str()) == Some("toml") {
            toml::from_str::<toml::Value>(&raw)
                .ok()
                .and_then(|v| v.get("mcp_servers")?.get("ultron").cloned())
                .is_some()
        } else {
            serde_json::from_str::<Value>(&raw)
                .ok()
                .and_then(|v| v.get("mcpServers")?.get("ultron").cloned())
                .is_some()
        }
    }

    /// Configure an MCP client for `ultron mcp`.
    ///
    /// Repo-local clients (`claude-code`, `cursor`, `windsurf`, `vscode`) write inside `repo_root`
    /// with explicit `--path <repo_root>` so the server targets the exact repo regardless of IDE CWD.
    /// Global clients (`codex`, `claude-desktop`, `antigravity`) refuse unless `global == true`.
    /// `grok` and `generic` return printable JSON snippets without disk writes.
    pub fn connect_client(
        client: &str,
        repo_root: &Path,
        global: bool,
        binary_path: &Path,
    ) -> Result<ConnectOutcome> {
        let normalized = client.trim().to_ascii_lowercase();
        let bin_str = binary_path.to_string_lossy().to_string();
        let canonical_repo = normalize_repo_root(repo_root);
        let repo_str = canonical_repo.to_string_lossy().to_string();

        let local_args = vec!["mcp".to_string(), "--path".to_string(), repo_str];
        let global_args = vec!["mcp".to_string()];

        let local_snippet = serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "ultron": {
                    "command": bin_str,
                    "args": local_args
                }
            }
        }))?;
        let global_snippet = serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "ultron": {
                    "command": bin_str,
                    "args": global_args
                }
            }
        }))?;

        match normalized.as_str() {
            "claude-code" | "cursor" | "windsurf" | "vscode" => {
                let (path, _) = Self::client_config_target(&normalized, repo_root)
                    .expect("known repo-local client");
                Self::merge_json_mcp_config(&path, binary_path, &local_args)?;
                Ok(ConnectOutcome {
                    client: normalized,
                    path: Some(path),
                    snippet: local_snippet,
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
                let (path, _) = Self::client_config_target("codex", repo_root)
                    .ok_or_else(|| McpError::Protocol("Could not resolve Codex config path".into()))?;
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
                Self::merge_json_mcp_config(&path, binary_path, &global_args)?;
                Ok(ConnectOutcome {
                    client: "claude-desktop".to_string(),
                    path: Some(path),
                    snippet: global_snippet,
                    global: true,
                    written: true,
                })
            }
            "antigravity" => {
                if !global {
                    return Err(McpError::Protocol(
                        "Client 'antigravity' writes to user-global ~/.gemini/config/mcp_config.json; pass --global to update it."
                            .to_string(),
                    ));
                }
                let (path, _) = Self::client_config_target("antigravity", repo_root).ok_or_else(
                    || McpError::Protocol("Could not resolve Antigravity config path".into()),
                )?;
                Self::merge_json_mcp_config(&path, binary_path, &global_args)?;
                Ok(ConnectOutcome {
                    client: "antigravity".to_string(),
                    path: Some(path),
                    snippet: global_snippet,
                    global: true,
                    written: true,
                })
            }
            "grok" | "generic" => Ok(ConnectOutcome {
                client: normalized,
                path: None,
                snippet: global_snippet,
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

    /// Merge `"ultron"` into a JSON `mcpServers` config file while preserving existing entries.
    pub fn merge_json_mcp_config(
        config_path: &Path,
        binary_path: &Path,
        args: &[String],
    ) -> Result<()> {
        merge_json_mcp_config(config_path, binary_path, args)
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
        let content = format!(
            "{HARNESS_INSTRUCTIONS_BODY}\n\n## Core MCP Tools\n\
             - `start_next_step` — One-call claim + vision + surgical context + target files\n\
             - `get_vision`, `get_codebase_overview`, `get_blast_radius` — Read contract & architecture graph\n\
             - `list_steps`, `propose_plan`, `get_active_step`, `get_surgical_context` — Plan & inspect steps\n\
             - `validate_diff` — Validate live edits or proposed unified diff before finishing\n\
             - `record_step_result` — Capture diff, run full gate + tests, and submit for human review\n"
        );
        fs::write(&path, content)?;
        Ok(path)
    }

    /// Sync both `.ultron/HARNESS_INSTRUCTIONS.md` AND the real instruction/rule file that `client`
    /// auto-loads on session start (`CLAUDE.md`, `.cursor/rules/ultron.mdc`, `.windsurfrules`,
    /// `.github/copilot-instructions.md`, or `AGENTS.md`), preserving existing user content via
    /// bounded `<!-- ultron:start --> ... <!-- ultron:end -->` markers.
    pub fn sync_client_instructions(client: &str, repo_root: &Path) -> Result<Vec<PathBuf>> {
        let mut written = vec![Self::sync_harness_instructions(repo_root)?];
        let normalized = client.trim().to_ascii_lowercase();

        let targets: Vec<(PathBuf, bool)> = match normalized.as_str() {
            "claude-code" => vec![(repo_root.join("CLAUDE.md"), false)],
            "cursor" => vec![(repo_root.join(".cursor/rules/ultron.mdc"), true)],
            "windsurf" => vec![(repo_root.join(".windsurfrules"), false)],
            "vscode" => vec![(repo_root.join(".github/copilot-instructions.md"), false)],
            "all" => vec![
                (repo_root.join("CLAUDE.md"), false),
                (repo_root.join(".cursor/rules/ultron.mdc"), true),
                (repo_root.join("AGENTS.md"), false),
            ],
            _ => vec![(repo_root.join("AGENTS.md"), false)],
        };

        for (target_path, is_cursor_mdc) in targets {
            if is_cursor_mdc {
                write_cursor_rule(&target_path)?;
            } else {
                upsert_delimited_instructions(&target_path)?;
            }
            written.push(target_path);
        }

        Ok(written)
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

fn write_cursor_rule(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let content = format!(
        "---\ndescription: Ultron MCP anti-drift workflow\nalwaysApply: true\n---\n\n{HARNESS_INSTRUCTIONS_BODY}\n"
    );
    fs::write(path, content)?;
    Ok(())
}

fn upsert_delimited_instructions(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let block = format!("{ULTRON_BLOCK_START}\n{HARNESS_INSTRUCTIONS_BODY}\n{ULTRON_BLOCK_END}");

    let updated = if path.is_file() {
        let existing = fs::read_to_string(path)?;
        if let (Some(start), Some(end)) = (
            existing.find(ULTRON_BLOCK_START),
            existing.find(ULTRON_BLOCK_END),
        ) {
            if start < end {
                let after = end + ULTRON_BLOCK_END.len();
                let mut out = String::new();
                out.push_str(&existing[..start]);
                out.push_str(&block);
                out.push_str(&existing[after..]);
                out
            } else {
                format!("{}\n\n{block}\n", existing.trim_end())
            }
        } else if existing.trim().is_empty() {
            format!("{block}\n")
        } else {
            format!("{}\n\n{block}\n", existing.trim_end())
        }
    } else {
        format!("{block}\n")
    };

    fs::write(path, updated)?;
    Ok(())
}

fn current_binary_path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ultron"))
}

fn resolve_home_dir() -> Result<PathBuf> {
    #[cfg(windows)]
    let order = ["USERPROFILE", "HOME"];
    #[cfg(not(windows))]
    let order = ["HOME", "USERPROFILE"];

    order
        .iter()
        .find_map(|var| {
            std::env::var(var)
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
        })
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

fn merge_json_mcp_config(config_path: &Path, binary_path: &Path, args: &[String]) -> Result<()> {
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
        "args": args
    });

    let mut serialized = serde_json::to_string_pretty(&config)?;
    serialized.push('\n');
    fs::write(config_path, serialized)?;
    Ok(())
}

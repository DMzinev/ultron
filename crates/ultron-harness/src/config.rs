//! Harness configuration loader for `.ultron/config.toml`.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::Result;

fn default_runner_name() -> String {
    "packet".to_string()
}

fn default_timeout_secs() -> u64 {
    300
}

/// Custom or overridden external CLI runner profile from `[runners.<name>]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunnerProfile {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub allow_auto_edit: bool,
}

/// Optional `[api]` configuration section for the OpenAI-compatible HTTP API runner.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiSectionConfig {
    pub api_base: Option<String>,
    pub api_key: Option<String>,
    pub model: Option<String>,
    pub max_retries: Option<usize>,
}

/// Repository-level harness configuration loaded from `.ultron/config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HarnessConfig {
    #[serde(default = "default_runner_name")]
    pub default_runner: String,
    #[serde(default)]
    pub strict_heuristics: bool,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub runners: HashMap<String, RunnerProfile>,
    #[serde(default)]
    pub api: Option<ApiSectionConfig>,
}

impl Default for HarnessConfig {
    fn default() -> Self {
        Self {
            default_runner: default_runner_name(),
            strict_heuristics: false,
            timeout_secs: default_timeout_secs(),
            runners: HashMap::new(),
            api: None,
        }
    }
}

impl HarnessConfig {
    /// Load `.ultron/config.toml` from `repo_root`, returning defaults when absent.
    pub fn load(repo_root: &Path) -> Result<Self> {
        let path = repo_root.join(".ultron").join("config.toml");
        match std::fs::read_to_string(&path) {
            Ok(raw) => Ok(toml::from_str(&raw)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::HarnessError;

    #[test]
    fn test_config_loads_partial_and_rejects_invalid_toml() {
        let dir = std::env::temp_dir().join(format!("ultron-cfg-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".ultron")).unwrap();

        // Missing file -> defaults
        let def = HarnessConfig::load(&dir).unwrap();
        assert_eq!(def.default_runner, "packet");
        assert_eq!(def.timeout_secs, 300);

        // Partial config -> merges with defaults
        std::fs::write(
            dir.join(".ultron/config.toml"),
            "[runners.custom]\ncommand = \"echo\"\nallow_auto_edit = true\n",
        )
        .unwrap();
        let partial = HarnessConfig::load(&dir).unwrap();
        assert_eq!(partial.default_runner, "packet");
        assert!(partial.runners["custom"].allow_auto_edit);

        // Invalid TOML -> HarnessError::Toml
        std::fs::write(dir.join(".ultron/config.toml"), "not = [valid").unwrap();
        let err = HarnessConfig::load(&dir).unwrap_err();
        assert!(matches!(err, HarnessError::Toml(_)));

        let _ = std::fs::remove_dir_all(&dir);
    }
}

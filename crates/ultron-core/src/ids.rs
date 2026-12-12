//! Strongly-typed identifiers for Ultron Core.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};

/// A normalized, forward-slash relative POSIX path.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PosixPath(String);

impl PosixPath {
    pub fn new(path: impl AsRef<str>) -> Self {
        let normalized = path
            .as_ref()
            .replace('\\', "/")
            .trim_start_matches("./")
            .to_string();
        Self(normalized)
    }

    pub fn from_path(path: &Path) -> Self {
        Self::new(path.to_string_lossy().as_ref())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn to_path_buf(&self) -> PathBuf {
        PathBuf::from(&self.0)
    }

    pub fn extension(&self) -> Option<&str> {
        Path::new(&self.0).extension().and_then(|ext| ext.to_str())
    }

    pub fn file_name(&self) -> Option<&str> {
        Path::new(&self.0)
            .file_name()
            .and_then(|name| name.to_str())
    }

    pub fn parent(&self) -> Option<PosixPath> {
        Path::new(&self.0)
            .parent()
            .map(|p| PosixPath::new(p.to_string_lossy().as_ref()))
    }
}

impl fmt::Display for PosixPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<&str> for PosixPath {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}

impl From<String> for PosixPath {
    fn from(s: String) -> Self {
        Self::new(s)
    }
}

/// Unique identifier for a graph node (File or Symbol).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct NodeId(pub u32);

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "node_{}", self.0)
    }
}

/// Unique identifier for a symbol (function, class, struct, trait, interface).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SymbolId(pub String);

impl SymbolId {
    pub fn new(file: &PosixPath, name: &str) -> Self {
        Self(format!("{}::{}", file.as_str(), name))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SymbolId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Unique identifier for an analysis run.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RunId(pub String);

impl RunId {
    pub fn generate() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }
}

impl fmt::Display for RunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Canonicalize a repository root path and strip any Windows `\\?\` verbatim prefix.
pub fn normalize_repo_root(path: &Path) -> PathBuf {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_windows_verbatim(canonical)
}

/// Strip the Windows `\\?\` verbatim path prefix when present.
#[cfg(windows)]
pub fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

/// Strip the Windows `\\?\` verbatim path prefix when present (no-op on non-Windows).
#[cfg(not(windows))]
pub fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    path
}

/// Compute lowercase hex SHA-256 digest of a byte slice.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;

    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Deterministic repository ID computed from the canonical POSIX-normalized repo root path.
pub fn repo_id_for_root(repo_root: &Path) -> String {
    let canonical = normalize_repo_root(repo_root);
    let posix = canonical.to_string_lossy().replace('\\', "/");
    let trimmed = posix.trim_end_matches('/');
    let key = if cfg!(windows) {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_string()
    };
    sha256_hex(key.as_bytes())
}

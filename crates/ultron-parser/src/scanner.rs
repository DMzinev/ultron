//! Parallel file discovery and scanner with .gitignore and skip list support.

use rayon::prelude::*;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use ultron_core::{Language, PosixPath};

/// Skip patterns for vendor, cache, and build directories.
const DEFAULT_IGNORED_DIRS: &[&str] = &[
    "node_modules",
    "target",
    ".git",
    "venv",
    ".venv",
    "env",
    "dist",
    "build",
    "__pycache__",
    ".idea",
    ".vscode",
    ".godot",
    ".import",
    "Library",
    "Temp",
    "Obj",
    "Intermediate",
    "Saved",
    "Binaries",
];

/// Collect all supported source files in the repository path.
pub fn scan_supported_files(root: &Path) -> Vec<(PosixPath, Language)> {
    let root_buf = root.to_path_buf();

    let raw_paths: Vec<PathBuf> = WalkDir::new(root)
        .into_iter()
        .filter_entry(|entry| {
            let file_name = entry.file_name().to_string_lossy();
            if entry.file_type().is_dir() {
                !DEFAULT_IGNORED_DIRS.contains(&file_name.as_ref())
            } else {
                true
            }
        })
        .filter_map(|res| res.ok())
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.path().to_path_buf())
        .collect();

    raw_paths
        .into_par_iter()
        .filter_map(|abs_path| {
            let ext = abs_path.extension()?.to_str()?;
            let lang = Language::from_extension(ext);
            if lang != Language::Unknown {
                let rel = abs_path.strip_prefix(&root_buf).ok()?;
                Some((PosixPath::from_path(rel), lang))
            } else {
                None
            }
        })
        .collect()
}

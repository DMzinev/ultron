//! Parallel file discovery and scanner with .gitignore and skip list support.

use ignore::WalkBuilder;
use rayon::prelude::*;
use std::path::{Path, PathBuf};

use ultron_core::{Language, PosixPath};

/// Skip patterns for internal harness, VCS, vendor, cache, and build directories.
const DEFAULT_IGNORED_DIRS: &[&str] = &[
    ".ultron",
    ".git",
    "target",
    "node_modules",
    ".venv",
    "venv",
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

    let raw_paths: Vec<PathBuf> = WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .git_global(false)
        .require_git(false)
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            if entry.file_type().is_some_and(|ft| ft.is_dir()) {
                let name = entry.file_name().to_string_lossy();
                return !DEFAULT_IGNORED_DIRS.contains(&name.as_ref());
            }
            true
        })
        .build()
        .filter_map(|res| res.ok())
        .filter(|entry| entry.file_type().is_some_and(|ft| ft.is_file()))
        .map(|entry| entry.into_path())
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

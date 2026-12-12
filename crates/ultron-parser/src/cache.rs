//! Incremental mtime + SHA-256 cached `SystemGraph` shared by MCP and Web servers.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use ultron_core::{normalize_repo_root, sha256_hex, Language, PosixPath, SystemGraph};

use crate::{parse_source, refresh_graph_files, scan_supported_files, CrossFileResolver, Result};

#[derive(Debug, Clone)]
struct FileStamp {
    mtime: Option<SystemTime>,
    len: u64,
    sha256: String,
}

/// Cached repository `SystemGraph` with fast incremental mtime + SHA-256 refresh.
#[derive(Debug)]
pub struct GraphCache {
    root: PathBuf,
    graph: SystemGraph,
    file_stamps: HashMap<PosixPath, FileStamp>,
}

impl GraphCache {
    /// Scan `root` once, parse all supported source files, and build an initial `GraphCache`.
    pub fn load(root: PathBuf) -> Result<Self> {
        let canonical = normalize_repo_root(&root);
        let mut graph = SystemGraph::new();
        let mut file_stamps = HashMap::new();

        for (posix_path, lang) in scan_supported_files(&canonical) {
            let abs = canonical.join(posix_path.to_path_buf());
            let Ok(bytes) = fs::read(&abs) else {
                continue;
            };
            let sha256 = sha256_hex(&bytes);
            let meta = fs::metadata(&abs).ok();
            let mtime = meta.as_ref().and_then(|m| m.modified().ok());
            let len = meta.map_or(bytes.len() as u64, |m| m.len());

            if let Ok(content) = String::from_utf8(bytes) {
                if let Ok(extracted) = parse_source(&posix_path, &content, lang) {
                    graph.add_file(extracted.record);
                    graph.add_symbols(posix_path.clone(), extracted.symbols);
                    for edge in extracted.edges {
                        graph.add_edge(edge);
                    }
                    file_stamps.insert(posix_path, FileStamp { mtime, len, sha256 });
                }
            }
        }

        CrossFileResolver::resolve_graph(&mut graph);

        Ok(Self {
            root: canonical,
            graph,
            file_stamps,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn graph(&self) -> &SystemGraph {
        &self.graph
    }

    /// Re-parse only added, deleted, or content-changed files since the last load/refresh.
    pub fn refresh_if_needed(&mut self) -> Result<usize> {
        let discovered = scan_supported_files(&self.root);
        let current_set: HashSet<PosixPath> = discovered.iter().map(|(p, _)| p.clone()).collect();
        let mut changed = Vec::new();

        let deleted: Vec<PosixPath> = self
            .file_stamps
            .keys()
            .filter(|p| !current_set.contains(*p))
            .cloned()
            .collect();
        for path in deleted {
            self.file_stamps.remove(&path);
            changed.push(path);
        }

        for (posix_path, lang) in discovered {
            if lang == Language::Unknown {
                continue;
            }
            let abs = self.root.join(posix_path.to_path_buf());
            let Ok(meta) = fs::metadata(&abs) else {
                continue;
            };
            let mtime = meta.modified().ok();
            let len = meta.len();

            if let Some(prev) = self.file_stamps.get(&posix_path) {
                if prev.mtime.is_some() && prev.mtime == mtime && prev.len == len {
                    continue;
                }
            }

            let Ok(bytes) = fs::read(&abs) else {
                continue;
            };
            let sha256 = sha256_hex(&bytes);
            let content_changed = self
                .file_stamps
                .get(&posix_path)
                .is_none_or(|prev| prev.sha256 != sha256);

            self.file_stamps
                .insert(posix_path.clone(), FileStamp { mtime, len, sha256 });

            if content_changed {
                changed.push(posix_path);
            }
        }

        if !changed.is_empty() {
            return refresh_graph_files(&self.root, &mut self.graph, &changed);
        }

        Ok(0)
    }
}

//! Cross-file reference and call resolver populating living architecture edges.

use std::collections::{BTreeSet, HashMap, HashSet};

use petgraph::graph::DiGraph;
use ultron_core::{DependencyEdge, EdgeKind, PosixPath, SystemGraph};

const CANDIDATE_EXTS: &[&str] = &[
    "rs", "py", "ts", "tsx", "js", "jsx", "go", "java", "c", "cpp", "h", "hpp",
];
const INDEX_FILES: &[&str] = &[
    "mod.rs",
    "lib.rs",
    "__init__.py",
    "index.ts",
    "index.tsx",
    "index.js",
    "index.jsx",
];

fn is_package_index_file(path: &PosixPath) -> bool {
    let base = path
        .as_str()
        .split('/')
        .next_back()
        .unwrap_or(path.as_str());
    INDEX_FILES.contains(&base)
}

fn strip_extension(path: &str) -> &str {
    match path.rsplit_once('.') {
        Some((stem, ext)) if !ext.contains('/') => stem,
        _ => path,
    }
}

fn resolve_relative_posix(base_file: &PosixPath, rel: &str) -> PosixPath {
    let mut parts: Vec<String> = base_file
        .parent()
        .map(|p| {
            p.as_str()
                .split('/')
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();

    for seg in rel.replace('\\', "/").split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other.to_string()),
        }
    }
    PosixPath::new(parts.join("/"))
}

fn insert_unique(map: &mut HashMap<String, Option<PosixPath>>, key: String, path: &PosixPath) {
    match map.get_mut(&key) {
        None => {
            map.insert(key, Some(path.clone()));
        }
        Some(slot) => {
            if slot.as_ref().is_some_and(|existing| existing != path) {
                *slot = None;
            }
        }
    }
}

fn crate_src_prefix(file: &PosixPath) -> String {
    let s = file.as_str();
    if let Some(idx) = s.find("/src/") {
        return format!("{}/src", &s[..idx]);
    }
    if s.starts_with("src/") {
        return "src".to_string();
    }
    String::new()
}

fn join_prefix(prefix: &str, rest: &str) -> String {
    match (prefix.is_empty(), rest.is_empty()) {
        (true, true) => String::new(),
        (true, false) => rest.to_string(),
        (false, true) => prefix.to_string(),
        (false, false) => format!("{prefix}/{rest}"),
    }
}

struct ResolverIndex {
    sorted_files: Vec<PosixPath>,
    unambiguous_basenames: HashMap<String, Option<PosixPath>>,
    unambiguous_symbols: HashMap<String, Option<PosixPath>>,
    workspace_crates: HashMap<String, String>,
    internal_roots: BTreeSet<String>,
}

impl ResolverIndex {
    fn build(graph: &SystemGraph) -> Self {
        let mut sorted_files: Vec<PosixPath> = graph.files.keys().cloned().collect();
        sorted_files.sort();

        let mut unambiguous_basenames: HashMap<String, Option<PosixPath>> = HashMap::new();
        let mut unambiguous_symbols: HashMap<String, Option<PosixPath>> = HashMap::new();
        let mut workspace_crates: HashMap<String, String> = HashMap::new();
        let mut internal_roots: BTreeSet<String> = BTreeSet::new();

        for file_path in &sorted_files {
            let path_str = file_path.as_str();
            let basename = path_str.split('/').next_back().unwrap_or(path_str);
            let stem = strip_extension(basename);

            insert_unique(&mut unambiguous_basenames, basename.to_string(), file_path);
            insert_unique(&mut unambiguous_basenames, stem.to_string(), file_path);
            insert_unique(&mut unambiguous_basenames, path_str.to_string(), file_path);

            if let Some(first_seg) = path_str
                .contains('/')
                .then(|| path_str.split('/').next())
                .flatten()
            {
                if !first_seg.is_empty() {
                    internal_roots.insert(first_seg.to_string());
                }
            }

            if let Some(crate_dir) = path_str
                .strip_suffix("/src/lib.rs")
                .or_else(|| path_str.strip_suffix("/src/main.rs"))
            {
                let crate_name = crate_dir.split('/').next_back().unwrap_or(crate_dir);
                let ident = crate_name.replace('-', "_");
                workspace_crates.insert(ident, format!("{crate_dir}/src"));
            }
        }

        for file_path in &sorted_files {
            if let Some(syms) = graph.symbols.get(file_path) {
                for sym in syms {
                    insert_unique(&mut unambiguous_symbols, sym.name.clone(), file_path);
                    if let Some(ref qname) = sym.qualified_name {
                        insert_unique(&mut unambiguous_symbols, qname.clone(), file_path);
                    }
                }
            }
        }

        Self {
            sorted_files,
            unambiguous_basenames,
            unambiguous_symbols,
            workspace_crates,
            internal_roots,
        }
    }

    fn probe_exact_path(candidate: &str, graph: &SystemGraph) -> Option<PosixPath> {
        let trimmed = candidate.trim_matches('/');
        if trimmed.is_empty() {
            return None;
        }
        let exact = PosixPath::new(trimmed);
        if graph.files.contains_key(&exact) {
            return Some(exact);
        }
        for ext in CANDIDATE_EXTS {
            let with_ext = PosixPath::new(format!("{trimmed}.{ext}"));
            if graph.files.contains_key(&with_ext) {
                return Some(with_ext);
            }
        }
        for suffix in INDEX_FILES {
            let idx = PosixPath::new(format!("{trimmed}/{suffix}"));
            if graph.files.contains_key(&idx) {
                return Some(idx);
            }
        }
        None
    }

    fn resolve_under_rust_root(
        &self,
        root_prefix: &str,
        parts: &[&str],
        graph: &SystemGraph,
    ) -> Option<PosixPath> {
        if parts.is_empty() {
            return Self::probe_exact_path(&join_prefix(root_prefix, "lib"), graph)
                .or_else(|| Self::probe_exact_path(&join_prefix(root_prefix, "mod"), graph));
        }

        let joined = join_prefix(root_prefix, &parts.join("/"));
        if let Some(found) = Self::probe_exact_path(&joined, graph) {
            return Some(found);
        }

        // Last segment may be a symbol inside the parent module (`crate::ctx::compile_glob`).
        if parts.len() >= 2 {
            let parent_joined = join_prefix(root_prefix, &parts[..parts.len() - 1].join("/"));
            if let Some(found) = Self::probe_exact_path(&parent_joined, graph) {
                return Some(found);
            }
        }

        // Single or nested symbol re-exported/defined inside this crate's files.
        let sym_name = parts[parts.len() - 1];
        let scope_prefix = if root_prefix.is_empty() {
            String::new()
        } else {
            format!("{root_prefix}/")
        };
        for file in &self.sorted_files {
            if !scope_prefix.is_empty() && !file.as_str().starts_with(&scope_prefix) {
                continue;
            }
            if graph
                .symbols
                .get(file)
                .is_some_and(|syms| syms.iter().any(|s| s.name == sym_name))
            {
                return Some(file.clone());
            }
        }

        None
    }

    fn resolve(
        &self,
        source_file: &PosixPath,
        raw_target: &PosixPath,
        graph: &SystemGraph,
    ) -> Option<PosixPath> {
        let raw = raw_target.as_str();
        if raw.is_empty() {
            return None;
        }

        let resolved = self.resolve_inner(source_file, raw, graph)?;
        if &resolved == source_file {
            None
        } else {
            Some(resolved)
        }
    }

    fn resolve_anchored_rel(
        source_file: &PosixPath,
        raw: &str,
        graph: &SystemGraph,
    ) -> Option<PosixPath> {
        if let Some(rel_path) = raw.strip_prefix("@rel:") {
            if let Some(found) = Self::probe_exact_path(rel_path, graph) {
                return Some(found);
            }
            if let Some((parent_rel, item)) = rel_path.rsplit_once('/') {
                if let Some(parent_file) = Self::probe_exact_path(parent_rel, graph) {
                    let has_sym = graph
                        .symbols
                        .get(&parent_file)
                        .is_some_and(|syms| syms.iter().any(|s| s.name == item));
                    if !is_package_index_file(&parent_file) || has_sym {
                        return Some(parent_file);
                    }
                }
            }
            return None;
        }
        let joined = if let Some(stripped) = raw.strip_prefix('/') {
            PosixPath::new(stripped)
        } else {
            resolve_relative_posix(source_file, raw)
        };
        Self::probe_exact_path(joined.as_str(), graph)
    }

    fn resolve_rust_super(
        &self,
        source_file: &PosixPath,
        segs: &[&str],
        graph: &SystemGraph,
    ) -> Option<PosixPath> {
        let super_hops = segs.iter().take_while(|&&s| s == "super").count();
        let tail = &segs[super_hops..];
        let src_str = source_file.as_str();
        let is_mod_file = matches!(src_str, "mod.rs" | "lib.rs" | "main.rs")
            || src_str.ends_with("/mod.rs")
            || src_str.ends_with("/lib.rs")
            || src_str.ends_with("/main.rs");
        let mut dir_parts: Vec<String> = source_file
            .parent()
            .map(|p| {
                p.as_str()
                    .split('/')
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        let pop_count = if is_mod_file {
            super_hops
        } else {
            super_hops.saturating_sub(1)
        };
        for _ in 0..pop_count {
            dir_parts.pop();
        }
        let base_dir = dir_parts.join("/");
        self.resolve_under_rust_root(&base_dir, tail, graph)
    }

    fn resolve_suffix_or_parent(
        &self,
        source_file: &PosixPath,
        raw: &str,
        raw_stem: &str,
        graph: &SystemGraph,
    ) -> Option<PosixPath> {
        let suffix_matches: Vec<&PosixPath> = self
            .sorted_files
            .iter()
            .filter(|candidate| {
                let c = candidate.as_str();
                let c_stem = strip_extension(c);
                c == raw
                    || c.ends_with(&format!("/{raw}"))
                    || c_stem == raw_stem
                    || c_stem.ends_with(&format!("/{raw_stem}"))
            })
            .collect();
        if suffix_matches.len() == 1 {
            return Some(suffix_matches[0].clone());
        } else if suffix_matches.len() > 1 {
            let src_root = crate_src_prefix(source_file);
            if !src_root.is_empty() {
                let scoped: Vec<&PosixPath> = suffix_matches
                    .iter()
                    .copied()
                    .filter(|c| c.as_str().starts_with(&format!("{src_root}/")))
                    .collect();
                if scoped.len() == 1 {
                    return Some(scoped[0].clone());
                }
            }
            return None;
        }

        if let Some((parent_mod, item)) = raw_stem.rsplit_once('/') {
            let parent_file = Self::probe_exact_path(parent_mod, graph).or_else(|| {
                let matches: Vec<&PosixPath> = self
                    .sorted_files
                    .iter()
                    .filter(|candidate| {
                        let c = candidate.as_str();
                        let c_stem = strip_extension(c);
                        c == parent_mod
                            || c.ends_with(&format!("/{parent_mod}"))
                            || c_stem == parent_mod
                            || c_stem.ends_with(&format!("/{parent_mod}"))
                    })
                    .collect();
                (matches.len() == 1).then(|| matches[0].clone())
            });
            if let Some(parent_file) = parent_file {
                let has_sym = graph
                    .symbols
                    .get(&parent_file)
                    .is_some_and(|syms| syms.iter().any(|s| s.name == item));
                if !is_package_index_file(&parent_file) || has_sym {
                    return Some(parent_file);
                }
            }
        }

        None
    }

    fn resolve_inner(
        &self,
        source_file: &PosixPath,
        raw: &str,
        graph: &SystemGraph,
    ) -> Option<PosixPath> {
        let direct = PosixPath::new(raw);
        if graph.files.contains_key(&direct) {
            return Some(direct);
        }

        if raw.starts_with("@rel:")
            || raw.starts_with("./")
            || raw.starts_with("../")
            || raw.starts_with('/')
        {
            return Self::resolve_anchored_rel(source_file, raw, graph);
        }

        let segs: Vec<&str> = raw.split('/').filter(|s| !s.is_empty()).collect();
        if let Some((&first, rest)) = segs.split_first() {
            if first == "crate" {
                let crate_root = crate_src_prefix(source_file);
                return self.resolve_under_rust_root(&crate_root, rest, graph);
            }
            if first == "super" {
                return self.resolve_rust_super(source_file, &segs, graph);
            }
            if first == "self" {
                let base_dir = source_file
                    .parent()
                    .map(|p| p.as_str().to_string())
                    .unwrap_or_default();
                return self.resolve_under_rust_root(&base_dir, rest, graph);
            }
            if let Some(crate_root) = self.workspace_crates.get(first) {
                return self.resolve_under_rust_root(crate_root, rest, graph);
            }
        }

        let raw_stem = strip_extension(raw);
        if let Some(found) = self.resolve_suffix_or_parent(source_file, raw, raw_stem, graph) {
            return Some(found);
        }
        if let Some(Some(canonical)) = self.unambiguous_basenames.get(raw) {
            return Some(canonical.clone());
        }
        if let Some(Some(canonical)) = self.unambiguous_basenames.get(raw_stem) {
            return Some(canonical.clone());
        }
        if let Some(Some(canonical)) = self.unambiguous_symbols.get(raw) {
            return Some(canonical.clone());
        }

        None
    }

    fn is_likely_internal(&self, source_file: &PosixPath, raw_target: &PosixPath) -> bool {
        let raw = raw_target.as_str();
        if raw.starts_with("@rel:")
            || raw.starts_with("./")
            || raw.starts_with("../")
            || raw.starts_with('/')
        {
            return true;
        }

        let first_seg = strip_extension(raw).split('/').next().unwrap_or("");
        if first_seg.is_empty() {
            return false;
        }
        if matches!(first_seg, "crate" | "super" | "self")
            || self.workspace_crates.contains_key(first_seg)
            || self.internal_roots.contains(first_seg)
        {
            return true;
        }

        if let Some(src_root) = source_file.as_str().split('/').next() {
            if src_root == first_seg && source_file.as_str().contains('/') {
                return true;
            }
        }
        false
    }
}

/// Resolves raw imports and symbol calls into exact file-to-file edges in SystemGraph.
pub struct CrossFileResolver;

impl CrossFileResolver {
    /// Resolve one raw import/call target into an indexed project file without mutating `graph`.
    pub fn resolve_target(
        source_file: &PosixPath,
        raw_target: &PosixPath,
        graph: &SystemGraph,
    ) -> Option<PosixPath> {
        let index = ResolverIndex::build(graph);
        index.resolve(source_file, raw_target, graph)
    }

    /// Return `true` if `raw_target` structurally refers to an internal project module/path.
    pub fn is_likely_internal_import(
        source_file: &PosixPath,
        raw_target: &PosixPath,
        graph: &SystemGraph,
    ) -> bool {
        let index = ResolverIndex::build(graph);
        index.is_likely_internal(source_file, raw_target)
    }

    /// Resolve all edges in the graph, pruning unresolved external stub nodes/edges so all
    /// architectural metrics reflect true internal repository topology.
    pub fn resolve_graph(graph: &mut SystemGraph) {
        if graph.files.is_empty() {
            return;
        }

        let index = ResolverIndex::build(graph);
        let mut canonical_edges: Vec<DependencyEdge> = Vec::new();
        let mut seen: HashSet<(PosixPath, PosixPath, EdgeKind)> = HashSet::new();

        for edge_ref in graph.graph.edge_references() {
            let edge = edge_ref.weight();
            if !graph.files.contains_key(&edge.source) {
                continue;
            }

            let target = if graph.files.contains_key(&edge.target) {
                if edge.target == edge.source {
                    continue;
                }
                edge.target.clone()
            } else if let Some(resolved) = index.resolve(&edge.source, &edge.target, graph) {
                resolved
            } else {
                continue;
            };

            let key = (edge.source.clone(), target.clone(), edge.kind);
            if seen.insert(key) {
                let mut resolved_edge = DependencyEdge::new(edge.source.clone(), target, edge.kind);
                resolved_edge.weight = edge.weight;
                resolved_edge.call_count = edge.call_count;
                resolved_edge.line_number = edge.line_number;
                canonical_edges.push(resolved_edge);
            }
        }

        // Deterministic rebuild with indexed files only (eliminates external stdlib phantom nodes).
        let mut new_graph = DiGraph::new();
        let mut new_indices = HashMap::with_capacity(index.sorted_files.len());
        for file_path in &index.sorted_files {
            let idx = new_graph.add_node(file_path.clone());
            new_indices.insert(file_path.clone(), idx);
        }
        graph.graph = new_graph;
        graph.node_indices = new_indices;

        canonical_edges.sort_by(|a, b| {
            a.source
                .cmp(&b.source)
                .then_with(|| a.target.cmp(&b.target))
                .then_with(|| (a.kind as u8).cmp(&(b.kind as u8)))
        });
        for edge in canonical_edges {
            graph.add_edge(edge);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ultron_core::{EdgeKind, FileRecord, Language, SymbolKind, SymbolRecord};

    #[test]
    fn test_cross_file_resolver() {
        let mut graph = SystemGraph::new();

        let file_a = PosixPath::new("src/main.rs");
        let file_b = PosixPath::new("src/database.rs");

        graph.add_file(FileRecord::new(
            file_a.clone(),
            Language::Rust,
            100,
            "hash_a".into(),
        ));
        graph.add_file(FileRecord::new(
            file_b.clone(),
            Language::Rust,
            200,
            "hash_b".into(),
        ));

        // Add a symbol in database.rs
        graph.add_symbols(
            file_b.clone(),
            vec![SymbolRecord::new(
                file_b.clone(),
                "query_users".into(),
                SymbolKind::Function,
                10,
                20,
            )],
        );

        // Add an unresolved raw edge from main.rs pointing to "database"
        graph.add_edge(DependencyEdge::new(
            file_a.clone(),
            PosixPath::new("database"),
            EdgeKind::Imports,
        ));

        // Add an unresolved symbol call to "query_users"
        graph.add_edge(DependencyEdge::new(
            file_a.clone(),
            PosixPath::new("query_users"),
            EdgeKind::Calls,
        ));

        CrossFileResolver::resolve_graph(&mut graph);

        // Assert that main.rs now has direct edges pointing to src/database.rs
        let callers = graph.immediate_callers(&file_b);
        assert!(callers.contains(&file_a));
    }
}

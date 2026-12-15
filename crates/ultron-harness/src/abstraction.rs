//! Deterministic Goal Grounding & Code Abstraction / Indirection Analyzer (zero extra LLM calls).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use globset::GlobSet;
use serde::{Deserialize, Serialize};
use ultron_core::{
    calculate_blast_radius, detect_cycles, DependencyEdge, EdgeKind, Language, PosixPath,
    StructuralRule, SymbolKind, SymbolRecord, SystemGraph, VisionDoc,
};
use ultron_parser::{parse_source, CrossFileResolver};

use crate::context::{
    compile_glob_set, detect_verify_command, extract_positive_keywords, has_glob_meta,
    token_matches_keyword, tokenize_identifier,
};
use crate::diff::{
    apply_patch_in_memory, clear_outgoing_edges, extract_file_patch, is_file_deleted_in_diff,
    is_supported_ast_language, load_head_file_content, parse_unified_diff,
};
use crate::docs::slice_docs_for_query;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroundingLevel {
    Concrete,
    NeedsFocus,
    TooAbstract,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalGroundingReport {
    pub level: GroundingLevel,
    pub score: u8,
    pub label: String,
    pub pinned_files: Vec<String>,
    pub suggested_files: Vec<String>,
    pub matched_symbols: Vec<String>,
    pub matched_docs: Vec<String>,
    pub has_verify_cmd: bool,
    pub blast_radius_files: usize,
    pub reasons: Vec<String>,
    pub recommendation: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AbstractionLevel {
    Tight,
    Layered,
    OverAbstracted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AbstractionFinding {
    pub kind: String,
    pub file: String,
    pub symbol: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffAbstractionReport {
    pub level: AbstractionLevel,
    pub label: String,
    pub new_files_count: usize,
    pub net_lines_added: i32,
    pub single_use_abstractions: usize,
    pub passthrough_wrappers: usize,
    pub complexity_delta: i32,
    pub new_cycles: usize,
    pub findings: Vec<AbstractionFinding>,
    pub summary: String,
    pub flatten_prompt: Option<String>,
}

fn protected_glob_set(vision: &VisionDoc) -> GlobSet {
    let patterns: Vec<String> = vision
        .rules
        .iter()
        .filter_map(|r| match r {
            StructuralRule::ProtectedPath(g) => Some(g.clone()),
            _ => None,
        })
        .collect();
    compile_glob_set(&patterns).unwrap_or_else(|_| GlobSet::empty())
}

/// Evaluate deterministically whether a goal + context pin/scope is grounded in real code & checks.
pub fn evaluate_goal_grounding(
    repo_root: &Path,
    graph: &SystemGraph,
    vision: &VisionDoc,
    goal: &str,
    pinned_files: &[String],
    allowed_files: &[String],
    verify_cmd: Option<&str>,
) -> GoalGroundingReport {
    let trimmed_goal = goal.trim();
    let norm_pins: Vec<String> = pinned_files
        .iter()
        .map(|p| PosixPath::new(p.trim()).as_str().to_string())
        .filter(|p| !p.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let has_verify_cmd = verify_cmd
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some()
        || detect_verify_command(repo_root).is_some();

    if trimmed_goal.is_empty() {
        return GoalGroundingReport {
            level: GroundingLevel::TooAbstract,
            score: 0,
            label: "Too Abstract".to_string(),
            pinned_files: norm_pins,
            suggested_files: Vec::new(),
            matched_symbols: Vec::new(),
            matched_docs: Vec::new(),
            has_verify_cmd,
            blast_radius_files: 0,
            reasons: vec!["Describe a concrete bug, feature, or target file first.".to_string()],
            recommendation:
                "Use Challenge (Read-Only) or pin 1-2 relevant files before asking AI to write code."
                    .to_string(),
        };
    }

    let protected_set = protected_glob_set(vision);
    let mut has_wildcard_only = false;
    let mut has_concrete_allowed = false;
    let mut protected_overlap = false;
    let mut anchored_set: BTreeSet<PosixPath> = BTreeSet::new();

    for raw in allowed_files {
        let s = PosixPath::new(raw.trim()).as_str().to_string();
        if s.is_empty() {
            continue;
        }
        if protected_set.is_match(&s) {
            protected_overlap = true;
        }
        if has_glob_meta(&s) {
            has_wildcard_only = true;
        } else {
            let p = PosixPath::new(&s);
            if graph.files.contains_key(&p) {
                has_concrete_allowed = true;
                anchored_set.insert(p);
            }
        }
    }
    if has_concrete_allowed {
        has_wildcard_only = false;
    }

    for pin in &norm_pins {
        if !has_glob_meta(pin) {
            let p = PosixPath::new(pin);
            if graph.files.contains_key(&p) {
                anchored_set.insert(p);
            }
        }
    }

    let keywords = extract_positive_keywords(trimmed_goal);
    let mut suggested_scored: Vec<(usize, String)> = Vec::new();
    for path in graph.files.keys() {
        if anchored_set.contains(path) || protected_set.is_match(path.as_str()) {
            continue;
        }
        let path_tokens = tokenize_identifier(path.as_str());
        let sym_tokens: Vec<String> = graph
            .symbols
            .get(path)
            .map(|list| {
                list.iter()
                    .flat_map(|s| tokenize_identifier(s.qualified_name.as_deref().unwrap_or(&s.name)))
                    .collect()
            })
            .unwrap_or_default();
        let mut hit = 0usize;
        for kw in &keywords {
            if token_matches_keyword(&path_tokens, kw) {
                hit += 3;
            }
            if token_matches_keyword(&sym_tokens, kw) {
                hit += 2;
            }
        }
        if hit > 0 {
            suggested_scored.push((hit, path.as_str().to_string()));
        }
    }
    suggested_scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let suggested_files: Vec<String> = suggested_scored.into_iter().take(3).map(|(_, p)| p).collect();

    let mut matched_symbols = BTreeSet::new();
    let sym_scan_files: Vec<PosixPath> = if !anchored_set.is_empty() {
        anchored_set.iter().cloned().collect()
    } else {
        suggested_files.iter().map(PosixPath::new).collect()
    };
    for file in &sym_scan_files {
        if let Some(syms) = graph.symbols.get(file) {
            for sym in syms {
                let name = sym.qualified_name.as_deref().unwrap_or(&sym.name);
                let toks = tokenize_identifier(name);
                if keywords.iter().any(|kw| token_matches_keyword(&toks, kw)) {
                    matched_symbols.insert(name.to_string());
                }
            }
        }
    }
    let matched_symbols: Vec<String> = matched_symbols.into_iter().take(6).collect();

    let matched_docs: Vec<String> = slice_docs_for_query(repo_root, trimmed_goal, 1200)
        .map(|r| {
            r.slices
                .into_iter()
                .map(|s| s.doc_path)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect()
        })
        .unwrap_or_default();

    let mut blast_set: BTreeSet<PosixPath> = BTreeSet::new();
    for file in &anchored_set {
        let br = calculate_blast_radius(graph, file);
        blast_set.extend(br.transitive_callers);
    }
    let blast_radius_files = blast_set.len();

    let mut reasons = Vec::new();
    if anchored_set.is_empty() {
        reasons.push("No concrete repository files are pinned or scoped yet.".to_string());
    } else {
        reasons.push(format!(
            "Anchored to {} concrete repo file(s).",
            anchored_set.len()
        ));
    }
    if has_wildcard_only {
        reasons.push(
            "Scope uses catch-all wildcard globs (`*`/`**`) instead of exact files.".to_string(),
        );
    }
    if protected_overlap {
        reasons.push("Target scope overlaps a protected path rule.".to_string());
    }
    if !has_verify_cmd {
        reasons.push("No executable test or build check (`verify_cmd`) configured.".to_string());
    } else {
        reasons.push("Executable test/build check is attached.".to_string());
    }
    if blast_radius_files > 15 {
        reasons.push(format!(
            "Wide blast radius: {blast_radius_files} downstream/caller files affected."
        ));
    }
    if !matched_docs.is_empty() {
        reasons.push(format!(
            "Grounded by {} local reference doc(s).",
            matched_docs.len()
        ));
    }

    let is_too_abstract = (graph.files.is_empty() && anchored_set.is_empty())
        || (anchored_set.is_empty() && matched_symbols.is_empty() && matched_docs.is_empty())
        || (has_wildcard_only && !has_verify_cmd);

    let level = if is_too_abstract {
        GroundingLevel::TooAbstract
    } else if !anchored_set.is_empty()
        && has_verify_cmd
        && !has_wildcard_only
        && !protected_overlap
        && blast_radius_files <= 15
    {
        GroundingLevel::Concrete
    } else {
        GroundingLevel::NeedsFocus
    };

    let mut score_val: i32 = 0;
    if !anchored_set.is_empty() {
        score_val += 40;
    } else if !suggested_files.is_empty() {
        score_val += 15;
    }
    if has_verify_cmd {
        score_val += 25;
    }
    if !matched_symbols.is_empty() || !matched_docs.is_empty() {
        score_val += 15;
    }
    if !has_wildcard_only {
        score_val += 10;
    }
    if !protected_overlap && blast_radius_files <= 15 {
        score_val += 10;
    }
    let score = score_val.clamp(0, 100) as u8;

    let (label, recommendation) = match level {
        GroundingLevel::Concrete => (
            "Concrete & Focused",
            "Tightly grounded in real files and checks — ready for Plan or Build.",
        ),
        GroundingLevel::NeedsFocus => (
            "Needs Focus",
            if !suggested_files.is_empty() {
                "Pin the suggested focus file(s) so the agent stays anchored before editing."
            } else if !has_verify_cmd {
                "Add a test command so changes are verified automatically."
            } else {
                "Tighten wildcard scope or clear protected overlaps before building."
            },
        ),
        GroundingLevel::TooAbstract => (
            "Too Abstract",
            "Run Challenge (Read-Only) to nail down exact files & constraints before coding.",
        ),
    };

    GoalGroundingReport {
        level,
        score,
        label: label.to_string(),
        pinned_files: norm_pins,
        suggested_files,
        matched_symbols,
        matched_docs,
        has_verify_cmd,
        blast_radius_files,
        reasons,
        recommendation: recommendation.to_string(),
    }
}

fn is_test_path(file: &PosixPath) -> bool {
    let low = file.as_str().to_ascii_lowercase();
    low.split('/').any(|seg| matches!(seg, "tests" | "test" | "__tests__" | "spec"))
        || low.contains(".test.")
        || low.contains(".spec.")
        || low.contains("_test.")
        || low.contains("_tests.")
}

fn is_identifier_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn count_whole_word_occurrences(haystack: &str, word: &str) -> usize {
    if word.is_empty() {
        return 0;
    }
    let h = haystack.as_bytes();
    let w = word.as_bytes();
    let mut count = 0usize;
    let mut pos = 0usize;
    while pos + w.len() <= h.len() {
        if let Some(rel) = haystack[pos..].find(word) {
            let idx = pos + rel;
            let left_ok = idx == 0 || !is_identifier_char(h[idx - 1]);
            let right_idx = idx + w.len();
            let right_ok = right_idx == h.len() || !is_identifier_char(h[right_idx]);
            if left_ok && right_ok {
                count += 1;
            }
            pos = idx + w.len();
        } else {
            break;
        }
    }
    count
}

fn strip_symbol_span(source: &str, sym: &SymbolRecord) -> String {
    let start = (sym.line_start as usize).saturating_sub(1);
    let end = sym.line_end as usize;
    source
        .lines()
        .enumerate()
        .filter(|(idx, _)| *idx < start || *idx >= end)
        .map(|(_, l)| l)
        .collect::<Vec<_>>()
        .join("\n")
}

fn symbol_slice(source: &str, sym: &SymbolRecord) -> String {
    let lines: Vec<&str> = source.lines().collect();
    let start = (sym.line_start as usize).saturating_sub(1).min(lines.len());
    let end = (sym.line_end as usize).min(lines.len());
    if start < end {
        lines[start..end].join("\n")
    } else {
        String::new()
    }
}

fn looks_like_thin_or_abstract_class(
    file_syms: &[SymbolRecord],
    sym: &SymbolRecord,
    raw_block: &str,
) -> bool {
    let methods: Vec<&SymbolRecord> = file_syms
        .iter()
        .filter(|m| {
            m.kind == SymbolKind::Method
                && m.line_start >= sym.line_start
                && m.line_end <= sym.line_end
        })
        .collect();
    let low = raw_block.to_ascii_lowercase();
    let is_abstract_shell = low.contains("abstract class ")
        || low.contains("(abc)")
        || low.contains("(protocol)")
        || low.contains("abstract ");
    let line_span = sym.line_end.saturating_sub(sym.line_start) + 1;
    (methods.len() <= 1 && line_span <= 12) || is_abstract_shell
}

fn extract_function_body(raw_fn: &str, lang: Language) -> Option<String> {
    if lang == Language::Python {
        let mut lines = raw_fn.lines();
        for line in lines.by_ref() {
            let trimmed = line.trim();
            if trimmed.ends_with(':') {
                let body: Vec<&str> = lines.collect();
                return Some(body.join("\n"));
            }
        }
        return None;
    }
    let open = raw_fn.find('{')?;
    let close = raw_fn.rfind('}')?;
    if close <= open + 1 {
        return Some(String::new());
    }
    Some(raw_fn[open + 1..close].to_string())
}

fn is_single_delegating_call(stmt: &str) -> bool {
    let cleaned = stmt
        .trim()
        .trim_start_matches("return ")
        .trim_end_matches(';')
        .trim_end_matches(".await")
        .trim();
    if cleaned.is_empty() {
        return false;
    }
    let Some(open_paren) = cleaned.find('(') else {
        return false;
    };
    let callee = cleaned[..open_paren].trim();
    if callee.is_empty()
        || !cleaned.ends_with(')')
        || callee.contains(['=', '+', '-', '*', '/', '{', '}'])
    {
        return false;
    }
    let first_tok = callee
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .next()
        .unwrap_or("");
    !matches!(
        first_tok,
        "if" | "for" | "while" | "match" | "switch" | "catch" | "return"
    )
}

fn is_passthrough_wrapper_fn(
    file: &PosixPath,
    sym: &SymbolRecord,
    source: &str,
    lang: Language,
) -> bool {
    if is_test_path(file)
        || !matches!(sym.kind, SymbolKind::Function | SymbolKind::Method)
        || sym.cyclomatic_complexity > 1
        || sym.name.starts_with("test_")
    {
        return false;
    }
    let raw = symbol_slice(source, sym);
    if raw.is_empty() {
        return false;
    }
    let Some(body) = extract_function_body(&raw, lang) else {
        return false;
    };
    let non_empty_lines: Vec<&str> = body
        .lines()
        .map(str::trim)
        .filter(|l| {
            !l.is_empty()
                && !l.starts_with("//")
                && !l.starts_with('#')
                && !l.starts_with("/*")
                && !l.starts_with('*')
        })
        .collect();
    if non_empty_lines.is_empty() || non_empty_lines.len() > 4 {
        return false;
    }
    let joined = non_empty_lines.join(" ");
    let semi_count = joined.matches(';').count();
    if semi_count > 1 {
        return false;
    }
    is_single_delegating_call(&joined)
}

/// Analyze how concrete vs. over-abstracted a candidate or applied diff is using pure AST + graph metrics.
pub fn analyze_diff_abstraction(
    repo_root: &Path,
    graph: &SystemGraph,
    diff_text: &str,
    diff_already_applied: bool,
) -> DiffAbstractionReport {
    let parsed = parse_unified_diff(diff_text);
    let net_lines_added =
        parsed.added_lines_count as i32 - parsed.deleted_lines_count as i32;

    if parsed.touched_files.is_empty() {
        return DiffAbstractionReport {
            level: AbstractionLevel::Tight,
            label: "Tight & Real".to_string(),
            new_files_count: 0,
            net_lines_added,
            single_use_abstractions: 0,
            passthrough_wrappers: 0,
            complexity_delta: 0,
            new_cycles: 0,
            findings: Vec::new(),
            summary: "No code changes detected yet.".to_string(),
            flatten_prompt: None,
        };
    }

    let has_head = diff_already_applied
        && crate::worktree::run_git(repo_root, &["rev-parse", "--verify", "HEAD"])
            .is_ok_and(|o| o.status.success());

    struct PatchedAstFile {
        file: PosixPath,
        lang: Language,
        base_syms: Vec<SymbolRecord>,
        base_edges: Vec<DependencyEdge>,
        new_src: String,
        new_syms: Vec<SymbolRecord>,
        new_edges: Vec<DependencyEdge>,
    }

    let mut working_base_graph = graph.clone();
    let mut working_new_graph = graph.clone();
    let mut patched_ast_files: Vec<PatchedAstFile> = Vec::new();
    let mut patched_src_map: HashMap<PosixPath, String> = HashMap::new();
    let mut new_non_test_files: Vec<(String, usize)> = Vec::new();

    for file in &parsed.touched_files {
        let lang = file
            .extension()
            .map(Language::from_extension)
            .unwrap_or(Language::Unknown);
        let deleted = is_file_deleted_in_diff(diff_text, file);
        let patch = extract_file_patch(diff_text, file);
        if patch.is_none() && !deleted {
            continue;
        }

        let head_src = if has_head {
            load_head_file_content(repo_root, file)
        } else {
            None
        };
        let disk_src = std::fs::read_to_string(repo_root.join(file.to_path_buf())).ok();
        let is_added_file = !deleted
            && (patch
                .as_deref()
                .is_some_and(|p| p.contains("--- /dev/null") || p.contains("--- dev/null"))
                || (diff_already_applied && has_head && head_src.is_none())
                || (!diff_already_applied && disk_src.is_none()));

        if !deleted && !is_supported_ast_language(lang) {
            if is_added_file && !is_test_path(file) {
                let added = patch
                    .as_deref()
                    .map(|p| {
                        p.lines()
                            .filter(|l| l.starts_with('+') && !l.starts_with("+++ "))
                            .count()
                    })
                    .unwrap_or(0);
                new_non_test_files.push((file.as_str().to_string(), added));
            }
            continue;
        }

        let base_src = if is_added_file {
            String::new()
        } else if diff_already_applied {
            head_src.unwrap_or_default()
        } else {
            disk_src.clone().unwrap_or_default()
        };

        let new_src = if deleted {
            String::new()
        } else if diff_already_applied {
            disk_src.unwrap_or_default()
        } else if let Some(ref p) = patch {
            apply_patch_in_memory(&base_src, p).unwrap_or_default()
        } else {
            String::new()
        };

        if is_added_file && !is_test_path(file) {
            new_non_test_files.push((file.as_str().to_string(), new_src.lines().count()));
        }

        let base_extracted = (!base_src.is_empty())
            .then(|| parse_source(file, &base_src, lang).ok())
            .flatten();
        let (base_syms, base_edges) = if let Some(ext) = base_extracted {
            clear_outgoing_edges(&mut working_base_graph, file);
            working_base_graph.add_file(ext.record);
            working_base_graph
                .symbols
                .insert(file.clone(), ext.symbols.clone());
            (ext.symbols, ext.edges)
        } else if is_added_file || (diff_already_applied && has_head) {
            clear_outgoing_edges(&mut working_base_graph, file);
            working_base_graph.symbols.remove(file);
            working_base_graph.files.remove(file);
            (Vec::new(), Vec::new())
        } else {
            (
                graph.symbols.get(file).cloned().unwrap_or_default(),
                Vec::new(),
            )
        };

        let (new_syms, new_edges) = if !new_src.is_empty() {
            match parse_source(file, &new_src, lang) {
                Ok(ext) => {
                    clear_outgoing_edges(&mut working_new_graph, file);
                    working_new_graph.add_file(ext.record);
                    working_new_graph
                        .symbols
                        .insert(file.clone(), ext.symbols.clone());
                    (ext.symbols, ext.edges)
                }
                Err(_) => (Vec::new(), Vec::new()),
            }
        } else {
            clear_outgoing_edges(&mut working_new_graph, file);
            working_new_graph.symbols.remove(file);
            working_new_graph.files.remove(file);
            (Vec::new(), Vec::new())
        };

        if !new_src.is_empty() {
            patched_src_map.insert(file.clone(), new_src.clone());
        }
        patched_ast_files.push(PatchedAstFile {
            file: file.clone(),
            lang,
            base_syms,
            base_edges,
            new_src,
            new_syms,
            new_edges,
        });
    }

    // Pass 2: resolve edges after all touched files are registered in working graphs.
    for entry in &patched_ast_files {
        for edge in &entry.base_edges {
            if let Some(tgt) =
                CrossFileResolver::resolve_target(&entry.file, &edge.target, &working_base_graph)
            {
                if tgt != entry.file {
                    working_base_graph.add_edge(DependencyEdge::new(
                        entry.file.clone(),
                        tgt,
                        EdgeKind::Imports,
                    ));
                }
            }
        }
        for edge in &entry.new_edges {
            if let Some(tgt) =
                CrossFileResolver::resolve_target(&entry.file, &edge.target, &working_new_graph)
            {
                if tgt != entry.file {
                    working_new_graph.add_edge(DependencyEdge::new(
                        entry.file.clone(),
                        tgt,
                        EdgeKind::Imports,
                    ));
                }
            }
        }
    }

    let base_cycles = detect_cycles(&working_base_graph).len();
    let new_cycles_total = detect_cycles(&working_new_graph).len();
    let new_cycles = new_cycles_total.saturating_sub(base_cycles);

    let mut single_use_abstractions = 0usize;
    let mut passthrough_wrappers = 0usize;
    let mut complexity_delta: i32 = 0;
    let mut findings: Vec<AbstractionFinding> = Vec::new();
    let mut culprits: Vec<String> = Vec::new();

    for entry in &patched_ast_files {
        let base_cx: i32 = entry
            .base_syms
            .iter()
            .map(|s| s.cyclomatic_complexity as i32)
            .sum();
        let new_cx: i32 = entry
            .new_syms
            .iter()
            .map(|s| s.cyclomatic_complexity as i32)
            .sum();
        complexity_delta += new_cx - base_cx;

        let base_keys: HashSet<(SymbolKind, String, Option<String>)> = entry
            .base_syms
            .iter()
            .map(|s| (s.kind, s.name.clone(), s.qualified_name.clone()))
            .collect();

        // Collect external neighbor sources (excluding patched files, already in patched_src_map)
        let mut neighbor_texts = Vec::new();
        let mut seen_neighbors = HashSet::new();
        for n in graph
            .immediate_callers(&entry.file)
            .into_iter()
            .chain(graph.immediate_dependencies(&entry.file))
        {
            if !patched_src_map.contains_key(&n) && seen_neighbors.insert(n.clone()) {
                if let Ok(txt) = std::fs::read_to_string(repo_root.join(n.to_path_buf())) {
                    neighbor_texts.push(txt);
                }
            }
        }

        for sym in &entry.new_syms {
            if base_keys.contains(&(sym.kind, sym.name.clone(), sym.qualified_name.clone())) {
                continue;
            }

            if !is_test_path(&entry.file) {
                let is_candidate_abstraction = match sym.kind {
                    SymbolKind::Trait | SymbolKind::Interface => true,
                    SymbolKind::TypeAlias => entry.lang == Language::TypeScript,
                    SymbolKind::Class if entry.lang != Language::Sql => {
                        let block = symbol_slice(&entry.new_src, sym);
                        looks_like_thin_or_abstract_class(&entry.new_syms, sym, &block)
                    }
                    _ => false,
                };
                if is_candidate_abstraction {
                    let stripped_self = strip_symbol_span(&entry.new_src, sym);
                    let mut external_uses = count_whole_word_occurrences(&stripped_self, &sym.name);
                    for (other_path, other_src) in &patched_src_map {
                        if other_path != &entry.file {
                            external_uses += count_whole_word_occurrences(other_src, &sym.name);
                        }
                    }
                    for n_txt in &neighbor_texts {
                        external_uses += count_whole_word_occurrences(n_txt, &sym.name);
                    }
                    if external_uses <= 1 {
                        single_use_abstractions += 1;
                        let msg = format!(
                            "Added `{}` ({:?}) in `{}` with {} external usage(s)",
                            sym.name, sym.kind, entry.file, external_uses
                        );
                        findings.push(AbstractionFinding {
                            kind: "single_use_abstraction".to_string(),
                            file: entry.file.as_str().to_string(),
                            symbol: Some(sym.name.clone()),
                            detail: msg,
                        });
                        culprits.push(format!("{}::{}", entry.file, sym.name));
                    }
                }
            }

            if is_passthrough_wrapper_fn(&entry.file, sym, &entry.new_src, entry.lang) {
                passthrough_wrappers += 1;
                let sym_label = sym.qualified_name.as_deref().unwrap_or(&sym.name);
                findings.push(AbstractionFinding {
                    kind: "passthrough_wrapper".to_string(),
                    file: entry.file.as_str().to_string(),
                    symbol: Some(sym_label.to_string()),
                    detail: format!(
                        "`{sym_label}` in `{}` is a tiny single-call pass-through wrapper",
                        entry.file
                    ),
                });
                culprits.push(format!("{}::{}", entry.file, sym_label));
            }
        }
    }

    let new_files_count = new_non_test_files.len();
    let total_new_file_lines: usize = new_non_test_files.iter().map(|(_, l)| *l).sum();
    let file_sprawl = new_files_count >= 3 && (total_new_file_lines / new_files_count) < 35;
    if file_sprawl {
        let names: Vec<String> = new_non_test_files.iter().map(|(f, _)| f.clone()).collect();
        findings.push(AbstractionFinding {
            kind: "file_sprawl".to_string(),
            file: names.first().cloned().unwrap_or_default(),
            symbol: None,
            detail: format!(
                "Created {new_files_count} small source files (avg {} lines): {}",
                total_new_file_lines / new_files_count,
                names.join(", ")
            ),
        });
    }
    if new_cycles > 0 {
        findings.push(AbstractionFinding {
            kind: "circular_dependency".to_string(),
            file: parsed
                .touched_files
                .first()
                .map(|p| p.as_str().to_string())
                .unwrap_or_default(),
            symbol: None,
            detail: format!("Introduced {new_cycles} new circular import loop(s)"),
        });
    }

    let is_over = (single_use_abstractions >= 1
        && (passthrough_wrappers >= 1 || new_files_count >= 2))
        || single_use_abstractions >= 2
        || passthrough_wrappers >= 3
        || file_sprawl
        || new_cycles > 0;

    let level = if is_over {
        AbstractionLevel::OverAbstracted
    } else if single_use_abstractions == 1 || passthrough_wrappers >= 1 || complexity_delta >= 10 {
        AbstractionLevel::Layered
    } else {
        AbstractionLevel::Tight
    };

    let label = match level {
        AbstractionLevel::Tight => "Tight & Real",
        AbstractionLevel::Layered => "Layered",
        AbstractionLevel::OverAbstracted => "Over-Abstracted",
    }
    .to_string();

    let summary = match level {
        AbstractionLevel::Tight => format!(
            "Tight, concrete edit ({net_lines_added:+} net lines, {new_files_count} new file(s), 0 speculative layers)."
        ),
        AbstractionLevel::Layered => format!(
            "Adds {} new abstraction(s) and {} pass-through wrapper(s) ({net_lines_added:+} net lines).",
            single_use_abstractions, passthrough_wrappers
        ),
        AbstractionLevel::OverAbstracted => {
            let preview: Vec<String> = findings.iter().take(2).map(|f| f.detail.clone()).collect();
            format!("Unnecessary indirection detected: {}.", preview.join("; "))
        }
    };

    let flatten_prompt = if level == AbstractionLevel::Tight || findings.is_empty() {
        None
    } else {
        let targets = if culprits.is_empty() {
            new_non_test_files
                .iter()
                .map(|(f, _)| f.clone())
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            culprits.join(", ")
        };
        Some(format!(
            "Flatten and simplify these indirections directly into concrete code without speculative traits/wrappers: {targets}."
        ))
    };

    DiffAbstractionReport {
        level,
        label,
        new_files_count,
        net_lines_added,
        single_use_abstractions,
        passthrough_wrappers,
        complexity_delta,
        new_cycles,
        findings,
        summary,
        flatten_prompt,
    }
}

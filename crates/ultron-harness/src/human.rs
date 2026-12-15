//! Plain-English codebase comprehension, AST change summaries, and offline plan proposal.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use globset::GlobSet;
use serde::{Deserialize, Serialize};
use ultron_core::{
    calculate_health_score, detect_cycles, scan_anti_patterns, GateVerdict, Language, PlanStep,
    PosixPath, StructuralRule, SystemGraph, VisionDoc,
};
use ultron_parser::parse_source;

use crate::context::{
    compile_glob_set, detect_verify_command, extract_positive_keywords, token_matches_keyword,
    tokenize_identifier,
};
use crate::diff::{
    apply_patch_in_memory, extract_file_patch, is_file_deleted_in_diff, is_supported_ast_language,
    load_head_file_content, parse_unified_diff,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodebaseOverview {
    pub total_files: usize,
    pub total_edges: usize,
    pub health_score: f64,
    pub areas: Vec<AreaSummary>,
    pub shared_files: Vec<FileCard>,
    pub files: Vec<FileCard>,
    pub warnings: Vec<PlainWarning>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AreaSummary {
    pub name: String,
    pub file_count: usize,
    pub languages: Vec<String>,
    pub protected_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileCard {
    pub path: String,
    pub area: String,
    pub language: String,
    pub line_count: usize,
    pub max_complexity: u32,
    pub caller_count: usize,
    pub callers: Vec<String>,
    pub dependencies: Vec<String>,
    pub symbols: Vec<String>,
    pub is_protected: bool,
    pub risk_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlainWarning {
    pub severity: String,
    pub title: String,
    pub explanation: String,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileChangeSummary {
    pub path: String,
    pub status: String,
    pub lines_added: usize,
    pub lines_removed: usize,
    pub added_symbols: Vec<String>,
    pub modified_symbols: Vec<String>,
    pub removed_symbols: Vec<String>,
    pub headline: String,
}

fn default_check_status() -> String {
    "pass".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlainCheck {
    pub id: String,
    pub label: String,
    pub passed: bool,
    #[serde(default = "default_check_status")]
    pub status: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProposedStep {
    pub title: String,
    pub intent: String,
    pub allowed_files: Vec<String>,
    pub forbidden_files: Vec<String>,
    pub verify_cmd: Option<String>,
    pub rationale: String,
}

fn language_label(lang: Language) -> &'static str {
    match lang {
        Language::Rust => "Rust",
        Language::Python => "Python",
        Language::TypeScript => "TypeScript",
        Language::JavaScript => "JavaScript",
        Language::C => "C",
        Language::Cpp => "C++",
        Language::CSharp => "C#",
        Language::Go => "Go",
        Language::Java => "Java",
        Language::Sql => "SQL",
        Language::GDScript => "GDScript",
        Language::Lua => "Lua",
        Language::Unknown => "Text",
    }
}

fn area_for_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() <= 1 {
        return "root".to_string();
    }
    if matches!(parts[0], "crates" | "src" | "packages" | "apps") && parts.len() >= 3 {
        return format!("{}/{}", parts[0], parts[1]);
    }
    parts[0].to_string()
}

fn protected_patterns_and_set(vision: &VisionDoc) -> (Vec<String>, GlobSet) {
    let patterns: Vec<String> = vision
        .rules
        .iter()
        .filter_map(|r| match r {
            StructuralRule::ProtectedPath(g) => Some(g.clone()),
            _ => None,
        })
        .collect();
    let set = compile_glob_set(&patterns).unwrap_or_else(|_| GlobSet::empty());
    (patterns, set)
}

fn collect_connected_paths(
    items: impl IntoIterator<Item = PosixPath>,
    graph: &SystemGraph,
) -> Vec<String> {
    items
        .into_iter()
        .filter(|p| graph.files.contains_key(p))
        .map(|p| p.as_str().to_string())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn build_file_card_and_warning(
    graph: &SystemGraph,
    protected_set: &GlobSet,
    max_cx_limit: u32,
    path: &PosixPath,
    line_count: usize,
    lang: Language,
) -> (FileCard, Option<PlainWarning>) {
    let path_str = path.as_str().to_string();
    let area = area_for_path(&path_str);
    let lang_label = language_label(lang).to_string();
    let is_protected = protected_set.is_match(&path_str);

    let callers = collect_connected_paths(graph.immediate_callers(path), graph);
    let dependencies = collect_connected_paths(graph.immediate_dependencies(path), graph);

    let sym_records = graph.symbols.get(path).map(Vec::as_slice).unwrap_or(&[]);
    let (worst_sym, max_complexity) = sym_records
        .iter()
        .max_by_key(|s| s.cyclomatic_complexity)
        .map(|s| {
            (
                s.qualified_name.as_deref().unwrap_or(&s.name).to_string(),
                s.cyclomatic_complexity,
            )
        })
        .unwrap_or_else(|| (String::from("file"), 0));
    let symbols: Vec<String> = sym_records
        .iter()
        .map(|s| s.qualified_name.as_deref().unwrap_or(&s.name).to_string())
        .collect();

    let caller_count = callers.len();
    let risk_note = if caller_count >= 3 {
        Some(format!(
            "Used by {caller_count} files — changes here affect many parts of the app."
        ))
    } else if max_complexity > max_cx_limit {
        Some(format!(
            "Complex logic inside (score {max_complexity}) — break edits into small pieces."
        ))
    } else {
        None
    };

    let warning = (max_complexity > max_cx_limit).then(|| PlainWarning {
        severity: "medium".to_string(),
        title: format!("Complex logic in {path_str}"),
        explanation: format!(
            "Function `{worst_sym}` has complexity {max_complexity} (threshold {max_cx_limit}) — split into smaller helpers."
        ),
        files: vec![path_str.clone()],
    });

    let card = FileCard {
        path: path_str,
        area,
        language: lang_label,
        line_count,
        max_complexity,
        caller_count,
        callers,
        dependencies,
        symbols,
        is_protected,
        risk_note,
    };
    (card, warning)
}

fn summarize_area_groups(files: &[FileCard]) -> Vec<AreaSummary> {
    let mut area_langs: BTreeMap<String, (usize, BTreeSet<String>, usize)> = BTreeMap::new();
    for f in files {
        let entry = area_langs
            .entry(f.area.clone())
            .or_insert_with(|| (0, BTreeSet::new(), 0));
        entry.0 += 1;
        entry.1.insert(f.language.clone());
        if f.is_protected {
            entry.2 += 1;
        }
    }
    area_langs
        .into_iter()
        .map(|(name, (file_count, langs, protected_count))| AreaSummary {
            name,
            file_count,
            languages: langs.into_iter().collect(),
            protected_count,
        })
        .collect()
}

/// Build a plain-English architectural overview for humans exploring a repository.
pub fn summarize_codebase(graph: &SystemGraph, vision: &VisionDoc) -> CodebaseOverview {
    let anti_patterns = scan_anti_patterns(graph);
    let health_score = calculate_health_score(graph, &anti_patterns);
    let (_, protected_set) = protected_patterns_and_set(vision);

    let max_cx_limit = vision
        .rules
        .iter()
        .filter_map(|r| match r {
            StructuralRule::MaxComplexity(n) => Some(*n),
            _ => None,
        })
        .min()
        .unwrap_or(20);

    let mut files = Vec::with_capacity(graph.files.len());
    let mut warnings = Vec::new();
    for (path, rec) in &graph.files {
        let (card, warn) = build_file_card_and_warning(
            graph,
            &protected_set,
            max_cx_limit,
            path,
            rec.line_count,
            rec.language,
        );
        files.push(card);
        if let Some(w) = warn {
            warnings.push(w);
        }
    }

    for cycle in detect_cycles(graph) {
        let cycle_files: Vec<String> = cycle.into_iter().map(|p| p.as_str().to_string()).collect();
        warnings.push(PlainWarning {
            severity: "high".to_string(),
            title: "Circular dependency loop".to_string(),
            explanation:
                "These files import each other in a circle, making changes harder to test safely."
                    .to_string(),
            files: cycle_files,
        });
    }

    let areas = summarize_area_groups(&files);
    files.sort_by(|a, b| a.path.cmp(&b.path));
    warnings.sort_by(|a, b| {
        let rank = |s: &str| match s {
            "high" => 0u8,
            "medium" => 1u8,
            _ => 2u8,
        };
        rank(&a.severity)
            .cmp(&rank(&b.severity))
            .then_with(|| a.title.cmp(&b.title))
    });
    let total_edges: usize = files.iter().map(|f| f.dependencies.len()).sum();

    let mut shared_files: Vec<FileCard> = files
        .iter()
        .filter(|f| f.caller_count > 0)
        .cloned()
        .collect();
    shared_files.sort_by(|a, b| {
        b.caller_count
            .cmp(&a.caller_count)
            .then_with(|| a.path.cmp(&b.path))
    });
    shared_files.truncate(5);

    CodebaseOverview {
        total_files: files.len(),
        total_edges,
        health_score,
        areas,
        shared_files,
        files,
        warnings,
    }
}

fn symbol_map(file: &PosixPath, content: &str, lang: Language) -> BTreeMap<String, String> {
    let Ok(extracted) = parse_source(file, content, lang) else {
        return BTreeMap::new();
    };
    let lines: Vec<&str> = content.lines().collect();
    let mut map = BTreeMap::new();
    for sym in extracted.symbols {
        let name = sym
            .qualified_name
            .as_deref()
            .unwrap_or(&sym.name)
            .to_string();
        let start = (sym.line_start as usize).saturating_sub(1).min(lines.len());
        let end = (sym.line_end as usize).min(lines.len());
        let snippet = if start < end {
            lines[start..end].join("\n")
        } else {
            String::new()
        };
        map.insert(name, snippet);
    }
    map
}

fn count_patch_lines(patch: &str) -> (usize, usize, bool) {
    let mut added = 0usize;
    let mut removed = 0usize;
    let mut is_new = false;
    for line in patch.lines() {
        if line == "--- /dev/null" || line == "--- dev/null" {
            is_new = true;
        } else if line.starts_with('+') && !line.starts_with("+++ ") {
            added += 1;
        } else if line.starts_with('-') && !line.starts_with("--- ") {
            removed += 1;
        }
    }
    (added, removed, is_new)
}

fn format_list_preview(items: &[String]) -> String {
    if items.len() <= 2 {
        items.join(", ")
    } else {
        format!("{}, {}, +{} more", items[0], items[1], items.len() - 2)
    }
}

fn collect_diff_symbol_changes(
    repo_root: &Path,
    file: &PosixPath,
    status: &str,
    patch: Option<&str>,
    head_content: Option<String>,
    disk_content: Option<String>,
    diff_already_applied: bool,
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let lang = file
        .extension()
        .map(Language::from_extension)
        .unwrap_or(Language::Unknown);
    if !is_supported_ast_language(lang) {
        return (Vec::new(), Vec::new(), Vec::new());
    }

    let base_src = if status == "added" {
        String::new()
    } else if diff_already_applied {
        head_content.unwrap_or_default()
    } else {
        disk_content.clone().unwrap_or_default()
    };

    let new_src = if status == "removed" {
        String::new()
    } else if diff_already_applied {
        disk_content.unwrap_or_default()
    } else if let Some(p) = patch {
        apply_patch_in_memory(&base_src, p).unwrap_or_default()
    } else {
        String::new()
    };
    let _ = repo_root;

    let base_syms = if base_src.is_empty() {
        BTreeMap::new()
    } else {
        symbol_map(file, &base_src, lang)
    };
    let new_syms = if new_src.is_empty() {
        BTreeMap::new()
    } else {
        symbol_map(file, &new_src, lang)
    };

    let mut added = Vec::new();
    let mut modified = Vec::new();
    let mut removed = Vec::new();
    for (name, new_body) in &new_syms {
        match base_syms.get(name) {
            None => added.push(name.clone()),
            Some(old_body) if old_body != new_body => modified.push(name.clone()),
            _ => {}
        }
    }
    for name in base_syms.keys() {
        if !new_syms.contains_key(name) {
            removed.push(name.clone());
        }
    }
    (added, modified, removed)
}

fn format_diff_headline(
    status: &str,
    lines_added: usize,
    lines_removed: usize,
    added: &[String],
    modified: &[String],
    removed: &[String],
) -> String {
    if status == "removed" {
        return format!("Removed file (-{lines_removed} lines)");
    }
    if !added.is_empty() && modified.is_empty() && removed.is_empty() {
        return format!(
            "Added {} (+{lines_added} lines)",
            format_list_preview(added)
        );
    }
    if !modified.is_empty() || !added.is_empty() || !removed.is_empty() {
        let mut parts = Vec::new();
        if !added.is_empty() {
            parts.push(format!("added {}", format_list_preview(added)));
        }
        if !modified.is_empty() {
            parts.push(format!("updated {}", format_list_preview(modified)));
        }
        if !removed.is_empty() {
            parts.push(format!("removed {}", format_list_preview(removed)));
        }
        let joined = parts.join(", ");
        let mut chars = joined.chars();
        let cap = match chars.next() {
            Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
            None => "Updated".to_string(),
        };
        return format!("{cap} (+{lines_added} / -{lines_removed} lines)");
    }
    if status == "added" {
        format!("Created file (+{lines_added} lines)")
    } else {
        format!("Updated (+{lines_added} / -{lines_removed} lines)")
    }
}

fn summarize_single_diff_file(
    repo_root: &Path,
    diff_text: &str,
    file: PosixPath,
    diff_already_applied: bool,
) -> FileChangeSummary {
    let path_str = file.as_str().to_string();
    let deleted = is_file_deleted_in_diff(diff_text, &file);
    let patch = extract_file_patch(diff_text, &file);
    if patch.is_none() && !deleted {
        return FileChangeSummary {
            headline: format!("Updated binary file {path_str}"),
            path: path_str,
            status: "binary".to_string(),
            lines_added: 0,
            lines_removed: 0,
            added_symbols: Vec::new(),
            modified_symbols: Vec::new(),
            removed_symbols: Vec::new(),
        };
    }

    let (lines_added, lines_removed, patch_is_new) = patch
        .as_deref()
        .map(count_patch_lines)
        .unwrap_or((0, 0, false));
    let head_content = if diff_already_applied && !deleted {
        load_head_file_content(repo_root, &file)
    } else {
        None
    };
    let disk_content = std::fs::read_to_string(repo_root.join(file.to_path_buf())).ok();

    let status = if deleted {
        "removed"
    } else if patch_is_new
        || (diff_already_applied && head_content.is_none())
        || (!diff_already_applied && disk_content.is_none())
    {
        "added"
    } else {
        "modified"
    }
    .to_string();

    let (added_symbols, modified_symbols, removed_symbols) = collect_diff_symbol_changes(
        repo_root,
        &file,
        &status,
        patch.as_deref(),
        head_content,
        disk_content,
        diff_already_applied,
    );
    let headline = format_diff_headline(
        &status,
        lines_added,
        lines_removed,
        &added_symbols,
        &modified_symbols,
        &removed_symbols,
    );

    FileChangeSummary {
        path: path_str,
        status,
        lines_added,
        lines_removed,
        added_symbols,
        modified_symbols,
        removed_symbols,
        headline,
    }
}

/// Summarize what actually changed per file in plain English using tree-sitter AST + unified diff.
pub fn summarize_diff_changes(
    repo_root: &Path,
    _graph: &SystemGraph,
    diff_text: &str,
    diff_already_applied: bool,
) -> Vec<FileChangeSummary> {
    parse_unified_diff(diff_text)
        .touched_files
        .into_iter()
        .map(|file| summarize_single_diff_file(repo_root, diff_text, file, diff_already_applied))
        .collect()
}

fn classify_blocking_reason(low: &str) -> (bool, bool, bool, bool) {
    let matches_any = |needles: &[&str]| needles.iter().any(|n| low.contains(n));
    let scope = matches_any(&[
        "is outside step allowed_files",
        "outside allowed_files",
        "not covered by allowed_files",
        "forbidden_files",
        "matches a forbidden",
        "protected vision file",
        "cannot be modified during a step",
    ]);
    let rules = matches_any(&[
        "matches a protected",
        "protected path",
        "forbid_import",
        "forbidden import rule",
        "max_complexity",
        "max complexity",
        "vision lock",
        "vision is unlocked",
        "vision file .ultron/vision.md",
    ]);
    let deps = matches_any(&["circular dependency", "import cycle", "circular import"]);
    let tests = matches_any(&["verification command", "verify_cmd"]);
    (scope, rules, deps, tests)
}

fn build_test_plain_check(
    verdict: &GateVerdict,
    step: &PlanStep,
    test_hits: &[String],
) -> PlainCheck {
    let test_failed = verdict.verify_exit_code.is_some_and(|c| c != 0) || !test_hits.is_empty();
    if test_failed {
        let detail = if !test_hits.is_empty() {
            test_hits.join("; ")
        } else {
            format!(
                "Test command failed (exit code {})",
                verdict.verify_exit_code.unwrap_or(1)
            )
        };
        return PlainCheck {
            id: "tests".to_string(),
            label: "Tests and checks passed".to_string(),
            passed: false,
            status: "fail".to_string(),
            detail,
        };
    }

    if verdict.verify_exit_code == Some(0) {
        let detail = step.verify_cmd.as_ref().map_or_else(
            || "Verification command exited 0".to_string(),
            |cmd| format!("Verified with `{cmd}`"),
        );
        return PlainCheck {
            id: "tests".to_string(),
            label: "Tests and checks passed".to_string(),
            passed: true,
            status: "pass".to_string(),
            detail,
        };
    }

    let detail = step.verify_cmd.as_ref().map_or_else(
        || "No test command configured — not verified".to_string(),
        |cmd| format!("Not run yet (`{cmd}`) — click Check changes to verify"),
    );
    PlainCheck {
        id: "tests".to_string(),
        label: "Tests and checks passed".to_string(),
        passed: false,
        status: "not_run".to_string(),
        detail,
    }
}

/// Convert a technical `GateVerdict` into 4 plain-English safety checks (plus a 5th `quality`
/// check when strict/quality rules fail so `!verdict.passed` can never look all-green).
pub fn humanize_gate_verdict(verdict: &GateVerdict, step: &PlanStep) -> Vec<PlainCheck> {
    let mut scope_hits = Vec::new();
    let mut rule_hits = Vec::new();
    let mut dep_hits = Vec::new();
    let mut test_hits = Vec::new();
    let mut other_hits = Vec::new();

    for reason in &verdict.blocking_reasons {
        let low = reason.to_ascii_lowercase();
        let (is_scope, is_rules, is_deps, is_tests) = classify_blocking_reason(&low);
        if is_scope {
            scope_hits.push(reason.clone());
        }
        if is_rules {
            rule_hits.push(reason.clone());
        }
        if is_deps {
            dep_hits.push(reason.clone());
        }
        if is_tests {
            test_hits.push(reason.clone());
        }
        if !is_scope && !is_rules && !is_deps && !is_tests {
            other_hits.push(reason.clone());
        }
    }

    let status_of = |passed: bool| if passed { "pass" } else { "fail" }.to_string();
    let scope_ok = scope_hits.is_empty();
    let rules_ok = rule_hits.is_empty();
    let deps_ok = dep_hits.is_empty();

    let mut checks = vec![
        PlainCheck {
            id: "scope".to_string(),
            label: "Stayed inside approved files".to_string(),
            passed: scope_ok,
            status: status_of(scope_ok),
            detail: if scope_ok {
                "All changes stayed within the approved step files.".to_string()
            } else {
                scope_hits.join("; ")
            },
        },
        PlainCheck {
            id: "rules".to_string(),
            label: "Respected project rules".to_string(),
            passed: rules_ok,
            status: status_of(rules_ok),
            detail: if rules_ok {
                "No protected files or architecture boundaries were broken.".to_string()
            } else {
                rule_hits.join("; ")
            },
        },
        PlainCheck {
            id: "dependencies".to_string(),
            label: "No circular dependency loops".to_string(),
            passed: deps_ok,
            status: status_of(deps_ok),
            detail: if deps_ok {
                "File connections stay clean without new circular loops.".to_string()
            } else {
                dep_hits.join("; ")
            },
        },
        build_test_plain_check(verdict, step, &test_hits),
    ];

    if !other_hits.is_empty() || (!verdict.passed && !checks.iter().any(|c| c.status == "fail")) {
        checks.push(PlainCheck {
            id: "quality".to_string(),
            label: "Code quality & safety".to_string(),
            passed: false,
            status: "fail".to_string(),
            detail: if other_hits.is_empty() {
                "Guardrail check blocked this change — inspect the raw gate details.".to_string()
            } else {
                other_hits.join("; ")
            },
        });
    }

    checks
}

fn step_title_from_goal(goal: &str, area: &str, step_count: usize, idx: usize) -> String {
    let trimmed = goal.trim();
    let short_goal = if trimmed.len() > 54 {
        let end = trimmed
            .char_indices()
            .take_while(|&(i, _)| i <= 54)
            .last()
            .map(|(i, _)| i)
            .unwrap_or(54);
        format!("{}...", trimmed[..end].trim())
    } else if trimmed.is_empty() {
        "Scoped repository update".to_string()
    } else {
        trimmed.to_string()
    };

    if step_count <= 1 {
        let mut chars = short_goal.chars();
        match chars.next() {
            Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
            None => "Scoped repository update".to_string(),
        }
    } else {
        format!("Step {} ({area}): {short_goal}", idx + 1)
    }
}

/// Propose 1-3 concrete, scoped `Draft` steps offline from a plain-English goal using the repo graph.
pub fn propose_steps_from_goal(
    repo_root: &Path,
    graph: &SystemGraph,
    vision: &VisionDoc,
    goal: &str,
) -> Vec<ProposedStep> {
    propose_steps_with_focus(repo_root, graph, vision, goal, &[])
}

fn score_proposal_candidate(
    graph: &SystemGraph,
    path: &str,
    goal_lower: &str,
    keywords: &[String],
    safe_pinned: &BTreeSet<String>,
) -> Option<(usize, String, Vec<String>)> {
    let path_tokens = tokenize_identifier(path);
    let syms_tokens: Vec<String> = graph
        .symbols
        .get(&PosixPath::new(path))
        .map(|list| {
            list.iter()
                .flat_map(|s| tokenize_identifier(s.qualified_name.as_deref().unwrap_or(&s.name)))
                .collect()
        })
        .unwrap_or_default();

    let is_pinned = safe_pinned.contains(path);
    let mut score = usize::from(is_pinned) * 4;
    let mut matched_terms = Vec::new();
    let path_lower = path.to_ascii_lowercase();
    if goal_lower.contains(&path_lower) {
        score += 50;
        matched_terms.push(path.to_string());
    } else if let Some(fname) = Path::new(path).file_name().and_then(|n| n.to_str()) {
        if fname.len() >= 4 && goal_lower.contains(&fname.to_ascii_lowercase()) {
            score += 20;
            matched_terms.push(fname.to_string());
        }
    }
    for kw in keywords {
        let in_path = token_matches_keyword(&path_tokens, kw);
        let in_sym = token_matches_keyword(&syms_tokens, kw);
        if in_path || in_sym {
            matched_terms.push(kw.clone());
            score += if in_path { 3 } else { 0 } + if in_sym { 2 } else { 0 };
        }
    }
    if is_pinned && matched_terms.is_empty() {
        matched_terms.push("pinned focus".to_string());
    }
    (score > 0).then(|| (score, path.to_string(), matched_terms))
}

/// Propose 1-3 concrete `Draft` steps prioritizing safe, non-protected pinned focus files.
pub fn propose_steps_with_focus(
    repo_root: &Path,
    graph: &SystemGraph,
    vision: &VisionDoc,
    goal: &str,
    pinned_files: &[String],
) -> Vec<ProposedStep> {
    let (forbidden_files, protected_set) = protected_patterns_and_set(vision);
    let verify_cmd = detect_verify_command(repo_root);
    let keywords = extract_positive_keywords(goal);

    let safe_pinned: BTreeSet<String> = pinned_files
        .iter()
        .map(|p| PosixPath::new(p.trim()).as_str().to_string())
        .filter(|p| {
            !p.is_empty()
                && !protected_set.is_match(p)
                && graph.files.contains_key(&PosixPath::new(p))
        })
        .collect();

    let mut non_protected: Vec<String> = graph
        .files
        .keys()
        .map(|p| p.as_str().to_string())
        .filter(|p| !protected_set.is_match(p))
        .collect();
    non_protected.sort();

    if non_protected.is_empty() {
        return vec![ProposedStep {
            title: step_title_from_goal(goal, "src", 1, 0),
            intent: goal.trim().to_string(),
            allowed_files: vec!["src/**".to_string()],
            forbidden_files,
            verify_cmd,
            rationale: "No unprotected indexed source files yet; defaulting scope to src/** so you can adjust before approving.".to_string(),
        }];
    }

    let goal_lower = goal.to_ascii_lowercase().replace('\\', "/");
    let mut scored: Vec<(usize, String, Vec<String>)> = non_protected
        .iter()
        .filter_map(|path| {
            score_proposal_candidate(graph, path, &goal_lower, &keywords, &safe_pinned)
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    if scored.is_empty() {
        let starter: Vec<String> = non_protected.into_iter().take(3).collect();
        return vec![ProposedStep {
            title: step_title_from_goal(goal, "starter", 1, 0),
            intent: if goal.trim().is_empty() {
                "Inspect and update starter files safely".to_string()
            } else {
                goal.trim().to_string()
            },
            allowed_files: starter,
            forbidden_files,
            verify_cmd,
            rationale: "No exact filename match for your goal, so Ultron picked starter non-protected files you can adjust before approving.".to_string(),
        }];
    }

    let mut by_area: BTreeMap<String, (usize, Vec<String>, BTreeSet<String>)> = BTreeMap::new();
    for (score, path, terms) in scored.into_iter().take(6) {
        let area = area_for_path(&path);
        let entry = by_area
            .entry(area)
            .or_insert_with(|| (score, Vec::new(), BTreeSet::new()));
        if score > entry.0 {
            entry.0 = score;
        }
        entry.1.push(path);
        entry.2.extend(terms);
    }

    type AreaGroup = (usize, Vec<String>, BTreeSet<String>);
    let mut ranked_areas: Vec<(String, AreaGroup)> = by_area.into_iter().collect();
    ranked_areas.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then_with(|| a.0.cmp(&b.0)));

    let groups: Vec<(String, Vec<String>, Vec<String>)> = ranked_areas
        .into_iter()
        .take(3)
        .map(|(area, (_, paths, terms))| (area, paths, terms.into_iter().collect()))
        .collect();
    let total = groups.len();

    groups
        .into_iter()
        .enumerate()
        .map(|(idx, (area, allowed_files, terms))| {
            let terms_label = terms.join(", ");
            let files_label = allowed_files.join(", ");
            let rationale = if forbidden_files.is_empty() {
                format!("Matched '{terms_label}' in {files_label}.")
            } else {
                format!(
                    "Matched '{terms_label}' in {files_label}; kept protected files out of bounds."
                )
            };
            ProposedStep {
                title: step_title_from_goal(goal, &area, total, idx),
                intent: goal.trim().to_string(),
                allowed_files,
                forbidden_files: forbidden_files.clone(),
                verify_cmd: verify_cmd.clone(),
                rationale,
            }
        })
        .collect()
}

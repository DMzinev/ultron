//! Deterministic Goal Grounding & Focus Alignment analyzer (zero extra LLM calls).

use std::collections::BTreeSet;
use std::path::Path;

use globset::GlobSet;
use serde::{Deserialize, Serialize};
use ultron_core::{calculate_blast_radius, PosixPath, StructuralRule, SystemGraph, VisionDoc};

use crate::context::{
    compile_glob_set, detect_verify_command, extract_positive_keywords, has_glob_meta,
    token_matches_keyword, tokenize_identifier,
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

fn normalize_unique_pins(pinned_files: &[String]) -> Vec<String> {
    pinned_files
        .iter()
        .map(|p| PosixPath::new(p.trim()).as_str().to_string())
        .filter(|p| !p.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn collect_anchored_scope(
    graph: &SystemGraph,
    protected_set: &GlobSet,
    allowed_files: &[String],
    norm_pins: &[String],
) -> (BTreeSet<PosixPath>, bool, bool) {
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

    for pin in norm_pins {
        if !has_glob_meta(pin) {
            let p = PosixPath::new(pin);
            if graph.files.contains_key(&p) {
                anchored_set.insert(p);
            }
        }
    }

    (anchored_set, has_wildcard_only, protected_overlap)
}

fn suggest_files_for_goal(
    graph: &SystemGraph,
    protected_set: &GlobSet,
    anchored_set: &BTreeSet<PosixPath>,
    keywords: &[String],
) -> Vec<String> {
    let mut scored: Vec<(usize, String)> = Vec::new();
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
                    .flat_map(|s| {
                        tokenize_identifier(s.qualified_name.as_deref().unwrap_or(&s.name))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut hit = 0usize;
        for kw in keywords {
            if token_matches_keyword(&path_tokens, kw) {
                hit += 3;
            }
            if token_matches_keyword(&sym_tokens, kw) {
                hit += 2;
            }
        }
        if hit > 0 {
            scored.push((hit, path.as_str().to_string()));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().take(3).map(|(_, p)| p).collect()
}

fn collect_matched_symbols(
    graph: &SystemGraph,
    keywords: &[String],
    scan_files: &[PosixPath],
) -> Vec<String> {
    let mut matched = BTreeSet::new();
    for file in scan_files {
        let Some(syms) = graph.symbols.get(file) else {
            continue;
        };
        for sym in syms {
            let name = sym.qualified_name.as_deref().unwrap_or(&sym.name);
            let toks = tokenize_identifier(name);
            if keywords.iter().any(|kw| token_matches_keyword(&toks, kw)) {
                matched.insert(name.to_string());
            }
        }
    }
    matched.into_iter().take(6).collect()
}

fn build_grounding_reasons(
    anchored_len: usize,
    has_wildcard_only: bool,
    protected_overlap: bool,
    has_verify_cmd: bool,
    blast_radius_files: usize,
    matched_docs_len: usize,
) -> Vec<String> {
    let mut reasons = vec![if anchored_len == 0 {
        "No concrete repository files are pinned or scoped yet.".to_string()
    } else {
        format!("Anchored to {anchored_len} concrete repo file(s).")
    }];
    if has_wildcard_only {
        reasons.push(
            "Scope uses catch-all wildcard globs (`*`/`**`) instead of exact files.".to_string(),
        );
    }
    if protected_overlap {
        reasons.push("Target scope overlaps a protected path rule.".to_string());
    }
    reasons.push(if has_verify_cmd {
        "Executable test/build check is attached.".to_string()
    } else {
        "No executable test or build check (`verify_cmd`) configured.".to_string()
    });
    if blast_radius_files > 15 {
        reasons.push(format!(
            "Wide blast radius: {blast_radius_files} downstream/caller files affected."
        ));
    }
    if matched_docs_len > 0 {
        reasons.push(format!(
            "Grounded by {matched_docs_len} local reference doc(s)."
        ));
    }
    reasons
}

struct GroundingSignals {
    empty_graph_and_unanchored: bool,
    no_signals_found: bool,
    has_verify_cmd: bool,
    has_wildcard_only: bool,
    protected_overlap: bool,
    anchored_len: usize,
    has_suggestions: bool,
    has_symbols_or_docs: bool,
    blast_radius_files: usize,
}

fn classify_and_score_grounding(
    sig: &GroundingSignals,
) -> (GroundingLevel, u8, &'static str, &'static str) {
    let is_too_abstract = sig.empty_graph_and_unanchored
        || sig.no_signals_found
        || (sig.has_wildcard_only && !sig.has_verify_cmd);
    let level = if is_too_abstract {
        GroundingLevel::TooAbstract
    } else if sig.anchored_len > 0
        && sig.has_verify_cmd
        && !sig.has_wildcard_only
        && !sig.protected_overlap
        && sig.blast_radius_files <= 15
    {
        GroundingLevel::Concrete
    } else {
        GroundingLevel::NeedsFocus
    };

    let mut score: i32 = if sig.anchored_len > 0 {
        40
    } else if sig.has_suggestions {
        15
    } else {
        0
    };
    score += i32::from(sig.has_verify_cmd) * 25;
    score += i32::from(sig.has_symbols_or_docs) * 15;
    score += i32::from(!sig.has_wildcard_only) * 10;
    score += i32::from(!sig.protected_overlap && sig.blast_radius_files <= 15) * 10;

    let (label, rec) = match level {
        GroundingLevel::Concrete => (
            "Concrete & Focused",
            "Tightly grounded in real files and checks — ready for Plan or Build.",
        ),
        GroundingLevel::NeedsFocus => (
            "Needs Focus",
            if sig.has_suggestions {
                "Pin the suggested focus file(s) so the agent stays anchored before editing."
            } else if !sig.has_verify_cmd {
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
    (level, score.clamp(0, 100) as u8, label, rec)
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
    let norm_pins = normalize_unique_pins(pinned_files);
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
    let (anchored_set, has_wildcard_only, protected_overlap) =
        collect_anchored_scope(graph, &protected_set, allowed_files, &norm_pins);
    let keywords = extract_positive_keywords(trimmed_goal);
    let suggested_files = suggest_files_for_goal(graph, &protected_set, &anchored_set, &keywords);

    let sym_scan_files: Vec<PosixPath> = if !anchored_set.is_empty() {
        anchored_set.iter().cloned().collect()
    } else {
        suggested_files.iter().map(PosixPath::new).collect()
    };
    let matched_symbols = collect_matched_symbols(graph, &keywords, &sym_scan_files);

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
        blast_set.extend(calculate_blast_radius(graph, file).transitive_callers);
    }
    let blast_radius_files = blast_set.len();

    let reasons = build_grounding_reasons(
        anchored_set.len(),
        has_wildcard_only,
        protected_overlap,
        has_verify_cmd,
        blast_radius_files,
        matched_docs.len(),
    );
    let (level, score, label, recommendation) = classify_and_score_grounding(&GroundingSignals {
        empty_graph_and_unanchored: graph.files.is_empty() && anchored_set.is_empty(),
        no_signals_found: anchored_set.is_empty()
            && matched_symbols.is_empty()
            && matched_docs.is_empty(),
        has_verify_cmd,
        has_wildcard_only,
        protected_overlap,
        anchored_len: anchored_set.len(),
        has_suggestions: !suggested_files.is_empty(),
        has_symbols_or_docs: !matched_symbols.is_empty() || !matched_docs.is_empty(),
        blast_radius_files,
    });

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

//! Surgical context compiler with honest neighborhood baseline measurement.

use std::collections::BTreeSet;
use std::path::Path;

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use ultron_core::{PlanStep, PosixPath, SymbolRecord, SystemGraph, VisionDoc};

use crate::docs::DocSlice;
use crate::error::{HarnessError, Result};
pub use crate::renderers::SurgicalPacket;
use crate::renderers::{render_packet, PacketFormat};

/// Auto-detect repository verification command from standard project manifests.
pub fn detect_verify_command(repo_root: &Path) -> Option<String> {
    if repo_root.join("Cargo.toml").is_file() {
        Some("cargo test".to_string())
    } else if repo_root.join("pyproject.toml").is_file() || repo_root.join("pytest.ini").is_file() {
        Some("pytest".to_string())
    } else if repo_root.join("package.json").is_file() {
        Some("npm test".to_string())
    } else if repo_root.join("go.mod").is_file() {
        Some("go test ./...".to_string())
    } else {
        None
    }
}

pub(crate) fn normalize_glob_pattern(pattern: &str) -> String {
    pattern
        .trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string()
}

pub(crate) fn compile_glob_set(patterns: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for raw in patterns {
        let pat = normalize_glob_pattern(raw);
        if pat.is_empty() {
            continue;
        }
        let glob = GlobBuilder::new(&pat)
            .literal_separator(true)
            .build()
            .map_err(|e| HarnessError::InvalidGlob {
                pattern: raw.clone(),
                message: e.to_string(),
            })?;
        builder.add(glob);
    }
    builder.build().map_err(|e| HarnessError::InvalidGlob {
        pattern: patterns.join(","),
        message: e.to_string(),
    })
}

pub(crate) fn has_glob_meta(pattern: &str) -> bool {
    pattern.contains(['*', '?', '[', '{'])
}

pub(crate) fn tokenize_identifier(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for seg in input.split(|c: char| !c.is_ascii_alphanumeric()) {
        if seg.is_empty() {
            continue;
        }
        let chars: Vec<char> = seg.chars().collect();
        let mut start = 0usize;
        for i in 1..chars.len() {
            let prev = chars[i - 1];
            let cur = chars[i];
            let next_lower = chars.get(i + 1).is_some_and(|c| c.is_ascii_lowercase());
            if (prev.is_ascii_lowercase() && cur.is_ascii_uppercase())
                || (prev.is_ascii_uppercase() && cur.is_ascii_uppercase() && next_lower)
            {
                let piece: String = chars[start..i].iter().collect();
                if piece.len() >= 2 {
                    tokens.push(piece.to_ascii_lowercase());
                }
                start = i;
            }
        }
        let tail: String = chars[start..].iter().collect();
        if tail.len() >= 2 {
            tokens.push(tail.to_ascii_lowercase());
        }
    }
    tokens
}

pub(crate) fn token_matches_keyword(tokens: &[String], kw: &str) -> bool {
    tokens.iter().any(|tok| {
        tok == kw
            || (kw.len() >= 4 && tok.len() >= 4 && (tok.starts_with(kw) || kw.starts_with(tok)))
    })
}

pub(crate) fn extract_positive_keywords(goal: &str) -> Vec<String> {
    let lower = goal.to_ascii_lowercase();
    let positive_part = [
        "without breaking",
        "without touching",
        "do not touch",
        "don't touch",
        "except ",
        "avoid ",
    ]
    .iter()
    .filter_map(|marker| lower.find(marker))
    .min()
    .map(|idx| &lower[..idx])
    .unwrap_or(&lower);

    const STOPWORDS: &[&str] = &[
        "the",
        "and",
        "for",
        "with",
        "into",
        "from",
        "that",
        "this",
        "add",
        "fix",
        "update",
        "make",
        "clean",
        "things",
        "code",
        "file",
        "files",
        "change",
        "changes",
        "support",
        "implement",
        "build",
        "create",
        "remove",
        "refactor",
        "using",
        "need",
        "want",
    ];

    let mut keywords = Vec::new();
    for raw in positive_part.split(|c: char| !c.is_ascii_alphanumeric()) {
        if raw.len() >= 3 && !STOPWORDS.contains(&raw) && !keywords.contains(&raw.to_string()) {
            keywords.push(raw.to_string());
        }
    }
    keywords
}

fn resolve_target_files(
    graph: &SystemGraph,
    allowed_files: &[String],
) -> Result<BTreeSet<PosixPath>> {
    let matcher = compile_glob_set(allowed_files)?;
    let mut targets = BTreeSet::new();

    for file in graph.files.keys() {
        if matcher.is_match(file.as_str()) {
            targets.insert(file.clone());
        }
    }

    for raw in allowed_files {
        let norm = normalize_glob_pattern(raw);
        if !norm.is_empty() && !has_glob_meta(&norm) {
            targets.insert(PosixPath::new(norm));
        }
    }

    Ok(targets)
}

fn format_symbol_signature(
    file: &PosixPath,
    sym: &SymbolRecord,
    caller_count: Option<usize>,
) -> String {
    let name = sym.qualified_name.as_deref().unwrap_or(&sym.name);
    let sig_part = if let Some(ref sig) = sym.signature {
        let vis = if sig.is_public { "pub " } else { "" };
        let async_kw = if sig.is_async { "async " } else { "" };
        let params: Vec<String> = sig
            .parameters
            .iter()
            .map(|p| match (&p.type_annotation, &p.default_value) {
                (Some(t), Some(d)) => format!("{}: {} = {}", p.name, t, d),
                (Some(t), None) => format!("{}: {}", p.name, t),
                (None, Some(d)) => format!("{} = {}", p.name, d),
                (None, None) => p.name.clone(),
            })
            .collect();
        let ret = sig
            .return_type
            .as_deref()
            .map(|r| format!(" -> {r}"))
            .unwrap_or_default();
        format!("{vis}{async_kw}{name}({}){ret}", params.join(", "))
    } else {
        format!("{:?} {name}", sym.kind)
    };

    match caller_count {
        Some(c) => format!(
            "{}:L{}-{} | {} (cx={}, callers={})",
            file, sym.line_start, sym.line_end, sig_part, sym.cyclomatic_complexity, c
        ),
        None => format!(
            "{}:L{}-{} | {}",
            file, sym.line_start, sym.line_end, sig_part
        ),
    }
}

fn collect_signatures(
    graph: &SystemGraph,
    files: &[PosixPath],
    include_caller_meta: bool,
) -> Vec<String> {
    let mut out = Vec::new();
    for file in files {
        let caller_cnt = include_caller_meta.then(|| graph.immediate_callers(file).len());
        if let Some(syms) = graph.symbols.get(file) {
            for sym in syms {
                out.push(format_symbol_signature(file, sym, caller_cnt));
            }
        }
    }
    out
}

fn measure_markdown_tokens(packet: &SurgicalPacket) -> usize {
    render_packet(packet, PacketFormat::Markdown)
        .len()
        .div_ceil(4)
}

fn trim_to_budget(packet: &mut SurgicalPacket, budget: usize) {
    while measure_markdown_tokens(packet) > budget {
        if packet.dependency_signatures.pop().is_some() {
            continue;
        }
        if packet.doc_slices.pop().is_some() {
            continue;
        }
        if packet.caller_signatures.pop().is_some() {
            continue;
        }
        if packet.pinned_files.pop().is_some() {
            continue;
        }
        if packet.acceptance_criteria.pop().is_some() {
            continue;
        }
        if packet.non_goals.pop().is_some() {
            continue;
        }
        if packet.forbidden_files.pop().is_some() {
            continue;
        }
        if packet.structural_rules.pop().is_some() {
            continue;
        }
        if packet.target_signatures.pop().is_some() {
            continue;
        }
        if packet.prior_remediation.take().is_some() {
            continue;
        }
        if packet.human_feedback.take().is_some() {
            continue;
        }
        if packet.allowed_files.pop().is_some() {
            continue;
        }
        if !packet.step_intent.is_empty() {
            packet.step_intent.clear();
            continue;
        }
        if !packet.vision_summary.is_empty() {
            let new_len = packet.vision_summary.len() / 2;
            let boundary = packet
                .vision_summary
                .char_indices()
                .map(|(idx, _)| idx)
                .take_while(|&idx| idx <= new_len)
                .last()
                .unwrap_or(0);
            if boundary == 0 {
                packet.vision_summary.clear();
            } else {
                packet.vision_summary.truncate(boundary);
            }
            continue;
        }
        break;
    }
}

/// Compile a token-budgeted surgical context packet with honest blast-radius neighborhood baseline.
pub fn compile_surgical_context(
    repo_root: &Path,
    graph: &SystemGraph,
    vision: &VisionDoc,
    step: &PlanStep,
) -> Result<SurgicalPacket> {
    compile_surgical_context_with_focus(repo_root, graph, vision, step, &[], &[])
}

/// Compile a token-budgeted surgical context packet enriched with read-only pinned focus paths and `.ultron/docs` slices.
pub fn compile_surgical_context_with_focus(
    repo_root: &Path,
    graph: &SystemGraph,
    vision: &VisionDoc,
    step: &PlanStep,
    pinned_files: &[String],
    doc_slices: &[DocSlice],
) -> Result<SurgicalPacket> {
    let target_set = resolve_target_files(graph, &step.allowed_files)?;

    let mut caller_set = BTreeSet::new();
    let mut dep_set = BTreeSet::new();
    for target in &target_set {
        for caller in graph.immediate_callers(target) {
            if !target_set.contains(&caller) {
                caller_set.insert(caller);
            }
        }
        for dep in graph.immediate_dependencies(target) {
            if !target_set.contains(&dep) {
                dep_set.insert(dep);
            }
        }
    }

    // Honest neighborhood baseline: strictly target_files ∪ immediate_callers ∪ immediate_dependencies.
    let mut neighborhood_files = BTreeSet::new();
    neighborhood_files.extend(target_set.iter().cloned());
    neighborhood_files.extend(caller_set.iter().cloned());
    neighborhood_files.extend(dep_set.iter().cloned());

    let mut baseline_chars = 0usize;
    for file in &neighborhood_files {
        let abs = repo_root.join(file.to_path_buf());
        if let Ok(content) = std::fs::read_to_string(&abs) {
            baseline_chars += content.chars().count();
        }
    }
    let neighborhood_baseline_tokens = baseline_chars.div_ceil(4);

    let target_list: Vec<PosixPath> = target_set.into_iter().collect();

    // Prioritize callers by their own blast-radius caller count descending.
    let mut caller_list: Vec<PosixPath> = caller_set.iter().cloned().collect();
    caller_list.sort_by(|a, b| {
        graph
            .immediate_callers(b)
            .len()
            .cmp(&graph.immediate_callers(a).len())
            .then_with(|| a.cmp(b))
    });

    // Exclude files already shown as callers from dependency_signatures to avoid duplicate lines.
    let dep_list: Vec<PosixPath> = dep_set
        .into_iter()
        .filter(|d| !caller_set.contains(d))
        .collect();

    let prior_remediation = step.last_gate.as_ref().and_then(|verdict| {
        if verdict.passed {
            return None;
        }
        let mut parts = Vec::new();
        if !verdict.blocking_reasons.is_empty() {
            parts.push(format!(
                "Blocking reasons: {}",
                verdict.blocking_reasons.join("; ")
            ));
        }
        if !verdict.remediation_advice.trim().is_empty() {
            parts.push(format!("Advice: {}", verdict.remediation_advice));
        }
        (!parts.is_empty()).then(|| parts.join("\n"))
    });

    let verify_cmd = step
        .verify_cmd
        .clone()
        .or_else(|| detect_verify_command(repo_root));

    let norm_pinned: Vec<String> = pinned_files
        .iter()
        .map(|p| PosixPath::new(p.trim()).as_str().to_string())
        .filter(|p| !p.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let rendered_slices: Vec<String> = doc_slices
        .iter()
        .map(|s| format!("### {} — {}\n{}", s.doc_path, s.heading, s.content.trim()))
        .collect();

    let mut packet = SurgicalPacket {
        step_id: step.id.clone(),
        step_title: step.title.clone(),
        step_intent: step.intent.clone(),
        vision_summary: vision.summary.clone(),
        non_goals: vision.non_goals.clone(),
        structural_rules: vision.rules.clone(),
        allowed_files: step.allowed_files.clone(),
        forbidden_files: step.forbidden_files.clone(),
        acceptance_criteria: step.acceptance_criteria.clone(),
        verify_cmd,
        prior_remediation,
        human_feedback: step.human_feedback.clone(),
        pinned_files: norm_pinned,
        doc_slices: rendered_slices,
        target_signatures: collect_signatures(graph, &target_list, true),
        caller_signatures: collect_signatures(graph, &caller_list, false),
        dependency_signatures: collect_signatures(graph, &dep_list, false),
        packet_tokens: 0,
        neighborhood_baseline_tokens,
        compression_pct: 0.0,
    };

    if step.token_budget > 0 {
        trim_to_budget(&mut packet, step.token_budget);
    }
    packet.packet_tokens = measure_markdown_tokens(&packet);
    packet.compression_pct = if neighborhood_baseline_tokens > 0 {
        let saved = neighborhood_baseline_tokens as f64 - packet.packet_tokens as f64;
        (saved / neighborhood_baseline_tokens as f64) * 100.0
    } else {
        0.0
    };

    Ok(packet)
}

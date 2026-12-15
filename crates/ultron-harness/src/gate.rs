//! Deterministic pre-write / pre-merge guardrail gate engine.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::process::Command;

use globset::GlobSet;
use ultron_core::{
    would_create_cycle, DependencyEdge, EdgeKind, GateVerdict, Language, PlanStep, PosixPath,
    Signature, StructuralRule, SymbolRecord, SystemGraph, VisionDoc,
};
use ultron_parser::{parse_source, CrossFileResolver};

use crate::abstraction::{
    analyze_diff_abstraction_from_parsed, is_test_path, AbstractionLevel, PatchedAstFile,
};
use crate::context::{compile_glob_set, detect_verify_command};
use crate::diff::{
    apply_patch_in_memory, clear_outgoing_edges, extract_file_patch, is_file_deleted_in_diff,
    is_supported_ast_language, load_head_file_content, parse_unified_diff,
};
use crate::error::Result;

const VISION_MD_PATH: &str = ".ultron/vision.md";

/// Options controlling heuristic strictness, verification command execution, and diff mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateOptions {
    pub strict_heuristics: bool,
    pub run_verify_cmd: bool,
    pub verify_timeout_secs: u64,
    pub diff_already_applied: bool,
}

impl Default for GateOptions {
    fn default() -> Self {
        Self {
            strict_heuristics: false,
            run_verify_cmd: false,
            verify_timeout_secs: 120,
            diff_already_applied: false,
        }
    }
}

fn is_public_symbol(sym: &SymbolRecord) -> bool {
    sym.is_exported || sym.signature.as_ref().is_some_and(|s| s.is_public)
}

fn signatures_incompatible(old_sig: &Signature, new_sig: &Signature) -> bool {
    if old_sig.is_public && !new_sig.is_public {
        return true;
    }
    if old_sig.is_async != new_sig.is_async {
        return true;
    }
    if new_sig.min_args() > old_sig.min_args() {
        return true;
    }
    match (old_sig.max_args(), new_sig.max_args()) {
        (Some(o), Some(n)) if n < o => return true,
        (None, Some(_)) => return true,
        _ => {}
    }
    if old_sig.return_type != new_sig.return_type {
        return true;
    }
    let shared = old_sig.min_args().min(new_sig.min_args());
    for i in 0..shared {
        if old_sig.parameters[i].type_annotation != new_sig.parameters[i].type_annotation {
            return true;
        }
    }
    false
}

fn detect_python_except_pass(
    file: &PosixPath,
    lines: &[(usize, &str)],
    idx: usize,
    line_no: usize,
    trimmed: &str,
) -> Option<String> {
    if trimmed.starts_with("except")
        && (trimmed.ends_with(": pass") || trimmed.ends_with(":pass") || trimmed.ends_with(": ..."))
    {
        return Some(format!(
            "Silent error suppression in '{file}' line {line_no}: `{trimmed}`"
        ));
    }

    let is_broad_except = trimmed == "except:"
        || (trimmed.starts_with("except ")
            && trimmed.ends_with(':')
            && (trimmed.contains("Exception") || trimmed.contains("BaseException")));
    if !is_broad_except {
        return None;
    }
    let next_non_empty = lines[idx + 1..]
        .iter()
        .map(|(_, t)| t.trim())
        .find(|t| !t.is_empty() && !t.starts_with('#'));
    matches!(next_non_empty, Some("pass" | "...")).then(|| {
        format!("Silent error suppression in '{file}' line {line_no}: `{trimmed} pass`")
    })
}

fn detect_empty_catch_block(
    file: &PosixPath,
    lines: &[(usize, &str)],
    idx: usize,
    line_no: usize,
    trimmed: &str,
) -> Option<String> {
    if !trimmed.starts_with("catch") && !trimmed.contains("} catch") {
        return None;
    }
    let open_idx = trimmed.find('{')?;
    let after_open = trimmed[open_idx + 1..].trim();
    if let Some(close_idx) = after_open.find('}') {
        return after_open[..close_idx]
            .trim()
            .is_empty()
            .then(|| format!("Empty catch block in '{file}' line {line_no}: `{trimmed}`"));
    }
    if !after_open.is_empty() {
        return None;
    }
    let next_non_empty = lines[idx + 1..]
        .iter()
        .map(|(_, t)| t.trim())
        .find(|t| !t.is_empty() && !t.starts_with("//"));
    (next_non_empty == Some("}"))
        .then(|| format!("Empty catch block in '{file}' line {line_no}: `{trimmed}`"))
}

fn detect_silent_error_suppression(added_lines: &[(PosixPath, usize, String)]) -> Vec<String> {
    let mut by_file: BTreeMap<&PosixPath, Vec<(usize, &str)>> = BTreeMap::new();
    for (file, line_no, text) in added_lines {
        by_file
            .entry(file)
            .or_default()
            .push((*line_no, text.as_str()));
    }

    let mut findings = Vec::new();
    for (file, lines) in by_file {
        for (idx, (line_no, raw)) in lines.iter().enumerate() {
            let trimmed = raw.trim();
            if let Some(msg) = detect_python_except_pass(file, &lines, idx, *line_no, trimmed) {
                findings.push(msg);
                continue;
            }
            if let Some(msg) = detect_empty_catch_block(file, &lines, idx, *line_no, trimmed) {
                findings.push(msg);
            }
        }
    }

    findings
}

fn run_verification_command(
    repo_root: &Path,
    cmd: &str,
    timeout_secs: u64,
) -> Result<(Option<i32>, String, bool)> {
    let mut command = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", cmd]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", cmd]);
        c
    };
    command.current_dir(repo_root);

    let out = crate::runner::run_process_with_timeout(command, None, timeout_secs, |_| {})?;
    let mut combined = out.stdout;
    if !combined.is_empty() && !out.stderr.is_empty() {
        combined.push('\n');
    }
    combined.push_str(&out.stderr);

    let tail = crate::runner::tail_output(&combined);
    Ok((out.exit_code, tail, out.timed_out))
}

fn check_boundaries(
    touched_files: &[PosixPath],
    protected_set: &GlobSet,
    forbidden_set: &GlobSet,
    allowed_set: &GlobSet,
    blocking_reasons: &mut Vec<String>,
) {
    for file in touched_files {
        let s = file.as_str();
        if s == VISION_MD_PATH {
            blocking_reasons.push(format!(
                "Protected vision file '{VISION_MD_PATH}' cannot be modified during a step."
            ));
        } else if protected_set.is_match(s) || forbidden_set.is_match(s) {
            blocking_reasons.push(format!(
                "File '{file}' matches a protected or forbidden path rule."
            ));
        } else if !allowed_set.is_match(s) {
            blocking_reasons.push(format!("File '{file}' is outside step allowed_files."));
        }
    }
}

fn load_base_symbols_for_applied_diff(
    repo_root: &Path,
    graph: &SystemGraph,
    file: &PosixPath,
    lang: Language,
) -> Vec<SymbolRecord> {
    if let Some(base_src) = load_head_file_content(repo_root, file) {
        if let Ok(extracted) = parse_source(file, &base_src, lang) {
            return extracted.symbols;
        }
    }

    let has_head = crate::worktree::run_git(repo_root, &["rev-parse", "--verify", "HEAD"])
        .is_ok_and(|o| o.status.success());
    if has_head {
        Vec::new()
    } else {
        graph.symbols.get(file).cloned().unwrap_or_default()
    }
}

struct CompiledVisionRules {
    protected_set: GlobSet,
    forbidden_set: GlobSet,
    allowed_set: GlobSet,
    forbid_rules: Vec<(String, GlobSet, GlobSet)>,
    max_complexity_limit: Option<u32>,
}

fn compile_vision_rules(vision: &VisionDoc, step: &PlanStep) -> Result<CompiledVisionRules> {
    let mut protected_patterns = Vec::new();
    let mut forbid_rules: Vec<(String, GlobSet, GlobSet)> = Vec::new();
    let mut max_complexity_limit: Option<u32> = None;

    for rule in &vision.rules {
        match rule {
            StructuralRule::ProtectedPath(p) => protected_patterns.push(p.clone()),
            StructuralRule::ForbidImport { from, to } => {
                let from_set = compile_glob_set(std::slice::from_ref(from))?;
                let to_set = compile_glob_set(std::slice::from_ref(to))?;
                forbid_rules.push((format!("{from} -> {to}"), from_set, to_set));
            }
            StructuralRule::MaxComplexity(limit) => {
                max_complexity_limit =
                    Some(max_complexity_limit.map_or(*limit, |cur| cur.min(*limit)));
            }
        }
    }

    Ok(CompiledVisionRules {
        protected_set: compile_glob_set(&protected_patterns)?,
        forbidden_set: compile_glob_set(&step.forbidden_files)?,
        allowed_set: compile_glob_set(&step.allowed_files)?,
        forbid_rules,
        max_complexity_limit,
    })
}

fn count_added_diff_lines(patch: &str) -> usize {
    patch
        .lines()
        .filter(|l| l.starts_with('+') && !l.starts_with("+++ "))
        .count()
}

fn collect_gate_parsed_files(
    repo_root: &Path,
    graph: &SystemGraph,
    diff_text: &str,
    touched_files: &[PosixPath],
    diff_already_applied: bool,
    working_graph: &mut SystemGraph,
) -> Result<(
    Vec<PatchedAstFile>,
    HashMap<PosixPath, String>,
    Vec<(String, usize)>,
)> {
    let mut ast_files = Vec::new();
    let mut src_map = HashMap::new();
    let mut new_non_test_files = Vec::new();

    for file in touched_files {
        let lang = file
            .extension()
            .map(Language::from_extension)
            .unwrap_or(Language::Unknown);
        let deleted = is_file_deleted_in_diff(diff_text, file);
        let patch = extract_file_patch(diff_text, file);

        if deleted {
            let old_syms = if diff_already_applied && is_supported_ast_language(lang) {
                load_base_symbols_for_applied_diff(repo_root, graph, file, lang)
            } else {
                graph.symbols.get(file).cloned().unwrap_or_default()
            };
            clear_outgoing_edges(working_graph, file);
            working_graph.symbols.remove(file);
            working_graph.files.remove(file);
            ast_files.push(PatchedAstFile {
                file: file.clone(),
                lang,
                base_syms: old_syms,
                base_edges: Vec::new(),
                new_src: String::new(),
                new_syms: Vec::new(),
                new_edges: Vec::new(),
            });
            continue;
        }

        let head_src = diff_already_applied
            .then(|| load_head_file_content(repo_root, file))
            .flatten();
        let abs_path = repo_root.join(file.to_path_buf());
        let disk_src = std::fs::read_to_string(&abs_path).ok();
        let is_added = patch
            .as_deref()
            .is_some_and(|p| p.contains("--- /dev/null") || p.contains("--- dev/null"))
            || (diff_already_applied && head_src.is_none())
            || (!diff_already_applied && disk_src.is_none());

        if !is_supported_ast_language(lang) {
            if is_added && !is_test_path(file) {
                if let Some(ref p) = patch {
                    new_non_test_files.push((file.as_str().to_string(), count_added_diff_lines(p)));
                }
            }
            continue;
        }

        let patched_content = if diff_already_applied {
            match disk_src {
                Some(content) => content,
                None => continue,
            }
        } else {
            let Some(file_patch) = patch else {
                continue;
            };
            let base_content = disk_src.unwrap_or_default();
            apply_patch_in_memory(&base_content, &file_patch)?
        };

        if is_added && !is_test_path(file) {
            new_non_test_files.push((file.as_str().to_string(), patched_content.lines().count()));
        }

        let old_syms = if diff_already_applied {
            load_base_symbols_for_applied_diff(repo_root, graph, file, lang)
        } else {
            graph.symbols.get(file).cloned().unwrap_or_default()
        };

        let extracted = parse_source(file, &patched_content, lang)?;
        clear_outgoing_edges(working_graph, file);
        working_graph.add_file(extracted.record);
        working_graph
            .symbols
            .insert(file.clone(), extracted.symbols.clone());
        src_map.insert(file.clone(), patched_content.clone());
        ast_files.push(PatchedAstFile {
            file: file.clone(),
            lang,
            base_syms: old_syms,
            base_edges: Vec::new(),
            new_src: patched_content,
            new_syms: extracted.symbols,
            new_edges: extracted.edges,
        });
    }

    Ok((ast_files, src_map, new_non_test_files))
}

fn check_breaking_signatures_for_file(
    graph: &SystemGraph,
    file: &PosixPath,
    allowed_set: &GlobSet,
    base_syms: &[SymbolRecord],
    new_syms: &[SymbolRecord],
    heuristic_findings: &mut Vec<String>,
) {
    let out_of_scope_callers: Vec<String> = graph
        .immediate_callers(file)
        .into_iter()
        .filter(|c| c != file && !allowed_set.is_match(c.as_str()))
        .map(|c| c.to_string())
        .collect();
    if out_of_scope_callers.is_empty() {
        return;
    }
    let caller_list = out_of_scope_callers.join(", ");
    for old_sym in base_syms.iter().filter(|s| is_public_symbol(s)) {
        let matched_new = new_syms.iter().find(|ns| {
            ns.kind == old_sym.kind
                && ns.name == old_sym.name
                && ns.qualified_name == old_sym.qualified_name
        });
        match matched_new {
            None => {
                heuristic_findings.push(format!(
                    "Breaking public signature: '{}' in '{}' was removed while referenced by out-of-scope caller(s): {}.",
                    old_sym.name, file, caller_list
                ));
            }
            Some(new_sym) => {
                let broken = match (&old_sym.signature, &new_sym.signature) {
                    (Some(old_sig), Some(new_sig)) => signatures_incompatible(old_sig, new_sig),
                    _ => !is_public_symbol(new_sym),
                };
                if broken {
                    heuristic_findings.push(format!(
                        "Breaking public signature: '{}' in '{}' changed incompatibly while referenced by out-of-scope caller(s): {}.",
                        old_sym.name, file, caller_list
                    ));
                }
            }
        }
    }
}

fn check_ast_rules_for_file(
    graph: &SystemGraph,
    working_graph: &mut SystemGraph,
    entry: &PatchedAstFile,
    rules: &CompiledVisionRules,
    blocking_reasons: &mut Vec<String>,
    heuristic_findings: &mut Vec<String>,
) -> usize {
    let mut new_cycles = 0usize;
    if let Some(limit) = rules.max_complexity_limit {
        for sym in &entry.new_syms {
            if sym.cyclomatic_complexity > limit {
                blocking_reasons.push(format!(
                    "Max complexity limit exceeded in '{}::{}': cyclomatic complexity {} > max {}.",
                    entry.file, sym.name, sym.cyclomatic_complexity, limit
                ));
            }
        }
    }

    for edge in &entry.new_edges {
        let resolved_target =
            CrossFileResolver::resolve_target(&entry.file, &edge.target, working_graph);
        let rule_target = resolved_target.as_ref().unwrap_or(&edge.target);
        let rule_target_str = rule_target
            .as_str()
            .strip_prefix("@rel:")
            .unwrap_or(rule_target.as_str());

        for (rule_label, from_set, to_set) in &rules.forbid_rules {
            if from_set.is_match(entry.file.as_str()) && to_set.is_match(rule_target_str) {
                blocking_reasons.push(format!(
                    "Forbidden import rule ({rule_label}) violated: '{}' imports '{}'.",
                    entry.file, rule_target_str
                ));
            }
        }

        if let Some(ref target_file) = resolved_target {
            if target_file != &entry.file
                && would_create_cycle(working_graph, &entry.file, target_file)
            {
                new_cycles += 1;
                blocking_reasons.push(format!(
                    "Circular dependency detected: '{}' -> '{}' introduces an import cycle.",
                    entry.file, target_file
                ));
            }
            if target_file != &entry.file {
                working_graph.add_edge(DependencyEdge::new(
                    entry.file.clone(),
                    target_file.clone(),
                    EdgeKind::Imports,
                ));
            }
        } else if CrossFileResolver::is_likely_internal_import(
            &entry.file,
            &edge.target,
            working_graph,
        ) {
            heuristic_findings.push(format!(
                "Possible phantom internal import in '{}': '{}' does not resolve to an indexed project file.",
                entry.file, edge.target
            ));
        }
    }

    check_breaking_signatures_for_file(
        graph,
        &entry.file,
        &rules.allowed_set,
        &entry.base_syms,
        &entry.new_syms,
        heuristic_findings,
    );
    new_cycles
}

/// Evaluate a candidate unified diff against Vision Lock, file boundaries, AST structural rules,
/// optional verification command, and heuristic quality checks.
pub fn evaluate_diff_gate(
    repo_root: &Path,
    graph: &SystemGraph,
    vision: &VisionDoc,
    step: &PlanStep,
    diff_text: &str,
    opts: &GateOptions,
) -> Result<GateVerdict> {
    let parsed = parse_unified_diff(diff_text);
    let touched_files = parsed.touched_files.clone();

    let mut blocking_reasons: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut heuristic_findings: Vec<String> = Vec::new();

    if !vision.locked {
        blocking_reasons.push(
            "Vision is unlocked; lock .ultron/vision.md before executing or gating steps."
                .to_string(),
        );
    }
    if vision.dirty {
        blocking_reasons.push(
            "Vision file .ultron/vision.md was modified while locked (dirty); re-verify and lock before continuing."
                .to_string(),
        );
    }

    let rules = compile_vision_rules(vision, step)?;
    check_boundaries(
        &touched_files,
        &rules.protected_set,
        &rules.forbidden_set,
        &rules.allowed_set,
        &mut blocking_reasons,
    );

    let mut working_graph = graph.clone();
    let (ast_files, src_map, new_non_test_files) = collect_gate_parsed_files(
        repo_root,
        graph,
        diff_text,
        &touched_files,
        opts.diff_already_applied,
        &mut working_graph,
    )?;

    let mut detected_new_cycles = 0usize;
    for entry in &ast_files {
        detected_new_cycles += check_ast_rules_for_file(
            graph,
            &mut working_graph,
            entry,
            &rules,
            &mut blocking_reasons,
            &mut heuristic_findings,
        );
    }

    heuristic_findings.extend(detect_silent_error_suppression(&parsed.added_lines));

    let net_lines_added = parsed.added_lines_count as i32 - parsed.deleted_lines_count as i32;
    let first_touched = touched_files.first().map(PosixPath::as_str);
    let abstraction_report = analyze_diff_abstraction_from_parsed(
        repo_root,
        graph,
        &working_graph,
        &ast_files,
        &src_map,
        &new_non_test_files,
        net_lines_added,
        detected_new_cycles,
        first_touched,
    );
    if abstraction_report.level == AbstractionLevel::OverAbstracted {
        heuristic_findings.push(format!(
            "Over-abstracted diff: {}",
            abstraction_report.summary
        ));
    }

    if opts.strict_heuristics {
        blocking_reasons.extend(heuristic_findings);
    } else {
        warnings.extend(heuristic_findings);
    }

    let mut verify_exit_code = None;
    let mut verify_output_tail = String::new();
    if opts.run_verify_cmd {
        if let Some(cmd) = step
            .verify_cmd
            .clone()
            .or_else(|| detect_verify_command(repo_root))
        {
            let (code, tail, timed_out) =
                run_verification_command(repo_root, &cmd, opts.verify_timeout_secs)?;
            verify_exit_code = code;
            verify_output_tail = tail;
            if timed_out {
                blocking_reasons.push(format!(
                    "Verification command '{cmd}' timed out after {}s.",
                    opts.verify_timeout_secs
                ));
            } else if code != Some(0) {
                blocking_reasons.push(format!(
                    "Verification command '{cmd}' failed with exit code {:?}.",
                    code
                ));
            }
        }
    }

    let passed = blocking_reasons.is_empty();
    let remediation_advice = if passed {
        String::new()
    } else {
        format!(
            "Resolve the following blocking guardrail violation(s):\n- {}",
            blocking_reasons.join("\n- ")
        )
    };

    Ok(GateVerdict {
        passed,
        blocking_reasons,
        warnings,
        touched_files,
        verify_exit_code,
        verify_output_tail,
        remediation_advice,
    })
}

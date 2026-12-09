//! Deterministic pre-write / pre-merge guardrail gate engine.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use globset::GlobSet;
use petgraph::visit::EdgeRef;
use ultron_core::{
    would_create_cycle, DependencyEdge, EdgeKind, GateVerdict, Language, PlanStep, PosixPath,
    Signature, StructuralRule, SymbolRecord, SystemGraph, VisionDoc,
};
use ultron_parser::parse_source;

use crate::context::{compile_glob_set, detect_verify_command};
use crate::diff::{
    apply_patch_in_memory, extract_file_patch, is_file_deleted_in_diff, parse_unified_diff,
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

pub(crate) fn is_supported_ast_language(lang: Language) -> bool {
    matches!(
        lang,
        Language::Rust
            | Language::Python
            | Language::TypeScript
            | Language::JavaScript
            | Language::Go
            | Language::Java
            | Language::C
            | Language::Cpp
            | Language::Sql
    )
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

fn strip_extension(path: &str) -> &str {
    match path.rsplit_once('.') {
        Some((stem, ext)) if !ext.contains('/') => stem,
        _ => path,
    }
}

fn resolve_import_target(
    source_file: &PosixPath,
    raw_target: &PosixPath,
    graph: &SystemGraph,
) -> Option<PosixPath> {
    let raw = raw_target.as_str();
    if graph.files.contains_key(raw_target) {
        return Some(raw_target.clone());
    }

    // Relative import normalization (e.g. `./foo`, `../db/client`, or Python `.foo` -> `/foo.py`).
    if raw.starts_with("./") || raw.starts_with("../") || raw.starts_with('/') {
        let rel = raw.strip_prefix('/').unwrap_or(raw);
        let joined = resolve_relative_posix(source_file, rel);
        if graph.files.contains_key(&joined) {
            return Some(joined);
        }
        for ext in [
            "rs", "py", "ts", "tsx", "js", "jsx", "go", "java", "c", "cpp", "h", "hpp",
        ] {
            let with_ext = PosixPath::new(format!("{}.{}", joined.as_str(), ext));
            if graph.files.contains_key(&with_ext) {
                return Some(with_ext);
            }
        }
        for suffix in ["mod.rs", "__init__.py", "index.ts", "index.js"] {
            let idx = PosixPath::new(format!("{}/{}", joined.as_str(), suffix));
            if graph.files.contains_key(&idx) {
                return Some(idx);
            }
        }
    }

    // Segment-bounded suffix / stem matching across indexed files.
    let raw_stem = strip_extension(raw);
    let mut matches: Vec<&PosixPath> = graph
        .files
        .keys()
        .filter(|candidate| {
            let c = candidate.as_str();
            let c_stem = strip_extension(c);
            c == raw
                || c.ends_with(&format!("/{raw}"))
                || c_stem == raw_stem
                || c_stem.ends_with(&format!("/{raw_stem}"))
        })
        .collect();
    matches.sort();
    if let Some(first) = matches.first() {
        return Some((*first).clone());
    }

    // Symbol-level module resolution (e.g. `use crate::module::symbol;` -> `module.rs`).
    if let Some((parent_mod, sym_name)) = raw_stem.rsplit_once('/') {
        let mut sym_matches: Vec<&PosixPath> = graph
            .files
            .keys()
            .filter(|candidate| {
                let c_stem = strip_extension(candidate.as_str());
                let mod_ok = c_stem == parent_mod || c_stem.ends_with(&format!("/{parent_mod}"));
                mod_ok
                    && graph
                        .symbols
                        .get(*candidate)
                        .is_some_and(|syms| syms.iter().any(|s| s.name == sym_name))
            })
            .collect();
        sym_matches.sort();
        if let Some(first) = sym_matches.first() {
            return Some((*first).clone());
        }
    }

    None
}

fn is_likely_internal_import(
    source_file: &PosixPath,
    raw_target: &PosixPath,
    graph: &SystemGraph,
) -> bool {
    let raw = raw_target.as_str();
    if raw.starts_with("./") || raw.starts_with("../") || raw.starts_with('/') {
        return true;
    }

    let first_seg = strip_extension(raw).split('/').next().unwrap_or("");
    if first_seg.is_empty() {
        return false;
    }

    let internal_roots: BTreeSet<&str> = graph
        .files
        .keys()
        .filter_map(|f| {
            let s = f.as_str();
            s.contains('/').then(|| s.split('/').next().unwrap_or(""))
        })
        .filter(|s| !s.is_empty())
        .collect();

    if internal_roots.contains(first_seg) {
        return true;
    }

    // Also treat sibling directory imports under the source's root as internal.
    if let Some(src_root) = source_file.as_str().split('/').next() {
        if src_root == first_seg && source_file.as_str().contains('/') {
            return true;
        }
    }

    false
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

            // Python single-line `except: pass` / `except Exception: pass`
            if trimmed.starts_with("except")
                && (trimmed.ends_with(": pass")
                    || trimmed.ends_with(":pass")
                    || trimmed.ends_with(": ..."))
            {
                findings.push(format!(
                    "Silent error suppression in '{file}' line {line_no}: `{trimmed}`"
                ));
                continue;
            }

            // Python multi-line `except:` / `except Exception:` followed by `pass`
            let is_broad_except = trimmed == "except:"
                || (trimmed.starts_with("except ")
                    && trimmed.ends_with(':')
                    && (trimmed.contains("Exception") || trimmed.contains("BaseException")));
            if is_broad_except {
                let next_non_empty = lines[idx + 1..]
                    .iter()
                    .map(|(_, t)| t.trim())
                    .find(|t| !t.is_empty() && !t.starts_with('#'));
                if matches!(next_non_empty, Some("pass" | "...")) {
                    findings.push(format!(
                        "Silent error suppression in '{file}' line {line_no}: `{trimmed} pass`"
                    ));
                    continue;
                }
            }

            // Empty `catch {}` / `catch (...) {}` (single-line or multi-line)
            if trimmed.starts_with("catch") || trimmed.contains("} catch") {
                if let Some(open_idx) = trimmed.find('{') {
                    let after_open = trimmed[open_idx + 1..].trim();
                    if let Some(close_idx) = after_open.find('}') {
                        if after_open[..close_idx].trim().is_empty() {
                            findings.push(format!(
                                "Empty catch block in '{file}' line {line_no}: `{trimmed}`"
                            ));
                        }
                    } else if after_open.is_empty() {
                        let next_non_empty = lines[idx + 1..]
                            .iter()
                            .map(|(_, t)| t.trim())
                            .find(|t| !t.is_empty() && !t.starts_with("//"));
                        if next_non_empty == Some("}") {
                            findings.push(format!(
                                "Empty catch block in '{file}' line {line_no}: `{trimmed}`"
                            ));
                        }
                    }
                }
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

    let mut child = command
        .current_dir(repo_root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let start = Instant::now();
    let timeout = Duration::from_secs(timeout_secs.max(1));
    let mut timed_out = false;

    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if start.elapsed() >= timeout {
            timed_out = true;
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(25));
    };

    let mut combined = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let mut buf = String::new();
        let _ = stdout.read_to_string(&mut buf);
        combined.push_str(&buf);
    }
    if let Some(mut stderr) = child.stderr.take() {
        let mut buf = String::new();
        let _ = stderr.read_to_string(&mut buf);
        if !combined.is_empty() && !buf.is_empty() {
            combined.push('\n');
        }
        combined.push_str(&buf);
    }

    let tail = crate::runner::tail_output(&combined);

    let exit_code = status.and_then(|s| s.code());
    Ok((exit_code, tail, timed_out))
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

pub(crate) fn load_head_file_content(repo_root: &Path, file: &PosixPath) -> Option<String> {
    let out =
        crate::worktree::run_git(repo_root, &["show", &format!("HEAD:{}", file.as_str())]).ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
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

fn clear_outgoing_edges(graph: &mut SystemGraph, file: &PosixPath) {
    if let Some(&idx) = graph.node_indices.get(file) {
        let outgoing: Vec<_> = graph
            .graph
            .edges_directed(idx, petgraph::Direction::Outgoing)
            .map(|e| e.id())
            .collect();
        for eid in outgoing {
            graph.graph.remove_edge(eid);
        }
    }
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

    // 1. Fail-closed Vision Lock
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

    // 2. Globset Boundary Rules (forbidden/protected/vision.md always override allowed_files)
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

    let protected_set = compile_glob_set(&protected_patterns)?;
    let forbidden_set = compile_glob_set(&step.forbidden_files)?;
    let allowed_set = compile_glob_set(&step.allowed_files)?;

    check_boundaries(
        &touched_files,
        &protected_set,
        &forbidden_set,
        &allowed_set,
        &mut blocking_reasons,
    );

    // 3. AST re-parse for structural & heuristic analysis
    let mut working_graph = graph.clone();
    let mut patched_files: HashMap<PosixPath, (Vec<SymbolRecord>, Vec<DependencyEdge>)> =
        HashMap::new();
    let mut base_symbols_map: HashMap<PosixPath, Vec<SymbolRecord>> = HashMap::new();

    for file in &touched_files {
        let lang = file
            .extension()
            .map(Language::from_extension)
            .unwrap_or(Language::Unknown);

        if is_file_deleted_in_diff(diff_text, file) {
            let old_syms = if opts.diff_already_applied && is_supported_ast_language(lang) {
                load_base_symbols_for_applied_diff(repo_root, graph, file, lang)
            } else {
                graph.symbols.get(file).cloned().unwrap_or_default()
            };
            base_symbols_map.insert(file.clone(), old_syms);
            clear_outgoing_edges(&mut working_graph, file);
            working_graph.symbols.remove(file);
            working_graph.files.remove(file);
            patched_files.insert(file.clone(), (Vec::new(), Vec::new()));
            continue;
        }

        let patched_content = if opts.diff_already_applied {
            let abs_path = repo_root.join(file.to_path_buf());
            match std::fs::read_to_string(&abs_path) {
                Ok(content) => content,
                Err(_) => continue,
            }
        } else {
            let Some(file_patch) = extract_file_patch(diff_text, file) else {
                continue;
            };
            let abs_path = repo_root.join(file.to_path_buf());
            let base_content = std::fs::read_to_string(&abs_path).unwrap_or_default();
            apply_patch_in_memory(&base_content, &file_patch)?
        };

        if !is_supported_ast_language(lang) {
            continue;
        }

        let old_syms = if opts.diff_already_applied {
            load_base_symbols_for_applied_diff(repo_root, graph, file, lang)
        } else {
            graph.symbols.get(file).cloned().unwrap_or_default()
        };
        base_symbols_map.insert(file.clone(), old_syms);

        let extracted = parse_source(file, &patched_content, lang)?;
        clear_outgoing_edges(&mut working_graph, file);
        working_graph.add_file(extracted.record);
        working_graph
            .symbols
            .insert(file.clone(), extracted.symbols.clone());
        patched_files.insert(file.clone(), (extracted.symbols, extracted.edges));
    }

    // 4. Deterministic AST structural rules (MaxComplexity, ForbidImport, would_create_cycle)
    //    + phantom internal imports + breaking caller signature heuristics.
    for file in &touched_files {
        let Some((new_syms, new_edges)) = patched_files.get(file) else {
            continue;
        };

        if let Some(limit) = max_complexity_limit {
            for sym in new_syms {
                if sym.cyclomatic_complexity > limit {
                    blocking_reasons.push(format!(
                        "Max complexity limit exceeded in '{}::{}': cyclomatic complexity {} > max {}.",
                        file, sym.name, sym.cyclomatic_complexity, limit
                    ));
                }
            }
        }

        for edge in new_edges {
            let resolved_target = resolve_import_target(file, &edge.target, &working_graph);
            let rule_target = resolved_target.as_ref().unwrap_or(&edge.target);

            for (rule_label, from_set, to_set) in &forbid_rules {
                if from_set.is_match(file.as_str()) && to_set.is_match(rule_target.as_str()) {
                    blocking_reasons.push(format!(
                        "Forbidden import rule ({rule_label}) violated: '{}' imports '{}'.",
                        file, rule_target
                    ));
                }
            }

            if let Some(ref target_file) = resolved_target {
                if would_create_cycle(&working_graph, file, target_file) {
                    blocking_reasons.push(format!(
                        "Circular dependency detected: '{}' -> '{}' introduces an import cycle.",
                        file, target_file
                    ));
                }
                working_graph.add_edge(DependencyEdge::new(
                    file.clone(),
                    target_file.clone(),
                    EdgeKind::Imports,
                ));
            } else if is_likely_internal_import(file, &edge.target, &working_graph) {
                heuristic_findings.push(format!(
                    "Possible phantom internal import in '{}': '{}' does not resolve to an indexed project file.",
                    file, edge.target
                ));
            }
        }

        // Heuristic: breaking public signature vs out-of-scope callers
        let out_of_scope_callers: Vec<String> = graph
            .immediate_callers(file)
            .into_iter()
            .filter(|c| c != file && !allowed_set.is_match(c.as_str()))
            .map(|c| c.to_string())
            .collect();

        if !out_of_scope_callers.is_empty() {
            if let Some(old_syms) = base_symbols_map.get(file) {
                let caller_list = out_of_scope_callers.join(", ");
                for old_sym in old_syms.iter().filter(|s| is_public_symbol(s)) {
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
                                (Some(old_sig), Some(new_sig)) => {
                                    signatures_incompatible(old_sig, new_sig)
                                }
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
        }
    }

    // Heuristic: silent error suppression on added lines
    heuristic_findings.extend(detect_silent_error_suppression(&parsed.added_lines));

    if opts.strict_heuristics {
        blocking_reasons.extend(heuristic_findings);
    } else {
        warnings.extend(heuristic_findings);
    }

    // 5. Optional verify_cmd execution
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

//! Unified diff parser and deterministic in-memory patch splicer.

use std::path::Path;

use petgraph::visit::EdgeRef;
use ultron_core::{Language, PosixPath, SystemGraph};

use crate::error::{HarnessError, Result};

/// Return true if tree-sitter AST extraction supports `lang`.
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

/// Load `file` from `HEAD` inside `repo_root` for diff/AST comparison.
pub(crate) fn load_head_file_content(repo_root: &Path, file: &PosixPath) -> Option<String> {
    let out =
        crate::worktree::run_git(repo_root, &["show", &format!("HEAD:{}", file.as_str())]).ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Remove all outgoing edges from `file` inside a working `SystemGraph`.
pub(crate) fn clear_outgoing_edges(graph: &mut SystemGraph, file: &PosixPath) {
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

/// Analysis of a unified diff patch.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedDiff {
    pub touched_files: Vec<PosixPath>,
    pub added_lines_count: usize,
    pub deleted_lines_count: usize,
    pub added_lines: Vec<(PosixPath, usize, String)>,
}

/// A parsed hunk from a unified diff.
#[derive(Debug, Clone, PartialEq)]
pub struct DiffHunk {
    pub old_start: usize,
    pub old_count: usize,
    pub new_start: usize,
    pub new_count: usize,
    pub lines: Vec<String>,
}

fn normalize_diff_path(raw: &str, expected_prefix: Option<&str>) -> Option<PosixPath> {
    let before_tab = raw.split('\t').next().unwrap_or(raw).trim();
    let unquoted =
        if before_tab.len() >= 2 && before_tab.starts_with('"') && before_tab.ends_with('"') {
            &before_tab[1..before_tab.len() - 1]
        } else {
            before_tab
        };

    let posix = unquoted.replace('\\', "/");
    if posix.is_empty() || posix == "/dev/null" || posix == "dev/null" {
        return None;
    }

    let stripped = match expected_prefix {
        Some(prefix) => posix.strip_prefix(prefix).unwrap_or(&posix),
        None => posix
            .strip_prefix("a/")
            .or_else(|| posix.strip_prefix("b/"))
            .unwrap_or(&posix),
    };

    if stripped.is_empty() {
        None
    } else {
        Some(PosixPath::new(stripped))
    }
}

fn parse_binary_diff_line(line: &str) -> Option<Vec<PosixPath>> {
    let rest = line
        .strip_prefix("Binary files ")?
        .strip_suffix(" differ")?;

    let (left, right) = if let Some((l, r)) = rest.split_once(" and b/") {
        (l, format!("b/{r}"))
    } else if let Some((l, r)) = rest.rsplit_once(" and ") {
        (l, r.to_string())
    } else {
        return None;
    };

    let left_path = normalize_diff_path(left, Some("a/"));
    let right_path = normalize_diff_path(&right, Some("b/"));

    let mut out = Vec::new();
    match (left_path, right_path) {
        (Some(l), Some(r)) => {
            if l != r {
                out.push(l);
            }
            out.push(r);
        }
        (Some(l), None) => out.push(l),
        (None, Some(r)) => out.push(r),
        (None, None) => {}
    }
    Some(out)
}

fn push_unique_path(paths: &mut Vec<PosixPath>, path: PosixPath) {
    if !paths.contains(&path) {
        paths.push(path);
    }
}

/// Parse unified diff text and extract touched files and added/deleted lines.
pub fn parse_unified_diff(diff_text: &str) -> ParsedDiff {
    let normalized = diff_text.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let mut touched_files = Vec::new();
    let mut added_lines = Vec::new();
    let mut added_count = 0;
    let mut deleted_count = 0;

    let mut pending_old_file: Option<PosixPath> = None;
    let mut saw_minus_header = false;
    let mut current_file: Option<PosixPath> = None;
    let mut line_no = 1usize;

    for (idx, &line) in lines.iter().enumerate() {
        let next_line = lines.get(idx + 1).copied();

        if line.starts_with("diff --git ") {
            pending_old_file = None;
            saw_minus_header = false;
            current_file = None;
            line_no = 1;
        } else if let Some(bin_paths) = parse_binary_diff_line(line) {
            for p in bin_paths {
                push_unique_path(&mut touched_files, p);
            }
            pending_old_file = None;
            saw_minus_header = false;
            current_file = None;
            line_no = 1;
        } else if let Some(old_raw) = line
            .strip_prefix("--- ")
            .filter(|_| next_line.is_some_and(|n| n.starts_with("+++ ")))
        {
            pending_old_file = normalize_diff_path(old_raw, Some("a/"));
            saw_minus_header = true;
        } else if let Some(new_raw) = line
            .strip_prefix("+++ ")
            .filter(|_| saw_minus_header || current_file.is_none())
        {
            if saw_minus_header {
                saw_minus_header = false;
                let new_path = normalize_diff_path(new_raw, Some("b/"));
                if let Some(path) = new_path.or_else(|| pending_old_file.take()) {
                    push_unique_path(&mut touched_files, path.clone());
                    current_file = Some(path);
                } else {
                    current_file = None;
                }
                pending_old_file = None;
                line_no = 1;
            } else if let Some(path) = normalize_diff_path(new_raw, Some("b/")) {
                push_unique_path(&mut touched_files, path.clone());
                current_file = Some(path);
                line_no = 1;
            }
        } else if line.starts_with("@@ ") {
            if let Some(plus_idx) = line.find('+') {
                if let Some(comma_or_space) = line[plus_idx + 1..].find([',', ' ']) {
                    if let Ok(num) =
                        line[plus_idx + 1..plus_idx + 1 + comma_or_space].parse::<usize>()
                    {
                        line_no = num;
                    }
                }
            }
        } else if let Some(added) = line.strip_prefix('+') {
            added_count += 1;
            if let Some(ref cf) = current_file {
                added_lines.push((cf.clone(), line_no, added.to_string()));
            }
            line_no += 1;
        } else if line.starts_with('-') {
            deleted_count += 1;
        } else if !line.starts_with('\\') {
            line_no += 1;
        }
    }

    ParsedDiff {
        touched_files,
        added_lines_count: added_count,
        deleted_lines_count: deleted_count,
        added_lines,
    }
}

/// Extract the per-file unified diff section for `target` if it contains at least one text hunk.
pub fn extract_file_patch(diff_text: &str, target: &PosixPath) -> Option<String> {
    let normalized = diff_text.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    if lines.is_empty() {
        return None;
    }

    let mut sections: Vec<Vec<&str>> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut current_has_plus_header = false;

    for (idx, &line) in lines.iter().enumerate() {
        let next_line = lines.get(idx + 1).copied();
        let starts_new_raw_file = current_has_plus_header
            && line.starts_with("--- ")
            && next_line.is_some_and(|n| n.starts_with("+++ "));

        if (line.starts_with("diff --git ") && !current.is_empty())
            || (line.starts_with("Binary files ") && !current.is_empty())
            || starts_new_raw_file
        {
            sections.push(std::mem::take(&mut current));
            current_has_plus_header = false;
        }

        if line.starts_with("+++ ") && current.last().is_some_and(|prev| prev.starts_with("--- ")) {
            current_has_plus_header = true;
        }
        current.push(line);
    }

    if !current.is_empty() {
        sections.push(current);
    }

    for mut section in sections {
        let joined = section.join("\n");
        let parsed = parse_unified_diff(&joined);
        let has_hunks = section.iter().any(|l| l.starts_with("@@ "));
        if has_hunks && parsed.touched_files.contains(target) {
            while section.last().is_some_and(|l| l.is_empty()) {
                section.pop();
            }
            return Some(section.join("\n"));
        }
    }

    None
}

/// Return true if `target` is explicitly deleted (`+++ /dev/null`) in `diff_text`.
pub fn is_file_deleted_in_diff(diff_text: &str, target: &PosixPath) -> bool {
    let normalized = diff_text.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    for (idx, &line) in lines.iter().enumerate() {
        if let Some(old_raw) = line.strip_prefix("--- ") {
            if let Some(new_raw) = lines.get(idx + 1).and_then(|n| n.strip_prefix("+++ ")) {
                if normalize_diff_path(new_raw, Some("b/")).is_none()
                    && normalize_diff_path(old_raw, Some("a/")).as_ref() == Some(target)
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Parse a hunk header string into (old_start, old_count, new_start, new_count).
fn parse_hunk_header(header: &str) -> Result<(usize, usize, usize, usize)> {
    // Expected format: @@ -old_start,old_count +new_start,new_count @@
    let trimmed = header.trim();
    if !trimmed.starts_with("@@") {
        return Err(HarnessError::MalformedDiff(format!(
            "Hunk header does not start with '@@': {}",
            header
        )));
    }

    let end_marker = trimmed[2..].find("@@").ok_or_else(|| {
        HarnessError::MalformedDiff(format!("Hunk header missing closing '@@': {}", header))
    })?;

    let inner = trimmed[2..2 + end_marker].trim();
    let parts: Vec<&str> = inner.split_whitespace().collect();
    if parts.len() < 2 {
        return Err(HarnessError::MalformedDiff(format!(
            "Invalid hunk coordinates: {}",
            header
        )));
    }

    let parse_coord = |part: &str, prefix: char| -> Result<(usize, usize)> {
        let s = part.strip_prefix(prefix).ok_or_else(|| {
            HarnessError::MalformedDiff(format!("Expected '{}' prefix in '{}'", prefix, part))
        })?;
        let mut subparts = s.split(',');
        let start = subparts
            .next()
            .and_then(|v| v.parse::<usize>().ok())
            .ok_or_else(|| {
                HarnessError::MalformedDiff(format!("Invalid line start number in '{}'", part))
            })?;
        let count = match subparts.next() {
            Some(v) => v.parse::<usize>().map_err(|_| {
                HarnessError::MalformedDiff(format!("Invalid line count in '{}'", part))
            })?,
            None => 1,
        };
        Ok((start, count))
    };

    let (old_start, old_count) = parse_coord(parts[0], '-')?;
    let (new_start, new_count) = parse_coord(parts[1], '+')?;

    Ok((old_start, old_count, new_start, new_count))
}

/// Apply a unified diff patch onto a base string purely in-memory.
///
/// Handles CRLF normalization, multiple hunks with running line offset adjustments,
/// and returns typed `HarnessError` on malformed hunks or boundary violations.
pub fn apply_patch_in_memory(base: &str, diff_text: &str) -> Result<String> {
    let normalized_base = base.replace("\r\n", "\n");
    let normalized_diff = diff_text.replace("\r\n", "\n");

    if normalized_diff.trim().is_empty() {
        return Ok(normalized_base);
    }

    let mut base_lines: Vec<String> = normalized_base.lines().map(|s| s.to_string()).collect();

    // Group lines into hunks
    let mut hunks: Vec<DiffHunk> = Vec::new();
    let mut current_hunk: Option<DiffHunk> = None;

    for line in normalized_diff.lines() {
        if line.starts_with("@@ ") {
            if let Some(h) = current_hunk.take() {
                hunks.push(h);
            }
            let (old_start, old_count, new_start, new_count) = parse_hunk_header(line)?;
            current_hunk = Some(DiffHunk {
                old_start,
                old_count,
                new_start,
                new_count,
                lines: Vec::new(),
            });
        } else if let Some(ref mut h) = current_hunk {
            if line.starts_with('+') || line.starts_with('-') || line.starts_with(' ') {
                h.lines.push(line.to_string());
            } else if line.starts_with('\\') {
                // "\ No newline at end of file" comment, ignore
            } else if line.starts_with("--- ") || line.starts_with("+++ ") {
                // Header line between hunks
            } else {
                // Empty context line representation
                h.lines.push(format!(" {}", line));
            }
        }
    }

    if let Some(h) = current_hunk {
        hunks.push(h);
    }

    if hunks.is_empty() {
        return Ok(normalized_base);
    }

    // Apply hunks in sequence with offset tracking
    let mut running_offset: isize = 0;

    for hunk in hunks {
        let target_idx = if hunk.old_start == 0 {
            0
        } else {
            (hunk.old_start as isize - 1 + running_offset).max(0) as usize
        };

        let mut lines_to_remove = 0;
        let mut replacement_lines = Vec::new();

        for hline in &hunk.lines {
            if hline.starts_with('-') {
                lines_to_remove += 1;
            } else if let Some(stripped) = hline.strip_prefix('+') {
                replacement_lines.push(stripped.to_string());
            } else if let Some(stripped) = hline.strip_prefix(' ') {
                lines_to_remove += 1;
                replacement_lines.push(stripped.to_string());
            }
        }

        // Splice into base_lines
        let actual_remove = lines_to_remove.min(base_lines.len().saturating_sub(target_idx));
        base_lines.splice(
            target_idx..target_idx + actual_remove,
            replacement_lines.clone(),
        );

        let delta = replacement_lines.len() as isize - lines_to_remove as isize;
        running_offset += delta;
    }

    Ok(base_lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_apply_patch_in_memory_middle() {
        let base = "line 1\nline 2\nline 3\nline 4\nline 5";
        let diff = r#"
--- a/test.txt
+++ b/test.txt
@@ -2,3 +2,4 @@
 line 2
-line 3
+line 3 modified
+line 3.5 added
 line 4
"#;
        let patched = apply_patch_in_memory(base, diff).unwrap();
        assert!(patched.contains("line 3 modified"));
        assert!(patched.contains("line 3.5 added"));
        assert!(!patched.contains("line 3\n"));
    }

    #[test]
    fn test_apply_patch_top_and_eof_boundaries() {
        let base = "alpha\nbeta\ngamma";
        let diff = r#"
--- a/test.txt
+++ b/test.txt
@@ -1,1 +1,2 @@
+prefix
 alpha
@@ -3,1 +4,2 @@
 gamma
+suffix
"#;
        let patched = apply_patch_in_memory(base, diff).unwrap();
        let lines: Vec<&str> = patched.lines().collect();
        assert_eq!(lines[0], "prefix");
        assert_eq!(lines[1], "alpha");
        assert_eq!(lines[lines.len() - 1], "suffix");
    }

    #[test]
    fn test_apply_patch_crlf_normalization() {
        let base = "first\r\nsecond\r\nthird";
        let diff = "--- a/f\r\n+++ b/f\r\n@@ -2,1 +2,1 @@\r\n-second\r\n+MODIFIED\r\n";
        let patched = apply_patch_in_memory(base, diff).unwrap();
        assert!(patched.contains("MODIFIED"));
        assert!(!patched.contains("second"));
    }

    #[test]
    fn test_apply_patch_empty_or_corrupted() {
        let base = "clean code";
        assert_eq!(apply_patch_in_memory(base, "").unwrap(), base);

        let corrupted = "@@ invalid header @@";
        assert!(apply_patch_in_memory(base, corrupted).is_err());
    }

    #[test]
    fn test_extract_file_patch_splits_multi_file_diffs() {
        let diff = "\
--- a/a.rs
+++ b/a.rs
@@ -1,1 +1,1 @@
-fn a() {}
+fn a() { 1; }
--- a/b.rs
+++ b/b.rs
@@ -1,1 +1,1 @@
-fn b() {}
+fn b() { 2; }
";
        let pa = extract_file_patch(diff, &PosixPath::new("a.rs")).unwrap();
        assert!(pa.contains("fn a() { 1; }"));
        assert!(!pa.contains("fn b()"));

        let pb = extract_file_patch(diff, &PosixPath::new("b.rs")).unwrap();
        assert!(pb.contains("fn b() { 2; }"));
        assert!(!pb.contains("fn a()"));
    }
}

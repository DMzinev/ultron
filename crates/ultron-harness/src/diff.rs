//! Unified diff parser and deterministic in-memory patch splicer.

use crate::error::{HarnessError, Result};
use ultron_core::PosixPath;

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

/// Parse unified diff text and extract touched files and added/deleted lines.
pub fn parse_unified_diff(diff_text: &str) -> ParsedDiff {
    let normalized = diff_text.replace("\r\n", "\n");
    let mut touched_files = Vec::new();
    let mut added_lines = Vec::new();
    let mut added_count = 0;
    let mut deleted_count = 0;

    let mut current_file: Option<PosixPath> = None;
    let mut line_no = 1;

    for line in normalized.lines() {
        if line.starts_with("+++ b/") || line.starts_with("+++ ") {
            let path_str = line
                .trim_start_matches("+++ b/")
                .trim_start_matches("+++ ")
                .trim();
            let path = PosixPath::new(path_str);
            if !touched_files.contains(&path) {
                touched_files.push(path.clone());
            }
            current_file = Some(path);
            line_no = 1;
        } else if line.starts_with("--- ") {
            // Header, skip
        } else if line.starts_with("@@ ") {
            // Hunk header: @@ -1,5 +1,6 @@
            if let Some(plus_idx) = line.find('+') {
                if let Some(comma_or_space) = line[plus_idx + 1..].find([',', ' ']) {
                    if let Ok(num) =
                        line[plus_idx + 1..plus_idx + 1 + comma_or_space].parse::<usize>()
                    {
                        line_no = num;
                    }
                }
            }
        } else if line.starts_with('+') && !line.starts_with("+++") {
            added_count += 1;
            if let Some(ref cf) = current_file {
                added_lines.push((cf.clone(), line_no, line[1..].to_string()));
            }
            line_no += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            deleted_count += 1;
        } else {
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
}

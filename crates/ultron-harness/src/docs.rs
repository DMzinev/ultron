//! Strict local `.ultron/inbox/` -> `.ultron/docs/*.md` converter and zero-compute section slicer.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use ultron_core::{normalize_repo_root, sha256_hex};

use crate::error::{HarnessError, Result};

const MAX_INBOX_FILE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_CSV_ROWS: usize = 200;
const MAX_SLUG_STEM_LEN: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocStatus {
    Ok,
    NeedsOcr,
    UnsupportedBinary,
    TooLarge,
}

impl DocStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::NeedsOcr => "needs_ocr",
            Self::UnsupportedBinary => "unsupported_binary",
            Self::TooLarge => "too_large",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddedDocRecord {
    pub slug: String,
    pub source_path: String,
    pub doc_path: String,
    pub format: String,
    pub status: DocStatus,
    pub sha256: String,
    pub raw_bytes: u64,
    pub md_tokens: usize,
    pub sections: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocsSyncReport {
    pub inbox_dir: String,
    pub docs_dir: String,
    pub index_path: String,
    pub total_files: usize,
    pub converted_count: usize,
    pub skipped_cached: usize,
    pub pruned_count: usize,
    pub raw_total_bytes: u64,
    pub md_total_tokens: usize,
    pub docs: Vec<EmbeddedDocRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocSlice {
    pub doc_path: String,
    pub source_path: String,
    pub heading: String,
    pub tokens: usize,
    pub score: usize,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SliceReport {
    pub query: String,
    pub max_tokens: usize,
    pub total_doc_tokens: usize,
    pub sliced_tokens: usize,
    pub savings_pct: f64,
    pub slices: Vec<DocSlice>,
}

fn approx_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

fn truncate_utf8_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    match text.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => text[..byte_idx].to_string(),
        None => text.to_string(),
    }
}

fn is_symlink_or_reparse(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

fn ensure_clean_dir_entry(root: &Path, dir: &Path) -> Result<()> {
    if fs::symlink_metadata(dir).is_ok() {
        if is_symlink_or_reparse(dir) {
            return Err(HarnessError::RunnerFailed(format!(
                "Workspace docs path '{}' must not be a symlink or junction",
                dir.display()
            )));
        }
        ensure_safe_subpath(root, dir)?;
    }
    Ok(())
}

fn collect_inbox_files(inbox_dir: &Path, cur: &Path, out: &mut Vec<(String, PathBuf, u64)>) -> Result<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(cur)?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();
    entries.sort();

    for entry in entries {
        let Ok(meta) = fs::symlink_metadata(&entry) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_inbox_files(inbox_dir, &entry, out)?;
        } else if meta.is_file() {
            let rel = entry
                .strip_prefix(inbox_dir)
                .unwrap_or(&entry)
                .to_string_lossy()
                .replace('\\', "/");
            if !rel.is_empty() && !rel.starts_with('.') {
                out.push((rel, entry, meta.len()));
            }
        }
    }
    Ok(())
}

fn is_reserved_windows_stem(stem: &str) -> bool {
    if stem == "index" {
        return true;
    }
    matches!(
        stem,
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    )
}

fn base_slug_stem(rel_path: &str) -> (String, bool) {
    let without_ext = match rel_path.rsplit_once('.') {
        Some((stem, ext)) if !ext.contains('/') => stem,
        _ => rel_path,
    };
    let mut cleaned = String::new();
    let mut prev_dash = false;
    for ch in without_ext.chars() {
        let low = ch.to_ascii_lowercase();
        if low.is_ascii_alphanumeric() {
            cleaned.push(low);
            prev_dash = false;
        } else if !prev_dash && !cleaned.is_empty() {
            cleaned.push('-');
            prev_dash = true;
        }
    }
    while cleaned.ends_with('-') {
        cleaned.pop();
    }
    if cleaned.is_empty() {
        cleaned = "doc".to_string();
    }
    let truncated = cleaned.len() > MAX_SLUG_STEM_LEN;
    if truncated {
        cleaned.truncate(MAX_SLUG_STEM_LEN);
        while cleaned.ends_with('-') {
            cleaned.pop();
        }
    }
    let reserved = is_reserved_windows_stem(&cleaned);
    (cleaned, truncated || reserved)
}

fn build_slug_map(items: &[(String, PathBuf, u64)]) -> HashMap<String, String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut raw_stems: Vec<(String, String, bool)> = Vec::with_capacity(items.len());
    for (rel, _, _) in items {
        let (stem, force_hash) = base_slug_stem(rel);
        *counts.entry(stem.clone()).or_insert(0) += 1;
        raw_stems.push((rel.clone(), stem, force_hash));
    }

    let mut used: HashSet<String> = HashSet::new();
    let mut map = HashMap::with_capacity(items.len());
    for (rel, stem, force_hash) in raw_stems {
        let needs_hash = force_hash || counts.get(&stem).copied().unwrap_or(0) > 1;
        let short_hash = &sha256_hex(rel.as_bytes())[..8];
        let mut slug = if needs_hash {
            format!("{stem}-{short_hash}")
        } else {
            stem.clone()
        };
        let mut suffix = 1usize;
        while used.contains(&slug) || is_reserved_windows_stem(&slug) {
            slug = format!("{stem}-{short_hash}-{suffix}");
            suffix += 1;
        }
        used.insert(slug.clone());
        map.insert(rel, slug);
    }
    map
}

fn extract_markdown_headings(body: &str) -> Vec<String> {
    let mut headings = Vec::new();
    let mut in_fence = false;
    let mut fence_char = '`';

    for line in body.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let ch = trimmed.chars().next().unwrap_or('`');
            if !in_fence {
                in_fence = true;
                fence_char = ch;
            } else if ch == fence_char {
                in_fence = false;
            }
            continue;
        }
        if in_fence {
            continue;
        }
        if trimmed.starts_with('#') {
            let title = trimmed.trim_start_matches('#').trim();
            if !title.is_empty() {
                headings.push(title.to_string());
            }
        }
    }
    headings
}

fn parse_csv_rows(text: &str, delimiter: char) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut current_row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    let _ = chars.next();
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else if ch == '"' && field.is_empty() {
            in_quotes = true;
        } else if ch == delimiter {
            current_row.push(field.trim().to_string());
            field.clear();
        } else if ch == '\n' {
            current_row.push(field.trim().to_string());
            field.clear();
            if current_row.iter().any(|c| !c.is_empty()) {
                rows.push(current_row);
            }
            current_row = Vec::new();
        } else if ch != '\r' {
            field.push(ch);
        }
    }
    if !field.is_empty() || !current_row.is_empty() {
        current_row.push(field.trim().to_string());
        if current_row.iter().any(|c| !c.is_empty()) {
            rows.push(current_row);
        }
    }
    rows
}

fn csv_to_markdown(rel: &str, text: &str, delimiter: char) -> String {
    let rows = parse_csv_rows(text, delimiter);
    if rows.is_empty() {
        return format!("# {rel}\n\n_Empty table._\n");
    }
    let total_rows = rows.len();
    let col_count = rows.iter().take(MAX_CSV_ROWS + 1).map(|r| r.len()).max().unwrap_or(1);
    let mut out = format!("# {rel}\n\n");
    let escape_cell = |s: &str| s.replace('|', "\\|").replace('\n', " ");

    let header = &rows[0];
    out.push('|');
    for i in 0..col_count {
        let val = header.get(i).map(String::as_str).unwrap_or("");
        out.push(' ');
        out.push_str(&escape_cell(val));
        out.push_str(" |");
    }
    out.push('\n');

    out.push('|');
    for _ in 0..col_count {
        out.push_str(" --- |");
    }
    out.push('\n');

    for row in rows.iter().skip(1).take(MAX_CSV_ROWS) {
        out.push('|');
        for i in 0..col_count {
            let val = row.get(i).map(String::as_str).unwrap_or("");
            out.push(' ');
            out.push_str(&escape_cell(val));
            out.push_str(" |");
        }
        out.push('\n');
    }

    if total_rows.saturating_sub(1) > MAX_CSV_ROWS {
        out.push_str(&format!(
            "\n_Truncated to {MAX_CSV_ROWS} data rows (total: {} rows)._\n",
            total_rows - 1
        ));
    }
    out
}

fn ensure_safe_subpath(root: &Path, child: &Path) -> Result<()> {
    let canon_root = normalize_repo_root(root);
    let canon_child = normalize_repo_root(child);
    if !canon_child.starts_with(&canon_root) {
        return Err(HarnessError::RunnerFailed(format!(
            "Unsafe path outside repository root: '{}'",
            child.display()
        )));
    }
    Ok(())
}

fn strip_tag_blocks_ci(input: &str, tag: &str) -> String {
    let bytes = input.as_bytes();
    let tag_bytes = tag.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut pos = 0usize;

    while pos < bytes.len() {
        let Some(rel_lt) = bytes[pos..].iter().position(|&b| b == b'<') else {
            out.push_str(&input[pos..]);
            break;
        };
        let lt = pos + rel_lt;
        let after_tag = lt + 1 + tag_bytes.len();
        let is_open = after_tag <= bytes.len()
            && bytes[lt + 1..after_tag].eq_ignore_ascii_case(tag_bytes)
            && bytes
                .get(after_tag)
                .is_some_and(|&b| b == b'>' || b == b'/' || b.is_ascii_whitespace());
        if !is_open {
            out.push_str(&input[pos..lt + 1]);
            pos = lt + 1;
            continue;
        }

        let Some(rel_open_gt) = bytes[after_tag..].iter().position(|&b| b == b'>') else {
            out.push_str(&input[pos..lt]);
            break;
        };
        let content_start = after_tag + rel_open_gt + 1;

        let mut search = content_start;
        let mut closed_end = None;
        while search < bytes.len() {
            let Some(rel_close) = bytes[search..].iter().position(|&b| b == b'<') else {
                break;
            };
            let close_lt = search + rel_close;
            let close_after = close_lt + 2 + tag_bytes.len();
            if bytes.get(close_lt + 1) == Some(&b'/')
                && close_after <= bytes.len()
                && bytes[close_lt + 2..close_after].eq_ignore_ascii_case(tag_bytes)
                && bytes
                    .get(close_after)
                    .is_some_and(|&b| b == b'>' || b.is_ascii_whitespace())
            {
                if let Some(rel_gt) = bytes[close_after..].iter().position(|&b| b == b'>') {
                    closed_end = Some(close_after + rel_gt + 1);
                    break;
                }
            }
            search = close_lt + 1;
        }

        out.push_str(&input[pos..lt]);
        if let Some(end) = closed_end {
            pos = end;
        } else {
            pos = content_start;
        }
    }
    out
}

fn unescape_html_entities(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}

fn html_to_markdown(rel: &str, raw: &str) -> String {
    let no_scripts = strip_tag_blocks_ci(raw, "script");
    let no_styles = strip_tag_blocks_ci(&no_scripts, "style");

    let mut text = String::with_capacity(no_styles.len());
    let mut chars = no_styles.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '<' {
            let mut tag = String::new();
            for tc in chars.by_ref() {
                if tc == '>' {
                    break;
                }
                tag.push(tc);
            }
            let t = tag.trim().to_ascii_lowercase();
            let name = t.split_whitespace().next().unwrap_or("");
            match name {
                "h1" => text.push_str("\n# "),
                "h2" => text.push_str("\n## "),
                "h3" => text.push_str("\n### "),
                "h4" | "h5" | "h6" => text.push_str("\n#### "),
                "li" => text.push_str("\n- "),
                "p" | "div" | "tr" | "br" | "br/" | "/p" | "/h1" | "/h2" | "/h3" | "/h4"
                | "/h5" | "/h6" | "/li" | "/tr" => text.push('\n'),
                _ => {}
            }
        } else {
            text.push(ch);
        }
    }

    let unescaped = unescape_html_entities(&text);
    let mut cleaned_lines = Vec::new();
    let mut blank_run = 0usize;
    for line in unescaped.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !cleaned_lines.is_empty() {
                cleaned_lines.push(String::new());
            }
        } else {
            blank_run = 0;
            cleaned_lines.push(trimmed.to_string());
        }
    }
    let body = cleaned_lines.join("\n").trim().to_string();
    if body.is_empty() {
        format!("# {rel}\n\n_No readable text content extracted._\n")
    } else if extract_markdown_headings(&body).is_empty() {
        format!("# {rel}\n\n{body}\n")
    } else {
        format!("{body}\n")
    }
}

fn code_fence_lang(ext: &str) -> Option<&'static str> {
    match ext {
        "rs" => Some("rust"),
        "py" => Some("python"),
        "ts" | "tsx" => Some("typescript"),
        "js" | "jsx" => Some("javascript"),
        "go" => Some("go"),
        "java" => Some("java"),
        "c" | "h" => Some("c"),
        "cpp" | "hpp" => Some("cpp"),
        "sql" => Some("sql"),
        "yaml" | "yml" => Some("yaml"),
        "sh" => Some("bash"),
        "css" => Some("css"),
        _ => None,
    }
}

fn convert_text_to_markdown(rel: &str, ext: &str, raw_text: &str) -> (String, String) {
    let norm = raw_text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");

    match ext {
        "md" | "markdown" => {
            let trimmed = norm.trim();
            let body = if trimmed.is_empty() {
                format!("# {rel}\n\n_Empty markdown document._\n")
            } else if extract_markdown_headings(trimmed).is_empty() {
                format!("# {rel}\n\n{trimmed}\n")
            } else {
                format!("{trimmed}\n")
            };
            ("markdown".to_string(), body)
        }
        "txt" | "rst" | "log" => {
            let trimmed = norm.trim();
            let body = if trimmed.is_empty() {
                format!("# {rel}\n\n_Empty text document._\n")
            } else {
                format!("# {rel}\n\n{trimmed}\n")
            };
            (ext.to_string(), body)
        }
        "json" => {
            let body = match serde_json::from_str::<serde_json::Value>(&norm) {
                Ok(val) => {
                    let pretty = serde_json::to_string_pretty(&val).unwrap_or_else(|_| norm.clone());
                    let keys_note = val
                        .as_object()
                        .map(|obj| {
                            let keys: Vec<&str> = obj.keys().map(String::as_str).collect();
                            format!("## Top-Level Keys\n{}\n\n", keys.join(", "))
                        })
                        .unwrap_or_default();
                    format!("# {rel}\n\n{keys_note}## Payload\n\n```json\n{pretty}\n```\n")
                }
                Err(err) => format!(
                    "# {rel}\n\n> Parse warning: invalid JSON ({err}). Raw text preserved.\n\n```text\n{}\n```\n",
                    norm.trim()
                ),
            };
            ("json".to_string(), body)
        }
        "toml" => {
            let body = match toml::from_str::<toml::Value>(&norm) {
                Ok(val) => {
                    let pretty = toml::to_string_pretty(&val).unwrap_or_else(|_| norm.clone());
                    let keys_note = val
                        .as_table()
                        .map(|tbl| {
                            let keys: Vec<&str> = tbl.keys().map(String::as_str).collect();
                            format!("## Top-Level Sections\n{}\n\n", keys.join(", "))
                        })
                        .unwrap_or_default();
                    format!("# {rel}\n\n{keys_note}## Config\n\n```toml\n{pretty}\n```\n")
                }
                Err(err) => format!(
                    "# {rel}\n\n> Parse warning: invalid TOML ({err}). Raw text preserved.\n\n```text\n{}\n```\n",
                    norm.trim()
                ),
            };
            ("toml".to_string(), body)
        }
        "csv" => ("csv".to_string(), csv_to_markdown(rel, &norm, ',')),
        "tsv" => ("tsv".to_string(), csv_to_markdown(rel, &norm, '\t')),
        "html" | "htm" | "xml" => (ext.to_string(), html_to_markdown(rel, &norm)),
        _ => {
            if let Some(lang) = code_fence_lang(ext) {
                let body = format!("# {rel}\n\n```{lang}\n{}\n```\n", norm.trim_end());
                (ext.to_string(), body)
            } else {
                let body = format!("# {rel}\n\n```text\n{}\n```\n", norm.trim_end());
                (if ext.is_empty() { "text" } else { ext }.to_string(), body)
            }
        }
    }
}

fn split_frontmatter(raw: &str) -> Option<(BTreeMap<String, String>, String)> {
    let norm = raw.replace("\r\n", "\n");
    let rest = norm.strip_prefix("---\n")?;
    let end_idx = rest.find("\n---\n")?;
    let fm_block = &rest[..end_idx];
    let body = rest[end_idx + 5..].to_string();
    let mut map = BTreeMap::new();
    for line in fm_block.lines() {
        if let Some((k, v)) = line.split_once(':') {
            map.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    Some((map, body))
}

fn render_doc_file(
    rel_source: &str,
    sha256: &str,
    format: &str,
    status: DocStatus,
    raw_bytes: u64,
    body: &str,
) -> (String, usize, Vec<String>) {
    let sections = extract_markdown_headings(body);
    let md_tokens = approx_tokens(body);
    let sections_json = serde_json::to_string(&sections).unwrap_or_else(|_| "[]".to_string());
    let source_field = format!(".ultron/inbox/{rel_source}");
    let full = format!(
        "---\nsource: {source_field}\nsha256: {sha256}\nformat: {format}\nstatus: {}\nraw_bytes: {raw_bytes}\nmd_tokens: {md_tokens}\nsections: {sections_json}\nconverted_at: {}\n---\n\n{}",
        status.as_str(),
        chrono::Utc::now().to_rfc3339(),
        body.trim_start()
    );
    (full, md_tokens, sections)
}

fn parse_existing_doc_record(doc_file: &Path, slug: &str) -> Option<EmbeddedDocRecord> {
    let raw = fs::read_to_string(doc_file).ok()?;
    let (fm, _) = split_frontmatter(&raw)?;
    let status = match fm.get("status").map(String::as_str) {
        Some("ok") => DocStatus::Ok,
        Some("needs_ocr") => DocStatus::NeedsOcr,
        Some("unsupported_binary") => DocStatus::UnsupportedBinary,
        Some("too_large") => DocStatus::TooLarge,
        _ => return None,
    };
    let sections = fm
        .get("sections")
        .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .unwrap_or_default();
    Some(EmbeddedDocRecord {
        slug: slug.to_string(),
        source_path: fm.get("source")?.clone(),
        doc_path: format!(".ultron/docs/{slug}.md"),
        format: fm.get("format").cloned().unwrap_or_else(|| "unknown".into()),
        status,
        sha256: fm.get("sha256").cloned().unwrap_or_default(),
        raw_bytes: fm
            .get("raw_bytes")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
        md_tokens: fm
            .get("md_tokens")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
        sections,
    })
}

fn write_docs_index(docs_dir: &Path, docs: &[EmbeddedDocRecord]) -> Result<PathBuf> {
    let index_path = docs_dir.join("INDEX.md");
    let mut md = String::from("# Ultron Embedded Docs Index\n\n");
    if docs.is_empty() {
        md.push_str("_No files in `.ultron/inbox/` yet. Drop specs, schemas, notes, CSVs, or HTML here and run `ultron docs sync`._\n");
    } else {
        md.push_str("| Doc | Source | Status | Tokens | Sections |\n|---|---|---|---:|---|\n");
        for d in docs {
            let secs = if d.sections.is_empty() {
                "-".to_string()
            } else {
                d.sections
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
                    .replace('|', "\\|")
            };
            md.push_str(&format!(
                "| `{}` | `{}` | {} | {} | {} |\n",
                d.doc_path,
                d.source_path,
                d.status.as_str(),
                d.md_tokens,
                secs
            ));
        }
    }
    fs::write(&index_path, md)?;
    Ok(index_path)
}

/// Synchronize `.ultron/inbox/` into strict frontmatter Markdown files under `.ultron/docs/`.
pub fn sync_inbox_docs(repo_root: &Path) -> Result<DocsSyncReport> {
    let canonical_root = normalize_repo_root(repo_root);
    let ultron_dir = canonical_root.join(".ultron");
    let inbox_dir = ultron_dir.join("inbox");
    let docs_dir = ultron_dir.join("docs");

    ensure_clean_dir_entry(&canonical_root, &ultron_dir)?;
    ensure_clean_dir_entry(&canonical_root, &inbox_dir)?;
    ensure_clean_dir_entry(&canonical_root, &docs_dir)?;

    fs::create_dir_all(&inbox_dir)?;
    fs::create_dir_all(&docs_dir)?;

    ensure_clean_dir_entry(&canonical_root, &ultron_dir)?;
    ensure_clean_dir_entry(&canonical_root, &inbox_dir)?;
    ensure_clean_dir_entry(&canonical_root, &docs_dir)?;

    let mut inbox_items = Vec::new();
    collect_inbox_files(&inbox_dir, &inbox_dir, &mut inbox_items)?;
    let slug_map = build_slug_map(&inbox_items);

    let mut active_doc_files: HashSet<String> = HashSet::new();
    let mut records = Vec::with_capacity(inbox_items.len());
    let mut converted_count = 0usize;
    let mut skipped_cached = 0usize;
    let mut raw_total_bytes = 0u64;

    for (rel, abs_path, byte_len) in &inbox_items {
        raw_total_bytes += *byte_len;
        let slug = slug_map.get(rel).expect("slug computed for all items");
        let doc_filename = format!("{slug}.md");
        active_doc_files.insert(doc_filename.clone());
        let target_doc = docs_dir.join(&doc_filename);

        let ext = abs_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();

        let expected_source = format!(".ultron/inbox/{rel}");

        if *byte_len > MAX_INBOX_FILE_BYTES {
            let synthetic_key = format!("too_large:{rel}:{byte_len}");
            let sha = sha256_hex(synthetic_key.as_bytes());
            if let Some(existing) = parse_existing_doc_record(&target_doc, slug) {
                if existing.sha256 == sha
                    && existing.status == DocStatus::TooLarge
                    && existing.source_path == expected_source
                {
                    skipped_cached += 1;
                    records.push(existing);
                    continue;
                }
            }
            let body = format!(
                "# {rel}\n\n> Status: `too_large` ({byte_len} bytes exceeds {MAX_INBOX_FILE_BYTES}-byte limit). Split or summarize this file before embedding.\n"
            );
            let (rendered, md_tokens, sections) = render_doc_file(
                rel,
                &sha,
                if ext.is_empty() { "binary" } else { &ext },
                DocStatus::TooLarge,
                *byte_len,
                &body,
            );
            fs::write(&target_doc, rendered)?;
            converted_count += 1;
            records.push(EmbeddedDocRecord {
                slug: slug.clone(),
                source_path: format!(".ultron/inbox/{rel}"),
                doc_path: format!(".ultron/docs/{doc_filename}"),
                format: if ext.is_empty() { "binary".into() } else { ext },
                status: DocStatus::TooLarge,
                sha256: sha,
                raw_bytes: *byte_len,
                md_tokens,
                sections,
            });
            continue;
        }

        let bytes = fs::read(abs_path)?;
        let sha = sha256_hex(&bytes);
        if let Some(existing) = parse_existing_doc_record(&target_doc, slug) {
            if existing.sha256 == sha && existing.source_path == expected_source {
                skipped_cached += 1;
                records.push(existing);
                continue;
            }
        }

        let (format, status, body) = if matches!(ext.as_str(), "pdf" | "png" | "jpg" | "jpeg" | "webp")
        {
            (
                ext.clone(),
                DocStatus::NeedsOcr,
                format!(
                    "# {rel}\n\n> Status: `needs_ocr` (`{ext}` binary/document requires external text/OCR extraction before content slicing).\n"
                ),
            )
        } else if matches!(ext.as_str(), "docx" | "xlsx" | "pptx" | "zip" | "exe" | "dll" | "bin")
            || bytes.contains(&0)
        {
            let fmt = if ext.is_empty() { "binary".into() } else { ext.clone() };
            (
                fmt,
                DocStatus::UnsupportedBinary,
                format!(
                    "# {rel}\n\n> Status: `unsupported_binary` (binary or archive payload cannot be converted safely with zero-dep text extraction).\n"
                ),
            )
        } else {
            match std::str::from_utf8(&bytes) {
                Ok(text) => {
                    let (fmt, body) = convert_text_to_markdown(rel, &ext, text);
                    (fmt, DocStatus::Ok, body)
                }
                Err(_) => (
                    if ext.is_empty() { "binary".into() } else { ext.clone() },
                    DocStatus::UnsupportedBinary,
                    format!(
                        "# {rel}\n\n> Status: `unsupported_binary` (non-UTF-8 byte stream).\n"
                    ),
                ),
            }
        };

        let (rendered, md_tokens, sections) =
            render_doc_file(rel, &sha, &format, status, *byte_len, &body);
        fs::write(&target_doc, rendered)?;
        converted_count += 1;
        records.push(EmbeddedDocRecord {
            slug: slug.clone(),
            source_path: format!(".ultron/inbox/{rel}"),
            doc_path: format!(".ultron/docs/{doc_filename}"),
            format,
            status,
            sha256: sha,
            raw_bytes: *byte_len,
            md_tokens,
            sections,
        });
    }

    // Prune stale Ultron-managed doc files whose source was removed from `.ultron/inbox/`.
    let mut pruned_count = 0usize;
    if let Ok(entries) = fs::read_dir(&docs_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let Some(fname) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if fname.eq_ignore_ascii_case("INDEX.md") || active_doc_files.contains(fname) {
                continue;
            }
            if let Ok(raw) = fs::read_to_string(&p) {
                if let Some((fm, _)) = split_frontmatter(&raw) {
                    if fm
                        .get("source")
                        .is_some_and(|s| s.starts_with(".ultron/inbox/"))
                        && fs::remove_file(&p).is_ok()
                    {
                        pruned_count += 1;
                    }
                }
            }
        }
    }

    records.sort_by(|a, b| a.doc_path.cmp(&b.doc_path));
    let index_path = write_docs_index(&docs_dir, &records)?;
    let md_total_tokens: usize = records.iter().map(|r| r.md_tokens).sum();

    Ok(DocsSyncReport {
        inbox_dir: inbox_dir.to_string_lossy().to_string(),
        docs_dir: docs_dir.to_string_lossy().to_string(),
        index_path: index_path.to_string_lossy().to_string(),
        total_files: records.len(),
        converted_count,
        skipped_cached,
        pruned_count,
        raw_total_bytes,
        md_total_tokens,
        docs: records,
    })
}

/// Read current `.ultron/docs/` records without modifying files on disk.
pub fn list_embedded_docs(repo_root: &Path) -> Result<Vec<EmbeddedDocRecord>> {
    let docs_dir = normalize_repo_root(repo_root).join(".ultron").join("docs");
    if !docs_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut records = Vec::new();
    for entry in fs::read_dir(&docs_dir)? {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if stem.eq_ignore_ascii_case("INDEX") {
            continue;
        }
        if let Some(rec) = parse_existing_doc_record(&path, stem) {
            records.push(rec);
        }
    }
    records.sort_by(|a, b| a.doc_path.cmp(&b.doc_path));
    Ok(records)
}

/// Read `.ultron/docs/INDEX.md` if it exists (read-only).
pub fn read_docs_index(repo_root: &Path) -> Result<Option<String>> {
    let index_path = normalize_repo_root(repo_root)
        .join(".ultron")
        .join("docs")
        .join("INDEX.md");
    if !index_path.is_file() {
        return Ok(None);
    }
    Ok(Some(fs::read_to_string(index_path)?))
}

fn split_markdown_sections(body: &str) -> Vec<(String, String)> {
    let mut sections: Vec<(String, String)> = Vec::new();
    let mut current_heading = "Overview".to_string();
    let mut current_lines: Vec<String> = Vec::new();
    let mut in_fence = false;
    let mut fence_char = '`';

    for line in body.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let ch = trimmed.chars().next().unwrap_or('`');
            if !in_fence {
                in_fence = true;
                fence_char = ch;
            } else if ch == fence_char {
                in_fence = false;
            }
            current_lines.push(line.to_string());
            continue;
        }
        if !in_fence && trimmed.starts_with('#') {
            let heading = trimmed.trim_start_matches('#').trim();
            if !heading.is_empty() {
                if !current_lines.is_empty() {
                    let block = current_lines.join("\n").trim().to_string();
                    if !block.is_empty() {
                        sections.push((current_heading.clone(), block));
                    }
                    current_lines.clear();
                }
                current_heading = heading.to_string();
                current_lines.push(line.to_string());
                continue;
            }
        }
        current_lines.push(line.to_string());
    }

    let tail = current_lines.join("\n").trim().to_string();
    if !tail.is_empty() {
        sections.push((current_heading, tail));
    }
    sections
}

/// Extract only the highest-relevance Markdown sections from `.ultron/docs/` within `max_tokens`.
pub fn slice_docs_for_query(
    repo_root: &Path,
    query: &str,
    max_tokens: usize,
) -> Result<SliceReport> {
    let keywords: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.len() >= 2)
        .collect();

    let docs_dir = normalize_repo_root(repo_root).join(".ultron").join("docs");
    if !docs_dir.is_dir() || keywords.is_empty() || max_tokens == 0 {
        return Ok(SliceReport {
            query: query.to_string(),
            max_tokens,
            total_doc_tokens: 0,
            sliced_tokens: 0,
            savings_pct: 0.0,
            slices: Vec::new(),
        });
    }

    let mut total_doc_tokens = 0usize;
    let mut candidates: Vec<(usize, String, String, String, String)> = Vec::new();

    let mut files: Vec<PathBuf> = fs::read_dir(&docs_dir)?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
        .collect();
    files.sort();

    for path in files {
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if stem.eq_ignore_ascii_case("INDEX") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Some((fm, body)) = split_frontmatter(&raw) else {
            continue;
        };
        if fm.get("status").map(String::as_str) != Some("ok") {
            continue;
        }
        total_doc_tokens += approx_tokens(&body);
        let source_path = fm.get("source").cloned().unwrap_or_default();
        let doc_path = format!(".ultron/docs/{stem}.md");

        for (heading, content) in split_markdown_sections(&body) {
            let heading_low = heading.to_ascii_lowercase();
            let body_low = content.to_ascii_lowercase();
            let mut score = 0usize;
            for kw in &keywords {
                if heading_low.contains(kw) {
                    score += 3;
                }
                if body_low.contains(kw) {
                    score += 1;
                }
            }
            if score > 0 {
                candidates.push((score, doc_path.clone(), source_path.clone(), heading, content));
            }
        }
    }

    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.3.cmp(&b.3)));

    let mut slices = Vec::new();
    let mut used_tokens = 0usize;
    for (score, doc_path, source_path, heading, content) in candidates {
        if used_tokens >= max_tokens {
            break;
        }
        let remaining_tokens = max_tokens - used_tokens;
        let tok = approx_tokens(&content);
        if tok <= remaining_tokens {
            used_tokens += tok;
            slices.push(DocSlice {
                doc_path,
                source_path,
                heading,
                tokens: tok,
                score,
                content,
            });
        } else if remaining_tokens > 0 {
            let budget_chars = remaining_tokens * 4;
            let clipped = if budget_chars > 4 {
                let prefix = truncate_utf8_chars(&content, budget_chars - 4);
                format!("{}\n...", prefix.trim_end())
            } else {
                truncate_utf8_chars(&content, budget_chars)
            };
            let clipped_tok = approx_tokens(&clipped);
            used_tokens += clipped_tok;
            slices.push(DocSlice {
                doc_path,
                source_path,
                heading,
                tokens: clipped_tok,
                score,
                content: clipped,
            });
            break;
        }
    }

    let savings_pct = if total_doc_tokens > 0 && used_tokens <= total_doc_tokens {
        ((total_doc_tokens - used_tokens) as f64 / total_doc_tokens as f64) * 100.0
    } else {
        0.0
    };

    Ok(SliceReport {
        query: query.to_string(),
        max_tokens,
        total_doc_tokens,
        sliced_tokens: used_tokens,
        savings_pct,
        slices,
    })
}

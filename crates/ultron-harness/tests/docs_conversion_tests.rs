//! Positive, negative, Windows, security, and UTF-8 boundary tests for `ultron_harness::docs`.

use std::fs;
use std::path::Path;

use ultron_harness::{
    list_embedded_docs, read_docs_index, slice_docs_for_query, sync_inbox_docs, DocStatus,
};

struct TempDir {
    path: std::path::PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "ultron_docs_test_{prefix}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self { path: dir }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn test_sync_empty_and_missing_inbox_is_clean() {
    let dir = TempDir::new("empty");
    let report = sync_inbox_docs(dir.path()).unwrap();
    assert_eq!(report.total_files, 0);
    assert_eq!(report.converted_count, 0);
    assert!(Path::new(&report.index_path).is_file());
    assert!(list_embedded_docs(dir.path()).unwrap().is_empty());

    let slice = slice_docs_for_query(dir.path(), "pricing", 500).unwrap();
    assert!(slice.slices.is_empty());
    assert_eq!(slice.total_doc_tokens, 0);
}

#[test]
fn test_formats_cache_pruning_and_windows_collision_safety() {
    let dir = TempDir::new("formats");
    let inbox = dir.path().join(".ultron/inbox");
    fs::create_dir_all(inbox.join("sub")).unwrap();

    // Windows case-insensitive INDEX.md collision & reserved Windows device name `con.txt`
    fs::write(inbox.join("INDEX.md"), "# User Spec Index\nHello\n").unwrap();
    fs::write(inbox.join("con.txt"), "Reserved Windows stem test").unwrap();
    // Duplicate nested filenames
    fs::write(inbox.join("notes.txt"), "Root notes").unwrap();
    fs::write(inbox.join("sub/notes.txt"), "Sub notes").unwrap();

    // CSV with quoted commas and > 200 rows truncation
    let mut csv = String::from("name,price,note\n");
    for i in 0..205 {
        csv.push_str(&format!("\"Item, {i}\",{i},row-{i}\n"));
    }
    fs::write(inbox.join("pricing.csv"), &csv).unwrap();

    // HTML with <script>, <style>, and entities
    fs::write(
        inbox.join("guide.html"),
        "<html><head><style>body{color:red}</style><script>alert('xss')</script></head><body><h1>API &amp; Auth</h1><p>Use &lt;Bearer&gt; tokens.</p></body></html>",
    )
    .unwrap();

    // JSON & TOML
    fs::write(
        inbox.join("schema.json"),
        r#"{"version":1,"routes":["/a"]}"#,
    )
    .unwrap();
    fs::write(inbox.join("bad.json"), "{ invalid json").unwrap();

    // Binary NUL byte & PDF stub
    fs::write(inbox.join("scan.pdf"), b"%PDF-1.4\x00binary").unwrap();
    fs::write(inbox.join("blob.bin"), [0u8, 159, 146, 150]).unwrap();

    let report1 = sync_inbox_docs(dir.path()).unwrap();
    assert_eq!(report1.total_files, 10);
    assert_eq!(report1.converted_count, 10);
    assert_eq!(report1.skipped_cached, 0);

    // Master INDEX.md must NOT be overwritten by inbox/INDEX.md
    let master_index = fs::read_to_string(dir.path().join(".ultron/docs/INDEX.md")).unwrap();
    assert!(master_index.contains("# Ultron Embedded Docs Index"));
    assert!(master_index.contains(".ultron/inbox/INDEX.md"));

    // Reserved con.txt got hashed slug, not `con.md`
    assert!(!dir.path().join(".ultron/docs/con.md").exists());
    assert!(report1
        .docs
        .iter()
        .any(|d| d.source_path == ".ultron/inbox/con.txt" && d.slug.starts_with("con-")));

    // CSV truncated at 200 rows + escaped quoted comma
    let csv_doc = report1
        .docs
        .iter()
        .find(|d| d.source_path == ".ultron/inbox/pricing.csv")
        .unwrap();
    let csv_md = fs::read_to_string(dir.path().join(&csv_doc.doc_path)).unwrap();
    assert!(csv_md.contains("Item, 0"));
    assert!(csv_md.contains("Truncated to 200 data rows"));

    // HTML stripped script/style & unescaped entities
    let html_doc = report1
        .docs
        .iter()
        .find(|d| d.source_path == ".ultron/inbox/guide.html")
        .unwrap();
    let html_md = fs::read_to_string(dir.path().join(&html_doc.doc_path)).unwrap();
    assert!(!html_md.contains("alert('xss')"));
    assert!(!html_md.contains("color:red"));
    assert!(html_md.contains("# API & Auth"));
    assert!(html_md.contains("<Bearer>"));

    // Status checks for bad JSON (still Ok with warning), PDF (NeedsOcr), and bin (UnsupportedBinary)
    assert_eq!(
        report1
            .docs
            .iter()
            .find(|d| d.source_path == ".ultron/inbox/bad.json")
            .unwrap()
            .status,
        DocStatus::Ok
    );
    assert_eq!(
        report1
            .docs
            .iter()
            .find(|d| d.source_path == ".ultron/inbox/scan.pdf")
            .unwrap()
            .status,
        DocStatus::NeedsOcr
    );
    assert_eq!(
        report1
            .docs
            .iter()
            .find(|d| d.source_path == ".ultron/inbox/blob.bin")
            .unwrap()
            .status,
        DocStatus::UnsupportedBinary
    );

    // 2nd sync skips unchanged via SHA-256 cache
    let report2 = sync_inbox_docs(dir.path()).unwrap();
    assert_eq!(report2.converted_count, 0);
    assert_eq!(report2.skipped_cached, 10);

    // Deleting an inbox file prunes its managed doc on next sync
    fs::remove_file(inbox.join("sub/notes.txt")).unwrap();
    let report3 = sync_inbox_docs(dir.path()).unwrap();
    assert_eq!(report3.total_files, 9);
    assert_eq!(report3.pruned_count, 1);
}

#[test]
fn test_slicer_respects_fences_utf8_and_zero_boundaries() {
    let dir = TempDir::new("slicer");
    let inbox = dir.path().join(".ultron/inbox");
    fs::create_dir_all(&inbox).unwrap();

    fs::write(
        inbox.join("spec.md"),
        "\u{feff}# Overview\nGeneral intro text.\n\n## Code Example\n```python\n# not a heading about billing\ndef calc():\n    return 1\n```\n\n## Stripe Billing\nWebhook billing validation with multi-byte text: България €100 🚀 repeated details for truncation check.\n",
    )
    .unwrap();

    sync_inbox_docs(dir.path()).unwrap();

    // Empty query & zero budget return cleanly
    assert!(slice_docs_for_query(dir.path(), "", 500)
        .unwrap()
        .slices
        .is_empty());
    assert!(slice_docs_for_query(dir.path(), "billing", 0)
        .unwrap()
        .slices
        .is_empty());

    // Fenced `# not a heading about billing` must NOT split Code Example into a fake heading
    let docs = list_embedded_docs(dir.path()).unwrap();
    assert!(!docs[0].sections.iter().any(|s| s.contains("not a heading")));

    // Multi-byte UTF-8 truncation within small token budget never panics
    let res = slice_docs_for_query(dir.path(), "stripe billing", 20).unwrap();
    assert_eq!(res.slices.len(), 1);
    assert_eq!(res.slices[0].heading, "Stripe Billing");
    assert!(res.slices[0].content.contains("България"));
}

#[test]
fn test_oversized_file_stub_and_symlink_skip() {
    let dir = TempDir::new("limits");
    let inbox = dir.path().join(".ultron/inbox");
    fs::create_dir_all(&inbox).unwrap();

    // Oversized file (10 MiB + 1 byte) -> TooLarge stub, cached on 2nd sync
    let huge = vec![b'a'; 10 * 1024 * 1024 + 1];
    fs::write(inbox.join("huge.txt"), huge).unwrap();

    // Best-effort symlink guard check (Windows requires Dev Mode / Admin for symlink_file)
    let outside = dir.path().join("secret.txt");
    fs::write(&outside, "outside secret").unwrap();
    #[cfg(windows)]
    let symlink_created =
        std::os::windows::fs::symlink_file(&outside, inbox.join("link.txt")).is_ok();
    #[cfg(unix)]
    let symlink_created = std::os::unix::fs::symlink(&outside, inbox.join("link.txt")).is_ok();

    let report1 = sync_inbox_docs(dir.path()).unwrap();
    assert_eq!(report1.total_files, 1);
    assert_eq!(report1.docs[0].status, DocStatus::TooLarge);
    if symlink_created {
        assert!(!report1
            .docs
            .iter()
            .any(|d| d.source_path.contains("link.txt")));
    }

    let report2 = sync_inbox_docs(dir.path()).unwrap();
    assert_eq!(report2.converted_count, 0);
    assert_eq!(report2.skipped_cached, 1);
}

#[test]
fn test_html_tag_boundaries_source_rename_toml_tsv_crlf_and_tiny_budget() {
    let dir = TempDir::new("edge_cases");
    let inbox = dir.path().join(".ultron/inbox");
    fs::create_dir_all(&inbox).unwrap();

    // 1. HTML prefix collision (<scripture>, <stylesheet>), spaced closing tag, and unclosed <script>
    fs::write(
        inbox.join("edge.html"),
        "<html><body><script>bad()</script ><style>body{}</style><p><scripture>Verse 1</scripture> and <stylesheet>Sheet</stylesheet></p><script>unclosed<p>After unclosed</p></body></html>",
    )
    .unwrap();

    // 2. TOML & TSV + read_docs_index
    fs::write(
        inbox.join("settings.toml"),
        "[api]\nmodel = \"gpt-4o-mini\"\n",
    )
    .unwrap();
    fs::write(inbox.join("rates.tsv"), "tier\trate\npro\t29\n").unwrap();

    // 3. Initial doc for SHA-identical source_path move check (my_notes.txt -> my-notes.txt share slug `my-notes`)
    fs::write(inbox.join("my_notes.txt"), "Identical payload body").unwrap();

    // 4. Non-Ultron user .md in .ultron/docs/ must NOT be pruned
    let docs_dir = dir.path().join(".ultron/docs");
    fs::create_dir_all(&docs_dir).unwrap();
    fs::write(docs_dir.join("manual_note.md"), "# Human Note\nKeep me.\n").unwrap();

    let r1 = sync_inbox_docs(dir.path()).unwrap();
    assert_eq!(r1.total_files, 4);
    assert!(docs_dir.join("manual_note.md").is_file());
    let index_text = read_docs_index(dir.path()).unwrap().unwrap();
    assert!(index_text.contains("settings.toml"));
    assert!(index_text.contains("rates.tsv"));

    let edge_doc = r1
        .docs
        .iter()
        .find(|d| d.source_path == ".ultron/inbox/edge.html")
        .unwrap();
    let edge_md = fs::read_to_string(dir.path().join(&edge_doc.doc_path)).unwrap();
    assert!(!edge_md.contains("bad()"));
    assert!(!edge_md.contains("body{}"));
    assert!(edge_md.contains("Verse 1"));
    assert!(edge_md.contains("Sheet"));
    assert!(edge_md.contains("After unclosed"));

    // Delete my_notes.txt and recreate my-notes.txt with IDENTICAL bytes -> cache must NOT keep stale source_path
    fs::remove_file(inbox.join("my_notes.txt")).unwrap();
    fs::write(inbox.join("my-notes.txt"), "Identical payload body").unwrap();
    let r2 = sync_inbox_docs(dir.path()).unwrap();
    let moved = r2
        .docs
        .iter()
        .find(|d| d.slug == "my-notes")
        .expect("my-notes slug should exist");
    assert_eq!(moved.source_path, ".ultron/inbox/my-notes.txt");
    assert_eq!(r2.converted_count, 1);

    // Convert a generated doc to CRLF -> list_embedded_docs and slicer still parse frontmatter
    let moved_path = dir.path().join(&moved.doc_path);
    let lf_raw = fs::read_to_string(&moved_path).unwrap();
    fs::write(&moved_path, lf_raw.replace('\n', "\r\n")).unwrap();
    let listed = list_embedded_docs(dir.path()).unwrap();
    assert!(listed
        .iter()
        .any(|d| d.source_path == ".ultron/inbox/my-notes.txt"));

    // Tiny positive budget in 1..15 (max_tokens = 3) returns a clipped slice without overflowing budget
    let tiny = slice_docs_for_query(dir.path(), "identical payload", 3).unwrap();
    assert_eq!(tiny.slices.len(), 1);
    assert!(tiny.sliced_tokens <= 3, "got {}", tiny.sliced_tokens);
}

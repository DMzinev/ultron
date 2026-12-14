//! CLI subcommands for `.ultron/inbox/` -> `.ultron/docs/*.md` conversion and slicing.

use std::path::Path;

use anyhow::Result;
use colored::Colorize;
use ultron_harness::{list_embedded_docs, slice_docs_for_query, sync_inbox_docs};

pub fn handle_docs_sync(root: &Path, json: bool) -> Result<()> {
    let report = sync_inbox_docs(root)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    println!("{}", "Embedded Docs Synced".green().bold());
    println!("  Inbox     : {}", report.inbox_dir);
    println!("  Docs Dir  : {}", report.docs_dir);
    println!(
        "  Files     : {} total ({} converted, {} cached, {} pruned)",
        report.total_files, report.converted_count, report.skipped_cached, report.pruned_count
    );
    println!(
        "  Volume    : {} raw bytes -> {} md tokens",
        report.raw_total_bytes, report.md_total_tokens
    );
    for doc in &report.docs {
        println!(
            "    - {} [{}] ({} tokens)",
            doc.doc_path,
            doc.status.as_str(),
            doc.md_tokens
        );
    }
    Ok(())
}

pub fn handle_docs_list(root: &Path, json: bool) -> Result<()> {
    let docs = list_embedded_docs(root)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&docs)?);
        return Ok(());
    }
    if docs.is_empty() {
        println!("No embedded docs in .ultron/docs/. Drop files into .ultron/inbox/ and run `ultron docs sync`.");
        return Ok(());
    }
    for doc in docs {
        println!(
            "{} <- {} [{}] ({} tokens, {} section(s))",
            doc.doc_path.cyan(),
            doc.source_path,
            doc.status.as_str(),
            doc.md_tokens,
            doc.sections.len()
        );
    }
    Ok(())
}

pub fn handle_docs_slice(root: &Path, query: &str, budget: usize, json: bool) -> Result<()> {
    let report = slice_docs_for_query(root, query, budget)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    if report.slices.is_empty() {
        println!(
            "No matching sections for '{}' (budget={} tokens, indexed={} tokens).",
            report.query, report.max_tokens, report.total_doc_tokens
        );
        return Ok(());
    }
    println!(
        "Sliced {} section(s): {} / {} tokens ({:.1}% saved)",
        report.slices.len(),
        report.sliced_tokens,
        report.total_doc_tokens,
        report.savings_pct
    );
    for s in &report.slices {
        println!(
            "\n--- {} :: {} ({} tokens, score={}) ---\n{}",
            s.doc_path.cyan(),
            s.heading.bold(),
            s.tokens,
            s.score,
            s.content
        );
    }
    Ok(())
}

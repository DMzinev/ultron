//! Vision contract CLI commands (`ultron vision ...`).

use std::path::Path;

use anyhow::{bail, Result};
use colored::Colorize;
use ultron_core::{PosixPath, StructuralRule};
use ultron_harness::{format_structural_rule, HarnessWorkspace};

use crate::{RuleAction, VisionAction};

pub fn handle_vision(root: &Path, action: Option<VisionAction>) -> Result<()> {
    let ws = HarnessWorkspace::open(root)?;
    let vp = ws.vision_path();

    match action.unwrap_or(VisionAction::Show { json: false }) {
        VisionAction::Show { json } => {
            let doc = ws.require_vision()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&doc)?);
                return Ok(());
            }
            let status_label = if doc.dirty {
                "DIRTY (tampered while locked)".red().bold()
            } else if doc.locked {
                "LOCKED".green().bold()
            } else {
                "UNLOCKED".yellow().bold()
            };
            println!("Vision Status : {status_label}");
            println!("Content Hash  : {}", doc.content_hash);
            println!("Summary       : {}", doc.summary);
            if !doc.rules.is_empty() {
                println!("Rules         :");
                for rule in &doc.rules {
                    println!("  - {}", format_structural_rule(rule));
                }
            }
        }
        VisionAction::Lock => {
            if !vp.is_file() {
                bail!(
                    "No .ultron/vision.md found in '{}'. Run 'ultron init' first.",
                    ws.repo_root.display()
                );
            }
            let doc = ws.store.lock_vision(&ws.repo_id, &vp)?;
            println!(
                "{} (hash: {})",
                "Vision LOCKED".green().bold(),
                doc.content_hash
            );
        }
        VisionAction::Unlock => {
            ws.store.unlock_vision(&ws.repo_id)?;
            println!("{}", "Vision UNLOCKED".yellow().bold());
        }
        VisionAction::AddRule { rule } => {
            let mut doc = ws.require_vision()?;
            let new_rule = match rule {
                RuleAction::Protected { glob } => {
                    StructuralRule::ProtectedPath(PosixPath::new(glob).as_str().to_string())
                }
                RuleAction::ForbidImport { from, to } => StructuralRule::ForbidImport {
                    from: PosixPath::new(from).as_str().to_string(),
                    to: PosixPath::new(to).as_str().to_string(),
                },
                RuleAction::MaxComplexity { limit } => StructuralRule::MaxComplexity(limit),
            };
            if !doc.rules.contains(&new_rule) {
                doc.rules.push(new_rule.clone());
            }
            let expected = doc.content_hash.clone();
            let saved = ws
                .store
                .save_vision_atomic(&ws.repo_id, &vp, &doc, Some(&expected))?;
            println!(
                "{} {} (hash: {})",
                "Added structural rule:".green().bold(),
                format_structural_rule(&new_rule),
                saved.content_hash
            );
        }
    }
    Ok(())
}

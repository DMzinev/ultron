//! Prompt packet renderers across Markdown, Claude XML, Cursor, and JSON formats.

use std::fmt::Write as _;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ultron_core::StructuralRule;

use crate::error::HarnessError;

/// Token-budgeted surgical context packet compiled for a single step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SurgicalPacket {
    pub step_id: String,
    #[serde(default)]
    pub step_title: String,
    #[serde(default)]
    pub step_intent: String,
    pub vision_summary: String,
    pub non_goals: Vec<String>,
    pub structural_rules: Vec<StructuralRule>,
    pub allowed_files: Vec<String>,
    pub forbidden_files: Vec<String>,
    pub acceptance_criteria: Vec<String>,
    pub verify_cmd: Option<String>,
    pub prior_remediation: Option<String>,
    #[serde(default)]
    pub human_feedback: Option<String>,
    #[serde(default)]
    pub pinned_files: Vec<String>,
    #[serde(default)]
    pub doc_slices: Vec<String>,
    pub target_signatures: Vec<String>,
    pub caller_signatures: Vec<String>,
    pub dependency_signatures: Vec<String>,
    pub packet_tokens: usize,
    pub neighborhood_baseline_tokens: usize,
    pub compression_pct: f64,
}

/// Output format for rendered surgical context packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketFormat {
    Markdown,
    ClaudeXml,
    Cursor,
    Json,
}

impl FromStr for PacketFormat {
    type Err = HarnessError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "markdown" | "md" => Ok(Self::Markdown),
            "claude" | "claude_xml" | "xml" => Ok(Self::ClaudeXml),
            "cursor" => Ok(Self::Cursor),
            "json" => Ok(Self::Json),
            other => Err(HarnessError::RunnerFailed(format!(
                "Unsupported packet format '{other}'. Expected markdown, claude_xml, cursor, or json."
            ))),
        }
    }
}

/// Format a `StructuralRule` into its canonical single-line human-readable representation.
pub fn format_structural_rule(rule: &StructuralRule) -> String {
    match rule {
        StructuralRule::ProtectedPath(p) => format!("protected: {p}"),
        StructuralRule::ForbidImport { from, to } => format!("forbid_import: {from} -> {to}"),
        StructuralRule::MaxComplexity(max) => format!("max_complexity: {max}"),
    }
}

fn push_md_list(out: &mut String, heading: &str, items: &[String]) {
    if items.is_empty() {
        return;
    }
    let _ = writeln!(out, "\n## {heading}");
    for item in items {
        let _ = writeln!(out, "- {item}");
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn push_xml_list(out: &mut String, tag: &str, item_tag: &str, items: &[String]) {
    if items.is_empty() {
        return;
    }
    let _ = writeln!(out, "  <{tag}>");
    for item in items {
        let _ = writeln!(out, "    <{item_tag}>{}</{item_tag}>", xml_escape(item));
    }
    let _ = writeln!(out, "  </{tag}>");
}

/// Render a `SurgicalPacket` into the requested prompt format.
pub fn render_packet(packet: &SurgicalPacket, format: PacketFormat) -> String {
    match format {
        PacketFormat::Markdown => render_markdown(packet),
        PacketFormat::ClaudeXml => render_claude_xml(packet),
        PacketFormat::Cursor => render_cursor(packet),
        PacketFormat::Json => {
            serde_json::to_string_pretty(packet).unwrap_or_else(|_| "{}".to_string())
        }
    }
}

fn render_markdown(packet: &SurgicalPacket) -> String {
    let mut out = String::new();
    if packet.step_title.trim().is_empty() {
        let _ = writeln!(out, "# Step {}", packet.step_id);
    } else {
        let _ = writeln!(
            out,
            "# Step {}: {}",
            packet.step_id,
            packet.step_title.trim()
        );
    }

    if !packet.step_intent.trim().is_empty()
        && packet.step_intent.trim() != packet.step_title.trim()
    {
        let _ = writeln!(out, "\n## Task\n{}", packet.step_intent.trim());
    }

    if let Some(ref fb) = packet.human_feedback {
        if !fb.trim().is_empty() {
            let _ = writeln!(out, "\n## Human Review Feedback\n{}", fb.trim());
        }
    }

    if !packet.vision_summary.is_empty() {
        let _ = writeln!(out, "\n## Vision\n{}", packet.vision_summary);
    }

    push_md_list(&mut out, "Non-Goals", &packet.non_goals);

    let rules: Vec<String> = packet
        .structural_rules
        .iter()
        .map(format_structural_rule)
        .collect();
    push_md_list(&mut out, "Structural Rules", &rules);

    if !packet.allowed_files.is_empty()
        || !packet.forbidden_files.is_empty()
        || packet.verify_cmd.is_some()
        || !packet.acceptance_criteria.is_empty()
    {
        out.push_str("\n## Contract");
        if !packet.allowed_files.is_empty() {
            let _ = write!(out, "\n- Allowed: {}", packet.allowed_files.join(", "));
        }
        if !packet.forbidden_files.is_empty() {
            let _ = write!(out, "\n- Forbidden: {}", packet.forbidden_files.join(", "));
        }
        if let Some(ref cmd) = packet.verify_cmd {
            let _ = write!(out, "\n- Verify: `{cmd}`");
        }
        for ac in &packet.acceptance_criteria {
            let _ = write!(out, "\n- Accept: {ac}");
        }
        out.push('\n');
    }

    if let Some(ref rem) = packet.prior_remediation {
        let _ = writeln!(out, "\n## Prior Gate Remediation\n{rem}");
    }

    push_md_list(&mut out, "Read-Only Focus Context", &packet.pinned_files);
    if !packet.doc_slices.is_empty() {
        out.push_str("\n## Local Reference Docs\n");
        for slice in &packet.doc_slices {
            let _ = writeln!(out, "{slice}\n");
        }
    }
    push_md_list(&mut out, "Target Signatures", &packet.target_signatures);
    push_md_list(&mut out, "Caller Signatures", &packet.caller_signatures);
    push_md_list(
        &mut out,
        "Dependency Signatures",
        &packet.dependency_signatures,
    );

    out
}

fn render_claude_xml(packet: &SurgicalPacket) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "<surgical_context step_id=\"{}\">",
        xml_escape(&packet.step_id)
    );
    if !packet.step_title.trim().is_empty() {
        let _ = writeln!(
            out,
            "  <title>{}</title>",
            xml_escape(packet.step_title.trim())
        );
    }
    if !packet.step_intent.trim().is_empty() {
        let _ = writeln!(
            out,
            "  <intent>{}</intent>",
            xml_escape(packet.step_intent.trim())
        );
    }
    if let Some(ref fb) = packet.human_feedback {
        if !fb.trim().is_empty() {
            let _ = writeln!(
                out,
                "  <human_feedback>{}</human_feedback>",
                xml_escape(fb.trim())
            );
        }
    }
    if !packet.vision_summary.is_empty() {
        let _ = writeln!(
            out,
            "  <vision>{}</vision>",
            xml_escape(&packet.vision_summary)
        );
    }
    push_xml_list(&mut out, "non_goals", "item", &packet.non_goals);

    let rules: Vec<String> = packet
        .structural_rules
        .iter()
        .map(format_structural_rule)
        .collect();
    push_xml_list(&mut out, "structural_rules", "rule", &rules);
    push_xml_list(&mut out, "allowed_files", "path", &packet.allowed_files);
    push_xml_list(&mut out, "forbidden_files", "path", &packet.forbidden_files);
    push_xml_list(
        &mut out,
        "acceptance_criteria",
        "criterion",
        &packet.acceptance_criteria,
    );

    if let Some(ref cmd) = packet.verify_cmd {
        let _ = writeln!(out, "  <verify_cmd>{}</verify_cmd>", xml_escape(cmd));
    }
    if let Some(ref rem) = packet.prior_remediation {
        let _ = writeln!(out, "  <remediation>{}</remediation>", xml_escape(rem));
    }
    push_xml_list(&mut out, "pinned_files", "path", &packet.pinned_files);
    push_xml_list(&mut out, "doc_slices", "slice", &packet.doc_slices);
    push_xml_list(
        &mut out,
        "target_signatures",
        "signature",
        &packet.target_signatures,
    );
    push_xml_list(
        &mut out,
        "caller_signatures",
        "signature",
        &packet.caller_signatures,
    );
    push_xml_list(
        &mut out,
        "dependency_signatures",
        "signature",
        &packet.dependency_signatures,
    );
    out.push_str("</surgical_context>\n");
    out
}

fn render_cursor(packet: &SurgicalPacket) -> String {
    let globs = if packet.allowed_files.is_empty() {
        "*".to_string()
    } else {
        packet.allowed_files.join(", ")
    };
    let mut out = format!(
        "---\ndescription: Ultron surgical context for {}\nglobs: {}\nalwaysApply: false\n---\n\n",
        packet.step_id, globs
    );
    out.push_str(&render_markdown(packet));
    out
}

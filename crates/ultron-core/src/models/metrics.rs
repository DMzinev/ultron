//! Metrics and risk profiles for Ultron Core.

use serde::{Deserialize, Serialize};

/// Risk tier for an architectural component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum RiskLevel {
    Low,
    Medium,
    High,
    Critical,
}

impl RiskLevel {
    pub fn display_label(&self) -> &'static str {
        match self {
            RiskLevel::Low => "LOW HAZARD",
            RiskLevel::Medium => "MODERATE",
            RiskLevel::High => "HIGH HAZARD",
            RiskLevel::Critical => "CRITICAL ZONE",
        }
    }
}

/// Structural complexity and coupling metrics for a file or module.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComplexityMetrics {
    pub cyclomatic_complexity_max: u32,
    pub cyclomatic_complexity_avg: f64,
    pub afferent_coupling: usize, // Ca: Inbound callers
    pub efferent_coupling: usize, // Ce: Outbound dependencies
    pub instability: f64,         // Ce / (Ca + Ce)
    pub blast_radius_score: f64,  // Transitive reachability weight
}

impl Default for ComplexityMetrics {
    fn default() -> Self {
        Self {
            cyclomatic_complexity_max: 1,
            cyclomatic_complexity_avg: 1.0,
            afferent_coupling: 0,
            efferent_coupling: 0,
            instability: 0.0,
            blast_radius_score: 1.0,
        }
    }
}

/// Complete risk evaluation for a file or component.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RiskProfile {
    pub metrics: ComplexityMetrics,
    pub risk_level: RiskLevel,
    pub is_load_bearing_pillar: bool,
    pub is_hazard_zone: bool,
    pub plain_language_summary: String,
}

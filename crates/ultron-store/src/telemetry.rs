//! Telemetry event persistence and context-compression aggregation.

use rusqlite::params;
use serde::{Deserialize, Serialize};
use ultron_core::TelemetryEvent;

use crate::error::Result;
use crate::SqliteStore;

/// Aggregated context compression and guardrail gate statistics for a repository.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct TelemetrySummary {
    pub total_events: usize,
    pub total_packet_tokens: usize,
    pub total_baseline_tokens: usize,
    pub avg_compression_pct: f64,
    pub gate_pass_count: usize,
    pub gate_fail_count: usize,
    pub total_blocked_count: usize,
}

impl SqliteStore {
    /// Persist a `TelemetryEvent` for `repo_id`.
    pub fn record_telemetry(&self, repo_id: &str, event: &TelemetryEvent) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let created_at = if event.created_at.trim().is_empty() {
            chrono::Utc::now().to_rfc3339()
        } else {
            event.created_at.clone()
        };

        conn.execute(
            r#"INSERT INTO telemetry_events (
                repo_id, step_id, actor, packet_tokens, neighborhood_baseline_tokens,
                gate_passed, blocked_count, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"#,
            params![
                repo_id,
                event.step_id,
                event.actor,
                event.packet_tokens as i64,
                event.neighborhood_baseline_tokens as i64,
                if event.gate_passed { 1_i64 } else { 0_i64 },
                event.blocked_count as i64,
                created_at,
            ],
        )?;
        Ok(())
    }

    /// Compute aggregated telemetry metrics for `repo_id`.
    pub fn telemetry_summary(&self, repo_id: &str) -> Result<TelemetrySummary> {
        let conn = self.conn.lock().unwrap();
        let row = conn.query_row(
            r#"SELECT
                COUNT(*),
                COALESCE(SUM(packet_tokens), 0),
                COALESCE(SUM(neighborhood_baseline_tokens), 0),
                COALESCE(SUM(CASE WHEN gate_passed != 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN gate_passed = 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(blocked_count), 0)
               FROM telemetry_events
               WHERE repo_id = ?1"#,
            [repo_id],
            |r| {
                let count: i64 = r.get(0)?;
                let packet: i64 = r.get(1)?;
                let baseline: i64 = r.get(2)?;
                let passed: i64 = r.get(3)?;
                let failed: i64 = r.get(4)?;
                let blocked: i64 = r.get(5)?;
                Ok((count, packet, baseline, passed, failed, blocked))
            },
        )?;

        let total_packet_tokens = row.1.max(0) as usize;
        let total_baseline_tokens = row.2.max(0) as usize;
        let avg_compression_pct = if total_baseline_tokens > 0 {
            ((total_baseline_tokens as f64 - total_packet_tokens as f64)
                / total_baseline_tokens as f64
                * 100.0)
                .clamp(0.0, 100.0)
        } else {
            0.0
        };

        Ok(TelemetrySummary {
            total_events: row.0.max(0) as usize,
            total_packet_tokens,
            total_baseline_tokens,
            avg_compression_pct,
            gate_pass_count: row.3.max(0) as usize,
            gate_fail_count: row.4.max(0) as usize,
            total_blocked_count: row.5.max(0) as usize,
        })
    }
}

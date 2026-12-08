//! Domain models for Ultron Omniverse Lore entities, invariants, relations, and audits.

use serde::{Deserialize, Serialize};

/// Canonical architectural entity stored in the Omniverse Lore plane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoreEntity {
    pub id: String,
    pub repository_id: String,
    pub category: String,
    pub name: String,
    pub canonical_definition: String,
    pub traits_json: String,
    pub tags: String,
    pub version: u32,
    pub created_at: String,
    pub updated_at: String,
}

impl LoreEntity {
    pub fn new(
        id: impl Into<String>,
        repository_id: impl Into<String>,
        category: impl Into<String>,
        name: impl Into<String>,
        canonical_definition: impl Into<String>,
    ) -> Self {
        let now = chrono::Utc::now().to_rfc3339();
        Self {
            id: id.into(),
            repository_id: repository_id.into(),
            category: category.into(),
            name: name.into(),
            canonical_definition: canonical_definition.into(),
            traits_json: "{}".to_string(),
            tags: String::new(),
            version: 1,
            created_at: now.clone(),
            updated_at: now,
        }
    }
}

/// An invariant or cognitive rule associated with a lore entity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoreInvariant {
    pub id: String,
    pub entity_id: String,
    pub rule_type: String,
    pub severity: String,
    pub expression: String,
    pub rationale: String,
    pub created_at: String,
}

impl LoreInvariant {
    pub fn new(
        id: impl Into<String>,
        entity_id: impl Into<String>,
        rule_type: impl Into<String>,
        severity: impl Into<String>,
        expression: impl Into<String>,
        rationale: impl Into<String>,
    ) -> Self {
        let now = chrono::Utc::now().to_rfc3339();
        Self {
            id: id.into(),
            entity_id: entity_id.into(),
            rule_type: rule_type.into(),
            severity: severity.into(),
            expression: expression.into(),
            rationale: rationale.into(),
            created_at: now,
        }
    }
}

/// A directional relation between two lore entities.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoreRelation {
    pub source_entity_id: String,
    pub target_entity_id: String,
    pub relation_kind: String,
    pub weight: f64,
}

impl LoreRelation {
    pub fn new(
        source_entity_id: impl Into<String>,
        target_entity_id: impl Into<String>,
        relation_kind: impl Into<String>,
        weight: f64,
    ) -> Self {
        Self {
            source_entity_id: source_entity_id.into(),
            target_entity_id: target_entity_id.into(),
            relation_kind: relation_kind.into(),
            weight,
        }
    }
}

/// Audit log record verifying invariant enforcement during an analysis run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoreInvariantAudit {
    pub id: String,
    pub run_id: String,
    pub invariant_id: String,
    pub target_file: String,
    pub status: String,
    pub observed_value: Option<String>,
    pub detected_at: String,
}

impl LoreInvariantAudit {
    pub fn new(
        id: impl Into<String>,
        run_id: impl Into<String>,
        invariant_id: impl Into<String>,
        target_file: impl Into<String>,
        status: impl Into<String>,
        observed_value: Option<String>,
    ) -> Self {
        let now = chrono::Utc::now().to_rfc3339();
        Self {
            id: id.into(),
            run_id: run_id.into(),
            invariant_id: invariant_id.into(),
            target_file: target_file.into(),
            status: status.into(),
            observed_value,
            detected_at: now,
        }
    }
}

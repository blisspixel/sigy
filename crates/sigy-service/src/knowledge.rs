//! Typed temporal memory roles, cutoff semantics, topic projections, and frozen task context (KM-01..KM-03).

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// Maximum passages permitted inside a single frozen task context envelope.
pub const MAX_CONTEXT_PASSAGES: u32 = 64;
/// Maximum graph edges permitted inside a single frozen task context envelope.
pub const MAX_CONTEXT_EDGES: u32 = 128;
/// Maximum UTF-8 JSON bytes permitted for one frozen task context envelope.
pub const MAX_CONTEXT_BYTES: usize = 96 * 1024;
/// Maximum BFS/dependency traversal depth supported for frozen task contexts.
pub const MAX_CONTEXT_DEPTH: u8 = 3;
/// Canonical format identifier stored on versioned context envelopes.
pub const FROZEN_CONTEXT_FORMAT: &str = "sigy-frozen-context-v1";

/// Six non-interchangeable logical memory roles defined by the storage and memory contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryRole {
    /// Immutable canonical sources, recordings, transcripts, translations, and receipts.
    Evidence,
    /// Accepted task scopes, runs, processing/collection grants, and withdrawal receipts.
    TaskEpisode,
    /// Manual claims, candidate sightings, user evidence links, and status revisions.
    ClaimEntity,
    /// Rebuildable projections, adjacency edges, timelines, and topic indexes.
    Navigation,
    /// Finite frozen input envelope bound to a specific task attempt.
    WorkingContext,
    /// Explicitly accepted methods, monitor versions, schedules, and budgets.
    ProcedurePolicy,
}

/// Five distinct clocks kept explicitly separate on stored evidence and topic timelines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimeSemantics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_start_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asserted_time: Option<String>,
    pub catalog_committed_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derivation_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validity_interval: Option<String>,
}

/// Explicit committed revision/log boundary used for knowledge-as-of reconstruction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeCutoff {
    pub log_epoch: String,
    pub cutoff_seq: u64,
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_label: Option<String>,
}

/// Closed set of deterministic, non-inferential topic graph edge relationships.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TopicEdgeKind {
    MonitorFinding,
    FindingBriefing,
    SupersedesCorrection,
    TranslationDerivation,
    MechanicalRepetition,
    ClaimSighting,
}

impl TopicEdgeKind {
    /// Canonical SQL and display representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MonitorFinding => "monitor_finding",
            Self::FindingBriefing => "finding_briefing",
            Self::SupersedesCorrection => "supersedes_correction",
            Self::TranslationDerivation => "translation_derivation",
            Self::MechanicalRepetition => "mechanical_repetition",
            Self::ClaimSighting => "claim_sighting",
        }
    }

    /// Parse a canonical SQL edge kind string.
    ///
    /// # Errors
    /// Fails closed on unknown or corrupted edge kinds.
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "monitor_finding" => Ok(Self::MonitorFinding),
            "finding_briefing" => Ok(Self::FindingBriefing),
            "supersedes_correction" => Ok(Self::SupersedesCorrection),
            "translation_derivation" => Ok(Self::TranslationDerivation),
            "mechanical_repetition" => Ok(Self::MechanicalRepetition),
            "claim_sighting" => Ok(Self::ClaimSighting),
            _ => Err(Error::CatalogIntegrity),
        }
    }
}

/// One typed dependency or corroboration edge inside a read-only topic projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TopicEdge {
    pub kind: TopicEdgeKind,
    pub from_node: String,
    pub to_node: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq_hint: Option<u64>,
    pub unresolved: bool,
}

/// One timeline entry preserving original script, translation, and distinct clocks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TopicTimelineItem {
    pub item_kind: String,
    pub item_id: String,
    pub monitor_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_revision: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation_revision: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cue_ordinal: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_state: Option<String>,
    pub time: TimeSemantics,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_script: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translated_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation_target: Option<String>,
    pub stale_transcript: bool,
    pub stale_translation: bool,
    pub unresolved: bool,
}

/// Read-only inspection view of the rebuildable topic graph and timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TopicProjectionView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor_id: Option<String>,
    pub generation: u64,
    pub log_epoch: String,
    pub watermark_seq: u64,
    pub latest_log_seq: u64,
    pub lag_entries: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cutoff_seq: Option<u64>,
    pub stale_after_restore: bool,
    pub truncated: bool,
    pub nodes_count: u32,
    pub edges: Vec<TopicEdge>,
    pub timeline: Vec<TopicTimelineItem>,
}

/// Explicit finite bounds applied when freezing a working context envelope for a task attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextEnvelopeLimits {
    pub max_passages: u32,
    pub max_edges: u32,
    pub max_bytes: usize,
    pub depth: u8,
}

impl Default for ContextEnvelopeLimits {
    fn default() -> Self {
        Self {
            max_passages: 24,
            max_edges: 64,
            max_bytes: 48 * 1024,
            depth: 2,
        }
    }
}

impl ContextEnvelopeLimits {
    /// Validate caller-supplied bounds so missing or excessive limits fail closed.
    ///
    /// # Errors
    /// Rejects zero bounds or bounds above hard service ceilings.
    pub fn validate(self) -> Result<Self> {
        if self.max_passages == 0 || self.max_passages > MAX_CONTEXT_PASSAGES {
            return Err(Error::InvalidInput("context max_passages out of bounds"));
        }
        if self.max_edges == 0 || self.max_edges > MAX_CONTEXT_EDGES {
            return Err(Error::InvalidInput("context max_edges out of bounds"));
        }
        if self.max_bytes < 512 || self.max_bytes > MAX_CONTEXT_BYTES {
            return Err(Error::InvalidInput("context max_bytes out of bounds"));
        }
        if self.depth == 0 || self.depth > MAX_CONTEXT_DEPTH {
            return Err(Error::InvalidInput("context depth out of bounds"));
        }
        Ok(self)
    }
}

/// One selected passage inside a frozen task context envelope, keeping exact derivations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextPassage {
    pub finding_id: String,
    pub recording_id: String,
    pub source_revision: String,
    pub original_state: String,
    pub transcript_id: String,
    pub transcript_revision: i64,
    pub translation_revision: i64,
    pub translation_target: String,
    pub cue_ordinal: u32,
    pub original_script: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translated: Option<String>,
    pub transcript_profile: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_profile_sha256: Option<String>,
    pub translation_profile: String,
    pub translation_profile_sha256: String,
    pub time: TimeSemantics,
    pub stale_transcript: bool,
    pub stale_translation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omitted_reason: Option<String>,
}

/// Immutable versioned working-context envelope bound to one admitted task attempt (KM-03).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrozenContextEnvelope {
    pub format: String,
    pub task_id: String,
    pub version: u32,
    pub request_id: String,
    pub monitor_id: String,
    pub scope_sha256: String,
    pub cutoff: KnowledgeCutoff,
    pub projection_generation: u64,
    pub limits: ContextEnvelopeLimits,
    pub truncated: bool,
    pub omitted_count: u32,
    pub stale_support_count: u32,
    pub missing_support_count: u32,
    pub unresolved_count: u32,
    pub envelope_bytes: u64,
    pub envelope_sha256: String,
    pub created_ms: i64,
    pub passages: Vec<ContextPassage>,
    pub edges: Vec<TopicEdge>,
    pub claims: Vec<String>,
}

/// Normalize whitespace and letter case without dropping any script for mechanical repetition detection.
#[must_use]
pub fn repetition_key(script: &str) -> String {
    let mut folded = String::new();
    let mut spaced = false;
    for character in script.chars() {
        if character.is_whitespace() {
            spaced = !folded.is_empty();
            continue;
        }
        if spaced {
            folded.push(' ');
            spaced = false;
        }
        folded.extend(character.to_lowercase());
    }
    folded
}

/// Compute a deterministic SHA-256 digest over canonical envelope JSON.
#[must_use]
pub fn envelope_digest(canonical_json: &str) -> String {
    crate::recognition::sha256_hex(
        format!("[\"sigy-frozen-context-v1\",{canonical_json}]").as_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_limits_validate_enforces_exact_ceilings() {
        assert!(ContextEnvelopeLimits::default().validate().is_ok());
        assert!(
            ContextEnvelopeLimits {
                max_passages: 0,
                ..ContextEnvelopeLimits::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            ContextEnvelopeLimits {
                max_passages: MAX_CONTEXT_PASSAGES + 1,
                ..ContextEnvelopeLimits::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            ContextEnvelopeLimits {
                max_bytes: 256,
                ..ContextEnvelopeLimits::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            ContextEnvelopeLimits {
                depth: MAX_CONTEXT_DEPTH + 1,
                ..ContextEnvelopeLimits::default()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn repetition_key_preserves_scripts_while_folding_case_and_whitespace() {
        assert_eq!(repetition_key("  Signal\tAlpha  "), "signal alpha");
        assert_eq!(
            repetition_key("  Diné   bizaad  \n 東京 "),
            "diné bizaad 東京"
        );
        assert_eq!(repetition_key("tIh"), repetition_key("tih"));
        assert_ne!(repetition_key("Diné"), repetition_key("Dine"));
    }

    #[test]
    fn envelope_digest_matches_deterministically() {
        let a = envelope_digest("{\"task_id\":\"t1\"}");
        let b = envelope_digest("{\"task_id\":\"t1\"}");
        let c = envelope_digest("{\"task_id\":\"t2\"}");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.len(), 64);
    }
}

//! Offline monitor term recall and term-boosted candidate pass evaluation (#87).
//!
//! Keeps boosted candidate hits strictly separate from published transcript revisions,
//! monitor matches, analysis search, task evidence, and report bundles. Candidate hits
//! point back to source audio spans and never modify the published record without an
//! explicit listener correction.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::recognition::quote_stability::TimeSpanMs;

pub mod eval;
pub mod hotwords;
#[cfg(test)]
mod tests;

pub use eval::{
    BoostDecision, BoostRejectionReason, DEFAULT_MAX_FALSE_INSERTIONS_PER_HOUR_PER_TERM,
    DEFAULT_MAX_PRECISION_DROP_PP, DEFAULT_MAX_RTF_OVERHEAD, DEFAULT_MIN_RECALL_GAIN_PP,
    DEFAULT_MIN_TERM_INSTANCES_PER_LANGUAGE, LanguageBoostMetrics, PairedTermClip,
    PerTermBoostMetrics, TermBoostEvalConfig, TermBoostEvalReport, TermRecallMetrics,
    evaluate_term_boost_pass,
};
pub use hotwords::{
    CompiledHotword, CompiledHotwordPlan, DEFAULT_HOTWORD_WEIGHT, HotwordSkipReason,
    MAX_HOTWORD_BYTES, MAX_HOTWORD_WEIGHT, MAX_HOTWORDS, MIN_HOTWORD_WEIGHT,
    ModelHotwordCapabilities, MonitorTermSpec, SkippedHotword, compile_hotwords,
};

/// Canonical notice attached to every boosted candidate record and evaluation report.
pub const CANDIDATE_NOT_THE_RECORD_NOTICE: &str = "term-boosted candidate hits never modify the published transcript; listen to source audio before quoting or correcting";

/// Exact monitor comparator identifier matching `sigy_service::monitor::term_matches`.
pub const TERM_MATCHER_ID: &str = "sigy-monitor-term-matches-v1";

/// Typed validation errors for offline term-boost compilation and evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermBoostError {
    EmptyInput(&'static str),
    LimitExceeded {
        field: &'static str,
        count: usize,
        max: usize,
    },
    InvalidField {
        field: &'static str,
        detail: String,
    },
    DuplicateIdentifier {
        field: &'static str,
        id: String,
    },
    SplitLeakage {
        recording_id: String,
    },
    NegativeControlInReference {
        term_id: String,
        clip_id: String,
    },
    NumericRange(&'static str),
}

impl fmt::Display for TermBoostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyInput(field) => write!(f, "{field} must not be empty"),
            Self::LimitExceeded { field, count, max } => {
                write!(f, "{field} count {count} exceeds limit {max}")
            }
            Self::InvalidField { field, detail } => write!(f, "invalid {field}: {detail}"),
            Self::DuplicateIdentifier { field, id } => write!(f, "duplicate {field}: {id}"),
            Self::SplitLeakage { recording_id } => {
                write!(
                    f,
                    "recording '{recording_id}' appears in both design and holdout splits"
                )
            }
            Self::NegativeControlInReference { term_id, clip_id } => {
                write!(
                    f,
                    "negative-control term '{term_id}' matches reference text in clip '{clip_id}'"
                )
            }
            Self::NumericRange(field) => {
                write!(f, "{field} exceeds exact numeric conversion range")
            }
        }
    }
}

impl std::error::Error for TermBoostError {}

/// Policy controlling whether MCP clients may inspect boosted candidate records.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpCandidatePolicy {
    /// MCP clients cannot read boosted candidates (prevents unverified `analysis_correct`).
    #[default]
    Denied,
    /// MCP clients may read candidates as unverified audio pointers, never promote directly.
    ReadOnlyNeverPromote,
}

/// Separate record kind for a boosted candidate hit pointing to source audio.
///
/// Never stored as a `TranscriptRevision`. The unbiased revision remains the record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoostedCandidateRecord {
    pub candidate_id: String,
    pub recording_id: String,
    pub transcript_revision_id: String,
    pub term_id: String,
    pub term_literal: String,
    pub language: String,
    pub audio_span: TimeSpanMs,
    pub matched_excerpt: String,
    pub model_profile_id: String,
    pub hotword_weight: f32,
    pub boosted_only: bool,
    pub promoted_by_correction: bool,
    pub notice: String,
}

impl BoostedCandidateRecord {
    /// Construct a validated boosted candidate record that has not been promoted.
    ///
    /// # Errors
    /// Returns [`TermBoostError::InvalidField`] if identifiers, excerpt, or weight are invalid.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        recording_id: impl Into<String>,
        transcript_revision_id: impl Into<String>,
        term_id: impl Into<String>,
        term_literal: impl Into<String>,
        language: impl Into<String>,
        audio_span: TimeSpanMs,
        matched_excerpt: impl Into<String>,
        model_profile_id: impl Into<String>,
        hotword_weight: f32,
        boosted_only: bool,
    ) -> Result<Self, TermBoostError> {
        let recording_id = recording_id.into();
        let transcript_revision_id = transcript_revision_id.into();
        let term_id = term_id.into();
        let term_literal = term_literal.into();
        let language = language.into();
        let matched_excerpt = matched_excerpt.into();
        let model_profile_id = model_profile_id.into();

        for (field, val) in [
            ("recording_id", recording_id.as_str()),
            ("transcript_revision_id", transcript_revision_id.as_str()),
            ("term_id", term_id.as_str()),
            ("term_literal", term_literal.as_str()),
            ("language", language.as_str()),
            ("matched_excerpt", matched_excerpt.as_str()),
            ("model_profile_id", model_profile_id.as_str()),
        ] {
            if val.trim().is_empty() || val.chars().any(char::is_control) {
                return Err(TermBoostError::InvalidField {
                    field,
                    detail: "must be non-empty without control characters".to_owned(),
                });
            }
        }
        if !hotword_weight.is_finite()
            || !(MIN_HOTWORD_WEIGHT..=MAX_HOTWORD_WEIGHT).contains(&hotword_weight)
        {
            return Err(TermBoostError::InvalidField {
                field: "hotword_weight",
                detail: format!(
                    "must be finite within [{MIN_HOTWORD_WEIGHT}, {MAX_HOTWORD_WEIGHT}]"
                ),
            });
        }

        let mut hasher = Sha256::new();
        hasher.update(b"sigy-term-boost-candidate-v1\0");
        for part in [
            recording_id.as_str(),
            transcript_revision_id.as_str(),
            term_id.as_str(),
            model_profile_id.as_str(),
        ] {
            hasher.update(part.as_bytes());
            hasher.update(b"\0");
        }
        hasher.update(audio_span.start_ms.to_le_bytes());
        hasher.update(audio_span.end_ms.to_le_bytes());
        let digest = hasher.finalize();
        let candidate_id = format!("cand-{}", hex_prefix(&digest, 12));

        Ok(Self {
            candidate_id,
            recording_id,
            transcript_revision_id,
            term_id,
            term_literal,
            language,
            audio_span,
            matched_excerpt,
            model_profile_id,
            hotword_weight,
            boosted_only,
            promoted_by_correction: false,
            notice: CANDIDATE_NOT_THE_RECORD_NOTICE.to_owned(),
        })
    }
}

/// Coverage accounting for term-boosted candidate scans, kept separate from `transcribed_us`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TermScanCoverage {
    /// Total audio duration scanned by a term-boosted candidate pass, in microseconds.
    pub term_scanned_us: u64,
    /// Number of clips scanned with at least one encodable hotword.
    pub boosted_clips: u32,
    /// Number of clips left unboosted because no terms were encodable for the model.
    pub unboosted_clips: u32,
    /// Number of separate candidate hits emitted (never counted as published transcript hits).
    pub candidate_hits: u32,
}

impl TermScanCoverage {
    /// Record one scanned clip without altering `SourceCoverage::transcribed_us`.
    pub fn record_clip(&mut self, duration_us: u64, boosted: bool, candidate_hits: u32) {
        if boosted {
            self.term_scanned_us = self.term_scanned_us.saturating_add(duration_us);
            self.boosted_clips = self.boosted_clips.saturating_add(1);
            self.candidate_hits = self.candidate_hits.saturating_add(candidate_hits);
        } else {
            self.unboosted_clips = self.unboosted_clips.saturating_add(1);
        }
    }
}

/// Snapshot of downstream surfaces checked for candidate leakage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CandidateIsolationInput {
    pub mcp_policy: McpCandidatePolicy,
    pub candidate_ids: Vec<String>,
    pub promoted_correction_candidate_ids: Vec<String>,
    pub monitor_match_ids: Vec<String>,
    pub analysis_search_ids: Vec<String>,
    pub task_evidence_ids: Vec<String>,
    pub report_bundle_ids: Vec<String>,
    pub mcp_exposed_candidate_ids: Vec<String>,
    pub mcp_auto_promoted_candidate_ids: Vec<String>,
}

/// Specific isolation violation caught by [`check_candidate_isolation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "surface")]
pub enum CandidateIsolationViolation {
    MonitorMatchesLeak { candidate_id: String },
    AnalysisSearchLeak { candidate_id: String },
    TaskEvidenceLeak { candidate_id: String },
    ReportBundleLeak { candidate_id: String },
    McpReadPolicyViolation { candidate_id: String },
    McpUnconfirmedPromotion { candidate_id: String },
}

/// Deterministic audit proving unconfirmed candidates stay out of published records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateIsolationAudit {
    pub mcp_policy: McpCandidatePolicy,
    pub checked_candidates: usize,
    pub isolated: bool,
    pub violations: Vec<CandidateIsolationViolation>,
    pub notice: String,
}

/// Audit that no unpromoted candidate ID leaked into published reader surfaces or MCP corrections.
#[must_use]
pub fn check_candidate_isolation(input: &CandidateIsolationInput) -> CandidateIsolationAudit {
    let all_candidates: BTreeSet<&str> = input.candidate_ids.iter().map(String::as_str).collect();
    let promoted: BTreeSet<&str> = input
        .promoted_correction_candidate_ids
        .iter()
        .map(String::as_str)
        .collect();
    let unpromoted: BTreeSet<&str> = all_candidates.difference(&promoted).copied().collect();

    let mut violations = Vec::new();
    for id in &input.monitor_match_ids {
        if unpromoted.contains(id.as_str()) {
            violations.push(CandidateIsolationViolation::MonitorMatchesLeak {
                candidate_id: id.clone(),
            });
        }
    }
    for id in &input.analysis_search_ids {
        if unpromoted.contains(id.as_str()) {
            violations.push(CandidateIsolationViolation::AnalysisSearchLeak {
                candidate_id: id.clone(),
            });
        }
    }
    for id in &input.task_evidence_ids {
        if unpromoted.contains(id.as_str()) {
            violations.push(CandidateIsolationViolation::TaskEvidenceLeak {
                candidate_id: id.clone(),
            });
        }
    }
    for id in &input.report_bundle_ids {
        if unpromoted.contains(id.as_str()) {
            violations.push(CandidateIsolationViolation::ReportBundleLeak {
                candidate_id: id.clone(),
            });
        }
    }
    if input.mcp_policy == McpCandidatePolicy::Denied {
        for id in &input.mcp_exposed_candidate_ids {
            if all_candidates.contains(id.as_str()) {
                violations.push(CandidateIsolationViolation::McpReadPolicyViolation {
                    candidate_id: id.clone(),
                });
            }
        }
    }
    for id in &input.mcp_auto_promoted_candidate_ids {
        if all_candidates.contains(id.as_str()) {
            violations.push(CandidateIsolationViolation::McpUnconfirmedPromotion {
                candidate_id: id.clone(),
            });
        }
    }

    CandidateIsolationAudit {
        mcp_policy: input.mcp_policy,
        checked_candidates: all_candidates.len(),
        isolated: violations.is_empty(),
        violations,
        notice: CANDIDATE_NOT_THE_RECORD_NOTICE.to_owned(),
    }
}

pub(crate) fn hex_prefix(bytes: &[u8], byte_len: usize) -> String {
    let mut out = String::with_capacity(byte_len * 2);
    for byte in bytes.iter().take(byte_len) {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

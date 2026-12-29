//! Offline paired-window quote boundary stability comparison and decision-rule evaluation.
//!
//! Implements the offline experimental protocol for issue #104 without altering live
//! published transcripts, monitor matching, or translation behavior. Two-pass agreement
//! never verifies a quote, and every compared or skipped candidate retains a source
//! replay link.

use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub mod compare;
pub mod eval;
pub mod planner;
#[cfg(test)]
mod tests;

pub use compare::{
    ComparisonNormalization, MappedCue, MappedWord, PairedPassInput, PairedQuoteComparison,
    PassTranscript, StabilitySignal, TimedWord, TimingAmbiguity, WindowCue, compare_paired_passes,
};
pub use eval::{
    BootstrapInterval, CandidateDecision, CandidateSignal, DEFAULT_BOOTSTRAP_SAMPLES,
    DEFAULT_BOOTSTRAP_SEED, DecisionEvaluationReport, EvalConfig, EvaluatedCandidate,
    EvaluatedRecording, GroupEvaluation, ListenerLabel, ListenerRating, MatchedRecallAssessment,
    MatchedRecallOutcome, MaterialKind, RejectionReason, SpanCoverageMetrics, SplitKind,
    StrategyComparison, StrategyMetrics, StratumScore, evaluate_decision_rule,
    interval_covered_by_merged, merge_intervals,
};
pub use planner::{
    CandidateQuote, ContextWindow, DEFAULT_BASELINE_POST_MS, DEFAULT_BASELINE_PRE_MS,
    DEFAULT_SHIFTED_POST_MS, DEFAULT_SHIFTED_PRE_MS, IncompletePairReason, IncompleteReasonKind,
    MAX_CONTEXT_OFFSET_MS, PlannedWindowPair, RecordingContext, SkippedWindowPair,
    WindowOffsetPair, WindowPassLabel, WindowPlanBatch, WindowPlanOutcome, plan_paired_windows,
    plan_single_quote,
};

/// Canonical notice attached to every comparison and evaluation report.
pub const AGREEMENT_DOES_NOT_VERIFY_NOTICE: &str =
    "two-pass agreement never verifies a quote; inspect source audio before quoting";

/// Half-open recording-relative interval `[start_ms, end_ms)` in integer milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimeSpanMs {
    pub start_ms: u64,
    pub end_ms: u64,
}

impl TimeSpanMs {
    /// Construct a validated non-empty half-open interval `[start_ms, end_ms)`.
    ///
    /// # Errors
    /// Returns [`QuoteStabilityError::InvalidSpan`] if `start_ms >= end_ms`.
    pub fn new(start_ms: u64, end_ms: u64) -> Result<Self, QuoteStabilityError> {
        if start_ms >= end_ms {
            return Err(QuoteStabilityError::InvalidSpan { start_ms, end_ms });
        }
        Ok(Self { start_ms, end_ms })
    }

    /// Convert a microsecond half-open span into millisecond precision by flooring start
    /// and ceiling end so the millisecond span covers the full microsecond cue.
    ///
    /// # Errors
    /// Returns [`QuoteStabilityError::InvalidSpan`] if `start_us >= end_us`.
    pub fn covering_us(start_us: u64, end_us: u64) -> Result<Self, QuoteStabilityError> {
        if start_us >= end_us {
            return Err(QuoteStabilityError::InvalidSpan {
                start_ms: start_us / 1_000,
                end_ms: end_us / 1_000,
            });
        }
        let lo_ms = start_us / 1_000;
        let hi_ms = end_us.div_ceil(1_000).max(lo_ms.saturating_add(1));
        Self::new(lo_ms, hi_ms)
    }

    /// Length of this interval in milliseconds.
    #[must_use]
    pub const fn len_ms(self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }

    /// Whether this interval is strictly inside `[0, duration_ms]`.
    #[must_use]
    pub const fn within_duration(self, duration_ms: u64) -> bool {
        self.start_ms < self.end_ms && self.end_ms <= duration_ms
    }

    /// Whether two half-open intervals have a non-empty intersection.
    #[must_use]
    pub const fn overlaps(self, other: Self) -> bool {
        self.start_ms < other.end_ms && other.start_ms < self.end_ms
    }

    /// Whether `self` completely covers `inner`.
    #[must_use]
    pub const fn contains_span(self, inner: Self) -> bool {
        self.start_ms <= inner.start_ms && inner.end_ms <= self.end_ms
    }

    /// Half-open intersection of two intervals, if non-empty.
    #[must_use]
    pub fn intersect(self, other: Self) -> Option<Self> {
        let start_ms = self.start_ms.max(other.start_ms);
        let end_ms = self.end_ms.min(other.end_ms);
        (start_ms < end_ms).then_some(Self { start_ms, end_ms })
    }
}

/// Explicit witness carried on every comparison and decision report confirming that
/// two-pass agreement never verifies wording.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgreementDoesNotVerify {
    pub agreement_verifies_quote: bool,
    pub notice: String,
}

impl Default for AgreementDoesNotVerify {
    fn default() -> Self {
        Self::enforced()
    }
}

impl AgreementDoesNotVerify {
    /// Construct the enforced non-verification witness.
    #[must_use]
    pub fn enforced() -> Self {
        Self {
            agreement_verifies_quote: false,
            notice: AGREEMENT_DOES_NOT_VERIFY_NOTICE.to_owned(),
        }
    }
}

/// Source audio replay locator preserved on every quote outcome, including stable pairs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayLink {
    pub recording_id: String,
    pub revision: i64,
    pub range_ms: TimeSpanMs,
    pub verification_policy: AgreementDoesNotVerify,
}

impl ReplayLink {
    /// Create a replay link pointing to the exact source recording interval.
    #[must_use]
    pub fn new(recording_id: impl Into<String>, revision: i64, range_ms: TimeSpanMs) -> Self {
        Self {
            recording_id: recording_id.into(),
            revision,
            range_ms,
            verification_policy: AgreementDoesNotVerify::enforced(),
        }
    }
}

/// Validation and protocol errors for the offline quote stability harness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuoteStabilityError {
    InvalidSpan {
        start_ms: u64,
        end_ms: u64,
    },
    InvalidWindowOffsets(&'static str),
    InvalidRecordingContext(&'static str),
    InvalidGaps(&'static str),
    DuplicateQuoteId {
        quote_id: String,
    },
    InvalidQuoteId,
    PassMismatch(&'static str),
    InvalidCueTiming(&'static str),
    RecordingSplitLeakage {
        recording_id: String,
    },
    DuplicateRecording {
        recording_id: String,
    },
    MissingHoldoutRecordings,
    InvalidEvaluationConfig(&'static str),
    UnplayableListenerSpan {
        recording_id: String,
        span: TimeSpanMs,
    },
    DuplicateListenerSpan {
        recording_id: String,
        span: TimeSpanMs,
    },
    UnplayableCandidateSpan {
        recording_id: String,
        quote_id: String,
        span: TimeSpanMs,
    },
}

impl fmt::Display for QuoteStabilityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSpan { start_ms, end_ms } => {
                write!(f, "invalid half-open span [{start_ms}, {end_ms})")
            }
            Self::InvalidWindowOffsets(reason) => write!(f, "invalid window offsets: {reason}"),
            Self::InvalidRecordingContext(reason) => {
                write!(f, "invalid recording context: {reason}")
            }
            Self::InvalidGaps(reason) => write!(f, "invalid missing-audio gaps: {reason}"),
            Self::DuplicateQuoteId { quote_id } => {
                write!(f, "duplicate candidate quote ID: {quote_id}")
            }
            Self::InvalidQuoteId => write!(f, "candidate quote ID must be non-empty"),
            Self::PassMismatch(reason) => write!(f, "paired pass mismatch: {reason}"),
            Self::InvalidCueTiming(reason) => write!(f, "invalid cue timing: {reason}"),
            Self::RecordingSplitLeakage { recording_id } => {
                write!(
                    f,
                    "recording '{recording_id}' appears in both train and holdout splits"
                )
            }
            Self::DuplicateRecording { recording_id } => {
                write!(f, "duplicate recording ID '{recording_id}' in study")
            }
            Self::MissingHoldoutRecordings => {
                write!(f, "holdout split must contain at least one recording")
            }
            Self::InvalidEvaluationConfig(reason) => {
                write!(f, "invalid evaluation config: {reason}")
            }
            Self::UnplayableListenerSpan { recording_id, span } => write!(
                f,
                "listener span [{}, {}) on '{recording_id}' is out of bounds or overlaps a gap",
                span.start_ms, span.end_ms
            ),
            Self::DuplicateListenerSpan { recording_id, span } => write!(
                f,
                "duplicate listener span [{}, {}) on '{recording_id}'",
                span.start_ms, span.end_ms
            ),
            Self::UnplayableCandidateSpan {
                recording_id,
                quote_id,
                span,
            } => write!(
                f,
                "candidate quote '{quote_id}' [{}, {}) on '{recording_id}' is out of bounds or overlaps a gap",
                span.start_ms, span.end_ms
            ),
        }
    }
}

impl std::error::Error for QuoteStabilityError {}

pub(crate) fn deterministic_tie_hash(seed: u64, recording_id: &str, span: TimeSpanMs) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(seed.to_be_bytes());
    hasher.update(b":");
    hasher.update(recording_id.as_bytes());
    hasher.update(b":");
    hasher.update(span.start_ms.to_be_bytes());
    hasher.update(b":");
    hasher.update(span.end_ms.to_be_bytes());
    hasher.finalize().into()
}

pub(crate) fn validate_gaps(
    duration_ms: u64,
    gaps: &[TimeSpanMs],
) -> Result<u64, QuoteStabilityError> {
    if duration_ms == 0 {
        return Err(QuoteStabilityError::InvalidRecordingContext(
            "duration_ms must be greater than zero",
        ));
    }
    let mut total_gap_ms = 0_u64;
    let mut prev_end = None;
    for &gap in gaps {
        if !gap.within_duration(duration_ms) {
            return Err(QuoteStabilityError::InvalidGaps(
                "gap must be non-empty and within recording duration",
            ));
        }
        if prev_end.is_some_and(|end| gap.start_ms < end) {
            return Err(QuoteStabilityError::InvalidGaps(
                "missing-audio gaps must be sorted and non-overlapping",
            ));
        }
        prev_end = Some(gap.end_ms);
        total_gap_ms = total_gap_ms
            .checked_add(gap.len_ms())
            .ok_or(QuoteStabilityError::InvalidGaps("gap duration overflow"))?;
    }
    let playable_ms = duration_ms.saturating_sub(total_gap_ms);
    if playable_ms == 0 {
        return Err(QuoteStabilityError::InvalidGaps(
            "recording has zero playable audio outside missing-audio gaps",
        ));
    }
    Ok(playable_ms)
}

pub(crate) fn is_playable(duration_ms: u64, gaps: &[TimeSpanMs], span: TimeSpanMs) -> bool {
    span.within_duration(duration_ms) && !gaps.iter().any(|gap| gap.overlaps(span))
}

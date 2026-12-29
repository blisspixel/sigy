//! Paired shifted context window planner for offline quote stability checks.
//!
//! For a candidate quote `[start_ms, end_ms)` on a recording, builds two shifted
//! context windows (defaulting to `[-2000ms, +2000ms]` vs `[-1500ms, +2500ms]`, so
//! quote `12..15s` produces `10..17s` vs `10.5..17.5s`). Incomplete pairs at recording
//! edges or crossing missing-audio gaps are skipped and reported explicitly by reason.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{QuoteStabilityError, ReplayLink, TimeSpanMs, validate_gaps};

/// Default pre-quote context for the baseline window (`2000 ms`).
pub const DEFAULT_BASELINE_PRE_MS: u64 = 2_000;
/// Default post-quote context for the baseline window (`2000 ms`).
pub const DEFAULT_BASELINE_POST_MS: u64 = 2_000;
/// Default pre-quote context for the shifted window (`1500 ms`).
pub const DEFAULT_SHIFTED_PRE_MS: u64 = 1_500;
/// Default post-quote context for the shifted window (`2500 ms`).
pub const DEFAULT_SHIFTED_POST_MS: u64 = 2_500;
/// Upper bound on any single window context margin (`60 000 ms`).
pub const MAX_CONTEXT_OFFSET_MS: u64 = 60_000;

/// Identifier for one side of a paired shifted context comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowPassLabel {
    Baseline,
    Shifted,
}

/// Asymmetric or symmetric pre/post context margins for the two paired passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowOffsetPair {
    pub baseline_pre_ms: u64,
    pub baseline_post_ms: u64,
    pub shifted_pre_ms: u64,
    pub shifted_post_ms: u64,
}

impl Default for WindowOffsetPair {
    fn default() -> Self {
        Self::protocol_default()
    }
}

impl WindowOffsetPair {
    /// Protocol default from issue #104: `[-2000ms, +2000ms]` vs `[-1500ms, +2500ms]`.
    #[must_use]
    pub const fn protocol_default() -> Self {
        Self {
            baseline_pre_ms: DEFAULT_BASELINE_PRE_MS,
            baseline_post_ms: DEFAULT_BASELINE_POST_MS,
            shifted_pre_ms: DEFAULT_SHIFTED_PRE_MS,
            shifted_post_ms: DEFAULT_SHIFTED_POST_MS,
        }
    }

    /// Construct a symmetric-padding + right-shift offset pair (`[-padding, +padding]`
    /// vs `[-(padding - shift), +(padding + shift)]`).
    ///
    /// # Errors
    /// Refuses zero padding/shift, `shift_ms > padding_ms`, or margins exceeding
    /// [`MAX_CONTEXT_OFFSET_MS`].
    pub fn from_padding_and_shift(
        padding_ms: u64,
        shift_ms: u64,
    ) -> Result<Self, QuoteStabilityError> {
        if padding_ms == 0 || shift_ms == 0 {
            return Err(QuoteStabilityError::InvalidWindowOffsets(
                "padding_ms and shift_ms must be positive",
            ));
        }
        if shift_ms > padding_ms {
            return Err(QuoteStabilityError::InvalidWindowOffsets(
                "shift_ms must not exceed padding_ms",
            ));
        }
        let shifted_post_ms =
            padding_ms
                .checked_add(shift_ms)
                .ok_or(QuoteStabilityError::InvalidWindowOffsets(
                    "context margin overflow",
                ))?;
        let pair = Self {
            baseline_pre_ms: padding_ms,
            baseline_post_ms: padding_ms,
            shifted_pre_ms: padding_ms - shift_ms,
            shifted_post_ms,
        };
        pair.validate()?;
        Ok(pair)
    }

    /// Validate that both windows are distinct and within bounded margins.
    ///
    /// # Errors
    /// Refuses identical windows or any margin above [`MAX_CONTEXT_OFFSET_MS`].
    pub fn validate(self) -> Result<(), QuoteStabilityError> {
        if self.baseline_pre_ms == self.shifted_pre_ms
            && self.baseline_post_ms == self.shifted_post_ms
        {
            return Err(QuoteStabilityError::InvalidWindowOffsets(
                "baseline and shifted window offsets must differ",
            ));
        }
        if self.baseline_pre_ms > MAX_CONTEXT_OFFSET_MS
            || self.baseline_post_ms > MAX_CONTEXT_OFFSET_MS
            || self.shifted_pre_ms > MAX_CONTEXT_OFFSET_MS
            || self.shifted_post_ms > MAX_CONTEXT_OFFSET_MS
        {
            return Err(QuoteStabilityError::InvalidWindowOffsets(
                "context offset exceeds 60000 ms maximum",
            ));
        }
        Ok(())
    }
}

/// Immutable recording provenance and timeline metadata needed to plan paired windows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordingContext {
    pub recording_id: String,
    pub revision: i64,
    pub duration_ms: u64,
    pub missing_audio_gaps: Vec<TimeSpanMs>,
    pub model_id: String,
    pub decoder_profile: String,
}

impl RecordingContext {
    /// Validate recording identity, revision, duration, gaps, model, and decoder profile.
    ///
    /// # Errors
    /// Returns [`QuoteStabilityError::InvalidRecordingContext`] or
    /// [`QuoteStabilityError::InvalidGaps`] when metadata is empty or malformed.
    pub fn validate(&self) -> Result<u64, QuoteStabilityError> {
        if self.recording_id.trim().is_empty() {
            return Err(QuoteStabilityError::InvalidRecordingContext(
                "recording_id must be non-empty",
            ));
        }
        if self.revision < 1 {
            return Err(QuoteStabilityError::InvalidRecordingContext(
                "revision must be at least 1",
            ));
        }
        if self.model_id.trim().is_empty() {
            return Err(QuoteStabilityError::InvalidRecordingContext(
                "model_id must be non-empty",
            ));
        }
        if self.decoder_profile.trim().is_empty() {
            return Err(QuoteStabilityError::InvalidRecordingContext(
                "decoder_profile must be non-empty",
            ));
        }
        validate_gaps(self.duration_ms, &self.missing_audio_gaps)
    }
}

/// One candidate quote frozen on a recording timeline prior to paired-window comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateQuote {
    pub quote_id: String,
    pub span: TimeSpanMs,
    /// Untouched live published transcript wording; never mutated by stability checks.
    pub published_text: String,
}

/// One planned context window on the recording clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextWindow {
    pub label: WindowPassLabel,
    pub span: TimeSpanMs,
    pub pre_context_ms: u64,
    pub post_context_ms: u64,
}

/// Coarse category for reporting skipped incomplete pairs by reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncompleteReasonKind {
    QuoteOutOfBounds,
    QuoteOverlapsMissingAudio,
    ExceedsRecordingStart,
    ExceedsRecordingEnd,
    OverlapsMissingAudioGap,
}

/// Detailed reason why a candidate quote cannot form a complete paired window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum IncompletePairReason {
    QuoteOutOfBounds {
        duration_ms: u64,
    },
    QuoteOverlapsMissingAudio {
        gap: TimeSpanMs,
    },
    ExceedsRecordingStart {
        pass: WindowPassLabel,
        shortfall_ms: u64,
    },
    ExceedsRecordingEnd {
        pass: WindowPassLabel,
        overrun_ms: u64,
    },
    OverlapsMissingAudioGap {
        pass: WindowPassLabel,
        gap: TimeSpanMs,
    },
}

impl IncompletePairReason {
    /// Coarse category for aggregate reporting.
    #[must_use]
    pub const fn kind(&self) -> IncompleteReasonKind {
        match self {
            Self::QuoteOutOfBounds { .. } => IncompleteReasonKind::QuoteOutOfBounds,
            Self::QuoteOverlapsMissingAudio { .. } => {
                IncompleteReasonKind::QuoteOverlapsMissingAudio
            }
            Self::ExceedsRecordingStart { .. } => IncompleteReasonKind::ExceedsRecordingStart,
            Self::ExceedsRecordingEnd { .. } => IncompleteReasonKind::ExceedsRecordingEnd,
            Self::OverlapsMissingAudioGap { .. } => IncompleteReasonKind::OverlapsMissingAudioGap,
        }
    }
}

/// A valid, complete paired-window plan ready for offline ASR comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedWindowPair {
    pub quote_id: String,
    pub recording_id: String,
    pub revision: i64,
    pub model_id: String,
    pub decoder_profile: String,
    pub quote_span: TimeSpanMs,
    pub published_text: String,
    pub baseline_window: ContextWindow,
    pub shifted_window: ContextWindow,
    pub common_window: TimeSpanMs,
    pub replay_link: ReplayLink,
}

/// A candidate quote skipped because its paired windows cross an edge or missing audio.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkippedWindowPair {
    pub quote_id: String,
    pub recording_id: String,
    pub revision: i64,
    pub quote_span: TimeSpanMs,
    pub published_text: String,
    pub reasons: Vec<IncompletePairReason>,
    pub replay_link: ReplayLink,
}

/// Outcome of planning paired windows for one candidate quote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum WindowPlanOutcome {
    Planned(PlannedWindowPair),
    Skipped(SkippedWindowPair),
}

/// Summary of paired-window planning across a batch of candidate quotes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowPlanBatch {
    pub recording_id: String,
    pub revision: i64,
    pub model_id: String,
    pub decoder_profile: String,
    pub offsets: WindowOffsetPair,
    pub planned: Vec<PlannedWindowPair>,
    pub skipped: Vec<SkippedWindowPair>,
    pub skip_counts_by_reason: BTreeMap<IncompleteReasonKind, usize>,
}

/// Plan paired shifted context windows for a single candidate quote.
///
/// # Errors
/// Fails if the recording context, window offsets, or quote ID/span are malformed.
pub fn plan_single_quote(
    recording: &RecordingContext,
    offsets: WindowOffsetPair,
    quote: &CandidateQuote,
) -> Result<WindowPlanOutcome, QuoteStabilityError> {
    recording.validate()?;
    offsets.validate()?;
    if quote.quote_id.trim().is_empty() {
        return Err(QuoteStabilityError::InvalidQuoteId);
    }
    if quote.span.start_ms >= quote.span.end_ms {
        return Err(QuoteStabilityError::InvalidSpan {
            start_ms: quote.span.start_ms,
            end_ms: quote.span.end_ms,
        });
    }

    let replay_link = ReplayLink::new(
        recording.recording_id.clone(),
        recording.revision,
        quote.span,
    );
    let mut reasons = Vec::new();

    if quote.span.end_ms > recording.duration_ms {
        reasons.push(IncompletePairReason::QuoteOutOfBounds {
            duration_ms: recording.duration_ms,
        });
    }
    for &gap in &recording.missing_audio_gaps {
        if gap.overlaps(quote.span) {
            reasons.push(IncompletePairReason::QuoteOverlapsMissingAudio { gap });
        }
    }

    let baseline = evaluate_window(
        recording,
        quote.span,
        WindowPassLabel::Baseline,
        offsets.baseline_pre_ms,
        offsets.baseline_post_ms,
        &mut reasons,
    );
    let shifted = evaluate_window(
        recording,
        quote.span,
        WindowPassLabel::Shifted,
        offsets.shifted_pre_ms,
        offsets.shifted_post_ms,
        &mut reasons,
    );

    if !reasons.is_empty() {
        return Ok(WindowPlanOutcome::Skipped(SkippedWindowPair {
            quote_id: quote.quote_id.clone(),
            recording_id: recording.recording_id.clone(),
            revision: recording.revision,
            quote_span: quote.span,
            published_text: quote.published_text.clone(),
            reasons,
            replay_link,
        }));
    }

    let (Some(baseline_window), Some(shifted_window)) = (baseline, shifted) else {
        return Err(QuoteStabilityError::InvalidWindowOffsets(
            "failed to build complete paired windows",
        ));
    };
    let Some(common_window) = baseline_window.span.intersect(shifted_window.span) else {
        return Err(QuoteStabilityError::InvalidWindowOffsets(
            "paired windows have empty common overlap",
        ));
    };

    Ok(WindowPlanOutcome::Planned(PlannedWindowPair {
        quote_id: quote.quote_id.clone(),
        recording_id: recording.recording_id.clone(),
        revision: recording.revision,
        model_id: recording.model_id.clone(),
        decoder_profile: recording.decoder_profile.clone(),
        quote_span: quote.span,
        published_text: quote.published_text.clone(),
        baseline_window,
        shifted_window,
        common_window,
        replay_link,
    }))
}

/// Plan paired shifted context windows for a batch of candidate quotes on one recording.
///
/// Incomplete pairs at recording edges or overlapping missing-audio gaps are skipped and
/// tallied explicitly by reason rather than silently dropped or clamped.
///
/// # Errors
/// Fails if recording metadata, window offsets, or quote IDs are invalid or duplicated.
pub fn plan_paired_windows(
    recording: &RecordingContext,
    offsets: WindowOffsetPair,
    quotes: &[CandidateQuote],
) -> Result<WindowPlanBatch, QuoteStabilityError> {
    recording.validate()?;
    offsets.validate()?;

    let mut seen_ids = BTreeSet::new();
    let mut planned = Vec::new();
    let mut skipped = Vec::new();
    let mut skip_counts_by_reason: BTreeMap<IncompleteReasonKind, usize> = BTreeMap::new();

    for quote in quotes {
        if quote.quote_id.trim().is_empty() {
            return Err(QuoteStabilityError::InvalidQuoteId);
        }
        if !seen_ids.insert(quote.quote_id.as_str()) {
            return Err(QuoteStabilityError::DuplicateQuoteId {
                quote_id: quote.quote_id.clone(),
            });
        }
        match plan_single_quote(recording, offsets, quote)? {
            WindowPlanOutcome::Planned(pair) => planned.push(pair),
            WindowPlanOutcome::Skipped(skip) => {
                let unique_kinds: BTreeSet<IncompleteReasonKind> = skip
                    .reasons
                    .iter()
                    .map(IncompletePairReason::kind)
                    .collect();
                for kind in unique_kinds {
                    *skip_counts_by_reason.entry(kind).or_default() += 1;
                }
                skipped.push(skip);
            }
        }
    }

    Ok(WindowPlanBatch {
        recording_id: recording.recording_id.clone(),
        revision: recording.revision,
        model_id: recording.model_id.clone(),
        decoder_profile: recording.decoder_profile.clone(),
        offsets,
        planned,
        skipped,
        skip_counts_by_reason,
    })
}

fn evaluate_window(
    recording: &RecordingContext,
    quote_span: TimeSpanMs,
    label: WindowPassLabel,
    pre_context_ms: u64,
    post_context_ms: u64,
    reasons: &mut Vec<IncompletePairReason>,
) -> Option<ContextWindow> {
    let mut valid = true;
    let start_ms = if let Some(start) = quote_span.start_ms.checked_sub(pre_context_ms) {
        start
    } else {
        reasons.push(IncompletePairReason::ExceedsRecordingStart {
            pass: label,
            shortfall_ms: pre_context_ms.saturating_sub(quote_span.start_ms),
        });
        valid = false;
        0
    };

    let end_ms = match quote_span.end_ms.checked_add(post_context_ms) {
        Some(end) if end <= recording.duration_ms => end,
        Some(end) => {
            reasons.push(IncompletePairReason::ExceedsRecordingEnd {
                pass: label,
                overrun_ms: end.saturating_sub(recording.duration_ms),
            });
            valid = false;
            recording.duration_ms
        }
        None => {
            reasons.push(IncompletePairReason::ExceedsRecordingEnd {
                pass: label,
                overrun_ms: u64::MAX,
            });
            valid = false;
            recording.duration_ms
        }
    };

    if start_ms < end_ms {
        let candidate_span = TimeSpanMs { start_ms, end_ms };
        for &gap in &recording.missing_audio_gaps {
            if gap.overlaps(candidate_span) {
                reasons.push(IncompletePairReason::OverlapsMissingAudioGap { pass: label, gap });
                valid = false;
            }
        }
        if valid {
            return Some(ContextWindow {
                label,
                span: candidate_span,
                pre_context_ms,
                post_context_ms,
            });
        }
    }
    None
}

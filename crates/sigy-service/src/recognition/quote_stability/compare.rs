//! Common-interval word comparison and negative controls for paired shifted windows.
//!
//! Maps window-relative cues from both passes back to recording time, isolates ONLY words
//! inside the common quote interval, records explicit [`TimingAmbiguity`] whenever cue
//! boundaries cannot cleanly isolate quote words, treats differences strictly outside the
//! quote interval as a negative control, and always preserves raw outputs and a source
//! replay link with [`AgreementDoesNotVerify`].

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use super::{
    AgreementDoesNotVerify, ContextWindow, PlannedWindowPair, QuoteStabilityError, ReplayLink,
    TimeSpanMs, WindowPassLabel,
};

/// Normalization mode used solely for offline word-level comparison inside the quote.
/// Raw pass transcripts and published cues are never rewritten.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComparisonNormalization {
    /// NFC normalization and whitespace splitting; preserves scripts, case, diacritics,
    /// and punctuation.
    #[default]
    NfcWhitespaceExact,
    /// NFC normalization, lowercase folding, and whitespace splitting.
    NfcCaseInsensitive,
}

/// Optional word-level timing inside a window-relative cue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimedWord {
    pub start_offset_ms: u64,
    pub end_offset_ms: u64,
    pub raw_text: String,
}

/// One recognizer cue emitted for a single context window, in window-relative milliseconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowCue {
    pub start_offset_ms: u64,
    pub end_offset_ms: u64,
    pub raw_text: String,
    #[serde(default)]
    pub words: Vec<TimedWord>,
}

/// A word mapped back onto the immutable recording clock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MappedWord {
    pub recording_span: TimeSpanMs,
    pub start_offset_ms: u64,
    pub end_offset_ms: u64,
    pub raw_text: String,
}

/// A cue mapped back onto the immutable recording clock, retaining raw window offsets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MappedCue {
    pub recording_span: TimeSpanMs,
    pub start_offset_ms: u64,
    pub end_offset_ms: u64,
    pub raw_text: String,
    pub words: Vec<MappedWord>,
}

/// Raw, untouched output from one pass of a paired shifted window comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PassTranscript {
    pub window: ContextWindow,
    pub model_id: String,
    pub decoder_profile: String,
    pub raw_output: String,
    pub cues: Vec<WindowCue>,
    pub inference_ms: u64,
}

/// Complete paired input for comparing baseline and shifted window transcripts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairedPassInput {
    pub plan: PlannedWindowPair,
    pub baseline: PassTranscript,
    pub shifted: PassTranscript,
}

/// Explicit ambiguity recorded when cue or word timing cannot cleanly isolate quote words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TimingAmbiguity {
    CueStraddlesQuoteBoundaryWithoutWordTimings {
        pass: WindowPassLabel,
        cue_span: TimeSpanMs,
        quote_span: TimeSpanMs,
        raw_text: String,
    },
    WordStraddlesQuoteBoundary {
        pass: WindowPassLabel,
        word_span: TimeSpanMs,
        quote_span: TimeSpanMs,
        raw_text: String,
    },
    OverlappingCuesInPass {
        pass: WindowPassLabel,
        first_span: TimeSpanMs,
        second_span: TimeSpanMs,
    },
}

/// Classification produced by comparing baseline and shifted passes on the quote interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StabilitySignal {
    /// Words strictly inside the common quote interval differed cleanly between passes.
    Changed,
    /// Cue or word timing could not cleanly isolate words inside the quote interval.
    Ambiguous,
    /// Words inside the quote interval agreed; differences were confined outside the quote.
    OutsideOnlyNegativeControl,
    /// Both passes agreed inside and outside the quote interval. Never verifies the quote.
    Stable,
}

impl StabilitySignal {
    /// Whether this signal indicates a confirmed inside-quote word instability.
    ///
    /// Negative controls (`OutsideOnlyNegativeControl`) and `Stable` pairs never raise
    /// an instability flag.
    #[must_use]
    pub const fn raises_instability_flag(self) -> bool {
        matches!(self, Self::Changed)
    }
}

/// Deterministic, non-mutating comparison result for one paired shifted quote window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairedQuoteComparison {
    pub quote_id: String,
    pub recording_id: String,
    pub revision: i64,
    pub model_id: String,
    pub decoder_profile: String,
    pub quote_span: TimeSpanMs,
    pub published_text: String,
    pub normalization: ComparisonNormalization,
    pub baseline_mapped_cues: Vec<MappedCue>,
    pub shifted_mapped_cues: Vec<MappedCue>,
    pub baseline_raw_output: String,
    pub shifted_raw_output: String,
    pub baseline_window: ContextWindow,
    pub shifted_window: ContextWindow,
    pub baseline_inside_tokens: Vec<String>,
    pub shifted_inside_tokens: Vec<String>,
    pub baseline_outside_tokens: Vec<String>,
    pub shifted_outside_tokens: Vec<String>,
    pub inside_interval_differs: bool,
    pub outside_interval_differs: bool,
    pub timing_ambiguities: Vec<TimingAmbiguity>,
    pub signal: StabilitySignal,
    pub instability_flagged: bool,
    pub extra_inference_ms: u64,
    pub replay_link: ReplayLink,
    pub agreement_policy: AgreementDoesNotVerify,
}

/// Map window-relative cues back to recording time and compare ONLY words inside the
/// common quote interval.
///
/// # Errors
/// Refuses mismatched window offsets, model IDs, decoder profiles, or out-of-window cue
/// or word timestamps.
pub fn compare_paired_passes(
    input: &PairedPassInput,
    normalization: ComparisonNormalization,
) -> Result<PairedQuoteComparison, QuoteStabilityError> {
    validate_pass_alignment(&input.plan, &input.baseline, &input.shifted)?;

    let baseline_mapped_cues = map_cues(&input.baseline)?;
    let shifted_mapped_cues = map_cues(&input.shifted)?;

    let quote_span = input.plan.quote_span;
    let mut timing_ambiguities = Vec::new();

    let baseline_extracted = extract_interval_tokens(
        WindowPassLabel::Baseline,
        quote_span,
        &baseline_mapped_cues,
        normalization,
        &mut timing_ambiguities,
    );
    let shifted_extracted = extract_interval_tokens(
        WindowPassLabel::Shifted,
        quote_span,
        &shifted_mapped_cues,
        normalization,
        &mut timing_ambiguities,
    );

    let inside_interval_differs = baseline_extracted.inside != shifted_extracted.inside;
    let outside_interval_differs = baseline_extracted.outside != shifted_extracted.outside;

    let signal = if !timing_ambiguities.is_empty() {
        StabilitySignal::Ambiguous
    } else if inside_interval_differs {
        StabilitySignal::Changed
    } else if outside_interval_differs {
        StabilitySignal::OutsideOnlyNegativeControl
    } else {
        StabilitySignal::Stable
    };

    Ok(PairedQuoteComparison {
        quote_id: input.plan.quote_id.clone(),
        recording_id: input.plan.recording_id.clone(),
        revision: input.plan.revision,
        model_id: input.plan.model_id.clone(),
        decoder_profile: input.plan.decoder_profile.clone(),
        quote_span,
        published_text: input.plan.published_text.clone(),
        normalization,
        baseline_mapped_cues,
        shifted_mapped_cues,
        baseline_raw_output: input.baseline.raw_output.clone(),
        shifted_raw_output: input.shifted.raw_output.clone(),
        baseline_window: input.baseline.window,
        shifted_window: input.shifted.window,
        baseline_inside_tokens: baseline_extracted.inside,
        shifted_inside_tokens: shifted_extracted.inside,
        baseline_outside_tokens: baseline_extracted.outside,
        shifted_outside_tokens: shifted_extracted.outside,
        inside_interval_differs,
        outside_interval_differs,
        timing_ambiguities,
        signal,
        instability_flagged: signal.raises_instability_flag(),
        extra_inference_ms: input.shifted.inference_ms,
        replay_link: ReplayLink::new(
            input.plan.recording_id.clone(),
            input.plan.revision,
            quote_span,
        ),
        agreement_policy: AgreementDoesNotVerify::enforced(),
    })
}

fn validate_pass_alignment(
    plan: &PlannedWindowPair,
    baseline: &PassTranscript,
    shifted: &PassTranscript,
) -> Result<(), QuoteStabilityError> {
    if baseline.window != plan.baseline_window {
        return Err(QuoteStabilityError::PassMismatch(
            "baseline transcript window does not match planned baseline window",
        ));
    }
    if shifted.window != plan.shifted_window {
        return Err(QuoteStabilityError::PassMismatch(
            "shifted transcript window does not match planned shifted window",
        ));
    }
    if baseline.model_id != plan.model_id || shifted.model_id != plan.model_id {
        return Err(QuoteStabilityError::PassMismatch(
            "both passes must use the frozen model_id",
        ));
    }
    if baseline.decoder_profile != plan.decoder_profile
        || shifted.decoder_profile != plan.decoder_profile
    {
        return Err(QuoteStabilityError::PassMismatch(
            "both passes must use identical decoder_profile settings",
        ));
    }
    Ok(())
}

fn map_cues(pass: &PassTranscript) -> Result<Vec<MappedCue>, QuoteStabilityError> {
    let window_len = pass.window.span.len_ms();
    let base_ms = pass.window.span.start_ms;
    let mut mapped = Vec::with_capacity(pass.cues.len());

    for cue in &pass.cues {
        if cue.start_offset_ms >= cue.end_offset_ms || cue.end_offset_ms > window_len {
            return Err(QuoteStabilityError::InvalidCueTiming(
                "cue offsets must be valid half-open bounds inside the context window",
            ));
        }
        let start_ms = base_ms
            .checked_add(cue.start_offset_ms)
            .ok_or(QuoteStabilityError::InvalidCueTiming("cue start overflow"))?;
        let end_ms = base_ms
            .checked_add(cue.end_offset_ms)
            .ok_or(QuoteStabilityError::InvalidCueTiming("cue end overflow"))?;
        let cue_span = TimeSpanMs::new(start_ms, end_ms)?;

        let mut words = Vec::with_capacity(cue.words.len());
        for word in &cue.words {
            if word.start_offset_ms >= word.end_offset_ms
                || word.start_offset_ms < cue.start_offset_ms
                || word.end_offset_ms > cue.end_offset_ms
            {
                return Err(QuoteStabilityError::InvalidCueTiming(
                    "word timing must be a valid half-open span inside its parent cue",
                ));
            }
            let word_start = base_ms
                .checked_add(word.start_offset_ms)
                .ok_or(QuoteStabilityError::InvalidCueTiming("word start overflow"))?;
            let word_end = base_ms
                .checked_add(word.end_offset_ms)
                .ok_or(QuoteStabilityError::InvalidCueTiming("word end overflow"))?;
            words.push(MappedWord {
                recording_span: TimeSpanMs::new(word_start, word_end)?,
                start_offset_ms: word.start_offset_ms,
                end_offset_ms: word.end_offset_ms,
                raw_text: word.raw_text.clone(),
            });
        }

        mapped.push(MappedCue {
            recording_span: cue_span,
            start_offset_ms: cue.start_offset_ms,
            end_offset_ms: cue.end_offset_ms,
            raw_text: cue.raw_text.clone(),
            words,
        });
    }

    Ok(mapped)
}

struct ExtractedTokens {
    inside: Vec<String>,
    outside: Vec<String>,
}

fn extract_interval_tokens(
    pass: WindowPassLabel,
    quote_span: TimeSpanMs,
    cues: &[MappedCue],
    normalization: ComparisonNormalization,
    ambiguities: &mut Vec<TimingAmbiguity>,
) -> ExtractedTokens {
    let mut sorted_indices: Vec<usize> = (0..cues.len()).collect();
    sorted_indices.sort_by_key(|&idx| {
        (
            cues[idx].recording_span.start_ms,
            cues[idx].recording_span.end_ms,
        )
    });

    for pair in sorted_indices.windows(2) {
        let first = cues[pair[0]].recording_span;
        let second = cues[pair[1]].recording_span;
        if first.overlaps(second) && (first.overlaps(quote_span) || second.overlaps(quote_span)) {
            ambiguities.push(TimingAmbiguity::OverlappingCuesInPass {
                pass,
                first_span: first,
                second_span: second,
            });
        }
    }

    let mut inside = Vec::new();
    let mut outside = Vec::new();

    for &idx in &sorted_indices {
        let cue = &cues[idx];
        let span = cue.recording_span;
        if !span.overlaps(quote_span) {
            push_tokens(&cue.raw_text, normalization, &mut outside);
            continue;
        }
        if quote_span.contains_span(span) {
            if cue.words.is_empty() {
                push_tokens(&cue.raw_text, normalization, &mut inside);
            } else {
                for word in &cue.words {
                    push_tokens(&word.raw_text, normalization, &mut inside);
                }
            }
            continue;
        }

        // The cue straddles at least one boundary of `quote_span`.
        if cue.words.is_empty() {
            ambiguities.push(
                TimingAmbiguity::CueStraddlesQuoteBoundaryWithoutWordTimings {
                    pass,
                    cue_span: span,
                    quote_span,
                    raw_text: cue.raw_text.clone(),
                },
            );
            continue;
        }

        for word in &cue.words {
            if !word.recording_span.overlaps(quote_span) {
                push_tokens(&word.raw_text, normalization, &mut outside);
            } else if quote_span.contains_span(word.recording_span) {
                push_tokens(&word.raw_text, normalization, &mut inside);
            } else {
                ambiguities.push(TimingAmbiguity::WordStraddlesQuoteBoundary {
                    pass,
                    word_span: word.recording_span,
                    quote_span,
                    raw_text: word.raw_text.clone(),
                });
            }
        }
    }

    ExtractedTokens { inside, outside }
}

fn push_tokens(text: &str, normalization: ComparisonNormalization, out: &mut Vec<String>) {
    let nfc: String = text.nfc().collect();
    let prepared = match normalization {
        ComparisonNormalization::NfcWhitespaceExact => nfc,
        ComparisonNormalization::NfcCaseInsensitive => nfc.to_lowercase(),
    };
    for token in prepared.split_whitespace() {
        if !token.is_empty() {
            out.push(token.to_owned());
        }
    }
}

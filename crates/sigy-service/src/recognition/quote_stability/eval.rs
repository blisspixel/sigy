//! Offline decision-rule evaluator for issue #104 quote boundary stability experiments.
//!
//! Enforces recording-level train/holdout split separation, preserves independent
//! two-listener labels with a separate disagreement stratum, merges overlapping replay
//! intervals before accounting listening minutes, requires full-span coverage for every
//! reviewed label, compares full review vs seeded random windows vs ranked targeted
//! replay at equal budgets and matched recall, computes recording-level bootstrap 95% CIs,
//! surfaces [`MatchedRecallOutcome::UnattainableRecall`], enforces a >=10x review-time
//! reduction plus strict random advantage on authorized speech, and rejects gains confined
//! to synthetic silence.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{
    AgreementDoesNotVerify, IncompletePairReason, PairedQuoteComparison, QuoteStabilityError,
    ReplayLink, SkippedWindowPair, StabilitySignal, TimeSpanMs, deterministic_tie_hash,
    is_playable, validate_gaps,
};

/// Default deterministic seed for seeded random baseline and recording-level bootstrap CIs.
pub const DEFAULT_BOOTSTRAP_SEED: u64 = 0x5169_5155_4f54_4531;
/// Default number of recording-level bootstrap resamples for 95% percentile CIs.
pub const DEFAULT_BOOTSTRAP_SAMPLES: usize = 2_000;
/// Two-sided confidence level for reported recording-level intervals.
pub const CONFIDENCE_LEVEL_95: f64 = 0.95;

/// Train/tuning vs held-out partition. No recording ID may appear in both splits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitKind {
    Train,
    Holdout,
}

/// Source material category so synthetic silence gains can never qualify a candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialKind {
    AuthorizedSpeech,
    SyntheticSilence,
    SyntheticSpeech,
}

/// Independent listener judgment for one frozen timeline span.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListenerRating {
    Supported,
    Unsupported,
    Uncertain,
}

/// Preserved independent ratings from both listeners for one source-timeline span.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListenerLabel {
    pub span: TimeSpanMs,
    pub listener_a: ListenerRating,
    pub listener_b: ListenerRating,
}

/// Stability classification attached to a candidate quote entering offline evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CandidateSignal {
    Changed,
    Ambiguous,
    Stable,
    OutsideOnlyNegativeControl,
    Incomplete { reasons: Vec<IncompletePairReason> },
}

/// One candidate quote evaluated on a recording timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluatedCandidate {
    pub quote_id: String,
    pub quote_span: TimeSpanMs,
    pub signal: CandidateSignal,
    pub extra_inference_ms: u64,
    pub replay_link: ReplayLink,
}

impl EvaluatedCandidate {
    /// Build an evaluated candidate directly from a paired-window comparison.
    #[must_use]
    pub fn from_comparison(comparison: &PairedQuoteComparison) -> Self {
        let signal = match comparison.signal {
            StabilitySignal::Changed => CandidateSignal::Changed,
            StabilitySignal::Ambiguous => CandidateSignal::Ambiguous,
            StabilitySignal::OutsideOnlyNegativeControl => {
                CandidateSignal::OutsideOnlyNegativeControl
            }
            StabilitySignal::Stable => CandidateSignal::Stable,
        };
        Self {
            quote_id: comparison.quote_id.clone(),
            quote_span: comparison.quote_span,
            signal,
            extra_inference_ms: comparison.extra_inference_ms,
            replay_link: comparison.replay_link.clone(),
        }
    }

    /// Build an incomplete evaluated candidate directly from a skipped window pair.
    #[must_use]
    pub fn from_skipped(skipped: &SkippedWindowPair) -> Self {
        Self {
            quote_id: skipped.quote_id.clone(),
            quote_span: skipped.quote_span,
            signal: CandidateSignal::Incomplete {
                reasons: skipped.reasons.clone(),
            },
            extra_inference_ms: 0,
            replay_link: skipped.replay_link.clone(),
        }
    }
}

/// One recording with frozen two-listener labels and paired-window quote candidates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluatedRecording {
    pub recording_id: String,
    pub revision: i64,
    pub language: String,
    pub split: SplitKind,
    pub material: MaterialKind,
    pub duration_ms: u64,
    pub missing_audio_gaps: Vec<TimeSpanMs>,
    pub labels: Vec<ListenerLabel>,
    pub candidates: Vec<EvaluatedCandidate>,
}

/// Configuration for the offline decision-rule evaluator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvalConfig {
    /// Listening budget in thousandths of total playable holdout audio (`1..=1000`).
    pub budget_per_mille: u16,
    /// Target recall in basis points (`1..=10000`, e.g. `10000` = 100%, `9000` = 90%).
    pub target_recall_bps: u16,
    /// Minimum required review-time reduction factor against full review (default `10`).
    pub min_reduction_factor: u64,
    /// Deterministic seed for random baseline ordering and recording-level bootstrap CIs.
    pub seed: u64,
    /// Recording-level bootstrap resample count (minimum `100`).
    pub bootstrap_samples: usize,
}

impl Default for EvalConfig {
    fn default() -> Self {
        Self {
            budget_per_mille: 100,
            target_recall_bps: 10_000,
            min_reduction_factor: 10,
            seed: DEFAULT_BOOTSTRAP_SEED,
            bootstrap_samples: DEFAULT_BOOTSTRAP_SAMPLES,
        }
    }
}

impl EvalConfig {
    fn validate(self) -> Result<(), QuoteStabilityError> {
        if !(1..=1_000).contains(&self.budget_per_mille) {
            return Err(QuoteStabilityError::InvalidEvaluationConfig(
                "budget_per_mille must be within 1..=1000",
            ));
        }
        if !(1..=10_000).contains(&self.target_recall_bps) {
            return Err(QuoteStabilityError::InvalidEvaluationConfig(
                "target_recall_bps must be within 1..=10000",
            ));
        }
        if self.min_reduction_factor < 1 {
            return Err(QuoteStabilityError::InvalidEvaluationConfig(
                "min_reduction_factor must be at least 1",
            ));
        }
        if self.bootstrap_samples < 100 {
            return Err(QuoteStabilityError::InvalidEvaluationConfig(
                "bootstrap_samples must be at least 100",
            ));
        }
        Ok(())
    }
}

/// Recording-level bootstrap 95% percentile confidence interval.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BootstrapInterval {
    pub lower: f64,
    pub upper: f64,
    pub confidence_level: f64,
    pub samples: usize,
    pub seed: u64,
}

/// Recall and coverage counts for one label stratum at a fixed listening budget.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpanCoverageMetrics {
    pub total: usize,
    pub reviewed: usize,
    pub missed: usize,
    pub recall: Option<f64>,
    pub recording_recall_ci_95: Option<BootstrapInterval>,
}

/// Full score summary for one listener or consensus stratum under one replay strategy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StratumScore {
    pub spans: SpanCoverageMetrics,
    pub false_alarm_windows: usize,
    /// Unsupported spans overlapping a `Stable` candidate that were missed at this budget.
    pub missed_stable_errors: usize,
    pub max_attainable_recall: Option<f64>,
    pub target_recall_reached_at_ms: Option<u64>,
    pub all_targets_reviewed_at_ms: Option<u64>,
}

/// Evaluation metrics for one replay strategy at a fixed equal listening budget.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategyMetrics {
    pub heard_ms: u64,
    pub merged_interval_count: usize,
    pub windows_started: usize,
    pub milli_minutes_per_recorded_hour: u64,
    pub listening_minutes_per_recorded_hour: f64,
    pub listener_a: StratumScore,
    pub listener_b: StratumScore,
    pub consensus_unsupported: StratumScore,
    pub disagreement_stratum: SpanCoverageMetrics,
    pub uncertain_stratum: SpanCoverageMetrics,
}

/// Matched-recall comparison outcome for one stratum.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum MatchedRecallOutcome {
    NoTargets,
    UnattainableRecall {
        target_recall_bps: u16,
        ranked_max_recall: f64,
        random_max_recall: f64,
        full_max_recall: f64,
    },
    FailedTenfoldReduction {
        ranked_ms: u64,
        full_review_ms: u64,
        min_reduction_factor: u64,
        achieved_reduction_factor: f64,
    },
    NoAdvantageOverRandom {
        ranked_ms: u64,
        random_ms: u64,
    },
    MeetsThreshold {
        ranked_ms: u64,
        random_ms: u64,
        full_review_ms: u64,
        achieved_reduction_factor: f64,
    },
}

/// Matched-recall assessments preserved separately for both listeners and consensus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchedRecallAssessment {
    pub target_recall_bps: u16,
    pub listener_a: MatchedRecallOutcome,
    pub listener_b: MatchedRecallOutcome,
    pub consensus_unsupported: MatchedRecallOutcome,
}

/// Equal-budget comparison of full review, seeded random windows, and ranked targeted replay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategyComparison {
    pub budget_ms: u64,
    pub full_review: StrategyMetrics,
    pub seeded_random: StrategyMetrics,
    pub ranked_targeted: StrategyMetrics,
}

/// Holdout evaluation summary for one `(language, material)` group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupEvaluation {
    pub language: String,
    pub material: MaterialKind,
    pub recording_count: usize,
    pub total_duration_ms: u64,
    pub total_playable_ms: u64,
    pub extra_inference_ms: u64,
    pub extra_inference_ms_per_recorded_hour: f64,
    pub complete_candidates: usize,
    pub incomplete_candidates: usize,
    pub signal_counts: BTreeMap<String, usize>,
    pub equal_budget: StrategyComparison,
    pub matched_recall: MatchedRecallAssessment,
}

/// Concrete reason why a candidate stability rule was rejected by the offline decision gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case", deny_unknown_fields)]
pub enum RejectionReason {
    GainConfinedToSyntheticSilence,
    NoAuthorizedSpeechHoldout,
    UnattainableRecall { language: String, stratum: String },
    InsufficientReviewTimeReduction { language: String, stratum: String },
    NoAdvantageOverSeededRandom { language: String, stratum: String },
    NoTargetsOnAuthorizedSpeech { language: String },
}

/// Overall decision-rule verdict across all holdout groups.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case", deny_unknown_fields)]
pub enum CandidateDecision {
    PassesOfflineDecisionRule,
    Rejected { reasons: Vec<RejectionReason> },
}

/// Complete offline evaluation report for a paired-window quote stability study.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionEvaluationReport {
    pub config: EvalConfig,
    pub train_recordings_excluded: usize,
    pub holdout_recordings_evaluated: usize,
    pub groups: Vec<GroupEvaluation>,
    pub decision: CandidateDecision,
    pub agreement_policy: AgreementDoesNotVerify,
}

/// Merge overlapping or abutting intervals into sorted disjoint intervals.
#[must_use]
pub fn merge_intervals(spans: &[TimeSpanMs]) -> Vec<TimeSpanMs> {
    if spans.is_empty() {
        return Vec::new();
    }
    let mut sorted = spans.to_vec();
    sorted.sort_by_key(|span| (span.start_ms, span.end_ms));
    let mut merged: Vec<TimeSpanMs> = Vec::with_capacity(sorted.len());
    for span in sorted {
        if span.start_ms >= span.end_ms {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && span.start_ms <= last.end_ms
        {
            last.end_ms = last.end_ms.max(span.end_ms);
        } else {
            merged.push(span);
        }
    }
    merged
}

/// Return `true` only when a single merged replay interval covers the entire `target` span.
#[must_use]
pub fn interval_covered_by_merged(target: TimeSpanMs, merged: &[TimeSpanMs]) -> bool {
    merged.iter().any(|interval| interval.contains_span(target))
}

/// Evaluate an offline paired-window quote stability study under the #104 decision rule.
///
/// # Errors
/// Fails closed on split leakage (shared recording IDs across train and holdout),
/// duplicate recordings, empty holdout split, invalid gaps, unplayable spans, or invalid
/// evaluation configuration.
pub fn evaluate_decision_rule(
    recordings: &[EvaluatedRecording],
    config: EvalConfig,
) -> Result<DecisionEvaluationReport, QuoteStabilityError> {
    config.validate()?;

    let mut split_by_recording: BTreeMap<&str, SplitKind> = BTreeMap::new();
    let mut train_recordings_excluded = 0_usize;
    let mut holdout_groups: BTreeMap<(String, MaterialKind), Vec<&EvaluatedRecording>> =
        BTreeMap::new();

    for recording in recordings {
        validate_recording(recording)?;
        if let Some(&previous_split) = split_by_recording.get(recording.recording_id.as_str()) {
            if previous_split != recording.split {
                return Err(QuoteStabilityError::RecordingSplitLeakage {
                    recording_id: recording.recording_id.clone(),
                });
            }
            return Err(QuoteStabilityError::DuplicateRecording {
                recording_id: recording.recording_id.clone(),
            });
        }
        split_by_recording.insert(recording.recording_id.as_str(), recording.split);

        if recording.split == SplitKind::Train {
            train_recordings_excluded += 1;
            continue;
        }
        holdout_groups
            .entry((recording.language.clone(), recording.material))
            .or_default()
            .push(recording);
    }

    if holdout_groups.is_empty() {
        return Err(QuoteStabilityError::MissingHoldoutRecordings);
    }

    let mut holdout_recordings_evaluated = 0_usize;
    let mut groups = Vec::with_capacity(holdout_groups.len());

    for ((language, material), mut recs) in holdout_groups {
        recs.sort_by(|a, b| a.recording_id.cmp(&b.recording_id));
        holdout_recordings_evaluated += recs.len();
        groups.push(evaluate_group(language, material, &recs, config));
    }

    let decision = decide_candidate(&groups);

    Ok(DecisionEvaluationReport {
        config,
        train_recordings_excluded,
        holdout_recordings_evaluated,
        groups,
        decision,
        agreement_policy: AgreementDoesNotVerify::enforced(),
    })
}

fn validate_recording(recording: &EvaluatedRecording) -> Result<(), QuoteStabilityError> {
    if recording.recording_id.trim().is_empty() || recording.language.trim().is_empty() {
        return Err(QuoteStabilityError::InvalidRecordingContext(
            "recording_id and language must be non-empty",
        ));
    }
    if recording.revision < 1 {
        return Err(QuoteStabilityError::InvalidRecordingContext(
            "revision must be at least 1",
        ));
    }
    let _playable = validate_gaps(recording.duration_ms, &recording.missing_audio_gaps)?;

    let mut seen_labels = BTreeSet::new();
    for label in &recording.labels {
        if !is_playable(
            recording.duration_ms,
            &recording.missing_audio_gaps,
            label.span,
        ) {
            return Err(QuoteStabilityError::UnplayableListenerSpan {
                recording_id: recording.recording_id.clone(),
                span: label.span,
            });
        }
        if !seen_labels.insert(label.span) {
            return Err(QuoteStabilityError::DuplicateListenerSpan {
                recording_id: recording.recording_id.clone(),
                span: label.span,
            });
        }
    }

    let mut seen_quotes = BTreeSet::new();
    for candidate in &recording.candidates {
        if candidate.quote_id.trim().is_empty() {
            return Err(QuoteStabilityError::InvalidQuoteId);
        }
        if !seen_quotes.insert(candidate.quote_id.as_str()) {
            return Err(QuoteStabilityError::DuplicateQuoteId {
                quote_id: candidate.quote_id.clone(),
            });
        }
        let allow_unplayable = matches!(candidate.signal, CandidateSignal::Incomplete { .. });
        if !allow_unplayable
            && !is_playable(
                recording.duration_ms,
                &recording.missing_audio_gaps,
                candidate.quote_span,
            )
        {
            return Err(QuoteStabilityError::UnplayableCandidateSpan {
                recording_id: recording.recording_id.clone(),
                quote_id: candidate.quote_id.clone(),
                span: candidate.quote_span,
            });
        }
    }

    Ok(())
}

struct SignalTally {
    extra_inference_ms: u64,
    complete_candidates: usize,
    incomplete_candidates: usize,
    signal_counts: BTreeMap<String, usize>,
}

fn tally_candidate_signals(recordings: &[&EvaluatedRecording]) -> SignalTally {
    let mut signal_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut extra_inference_ms = 0_u64;
    let mut complete_candidates = 0_usize;
    let mut incomplete_candidates = 0_usize;

    for candidate in recordings.iter().flat_map(|r| &r.candidates) {
        extra_inference_ms = extra_inference_ms.saturating_add(candidate.extra_inference_ms);
        let key = match &candidate.signal {
            CandidateSignal::Changed => {
                complete_candidates += 1;
                "changed"
            }
            CandidateSignal::Ambiguous => {
                complete_candidates += 1;
                "ambiguous"
            }
            CandidateSignal::Stable => {
                complete_candidates += 1;
                "stable"
            }
            CandidateSignal::OutsideOnlyNegativeControl => {
                complete_candidates += 1;
                "outside_only_negative_control"
            }
            CandidateSignal::Incomplete { .. } => {
                incomplete_candidates += 1;
                "incomplete"
            }
        };
        *signal_counts.entry(key.to_owned()).or_default() += 1;
    }

    SignalTally {
        extra_inference_ms,
        complete_candidates,
        incomplete_candidates,
        signal_counts,
    }
}

#[allow(clippy::cast_precision_loss)]
fn evaluate_group(
    language: String,
    material: MaterialKind,
    recordings: &[&EvaluatedRecording],
    config: EvalConfig,
) -> GroupEvaluation {
    let total_duration_ms: u64 = recordings.iter().map(|r| r.duration_ms).sum();
    let total_playable_ms: u64 = recordings
        .iter()
        .map(|r| {
            let gaps_ms: u64 = r.missing_audio_gaps.iter().map(|g| g.len_ms()).sum();
            r.duration_ms.saturating_sub(gaps_ms)
        })
        .sum();
    let budget_ms = total_playable_ms.saturating_mul(u64::from(config.budget_per_mille)) / 1_000;
    let tally = tally_candidate_signals(recordings);

    let full_review = run_strategy(
        recordings,
        budget_ms,
        total_duration_ms,
        config,
        ReplayOrder::FullChronological,
    );
    let seeded_random = run_strategy(
        recordings,
        budget_ms,
        total_duration_ms,
        config,
        ReplayOrder::SeededRandom,
    );
    let ranked_targeted = run_strategy(
        recordings,
        budget_ms,
        total_duration_ms,
        config,
        ReplayOrder::RankedTargeted,
    );

    let matched_recall = MatchedRecallAssessment {
        target_recall_bps: config.target_recall_bps,
        listener_a: assess_matched_recall(
            total_playable_ms,
            config,
            &full_review.listener_a,
            &seeded_random.listener_a,
            &ranked_targeted.listener_a,
        ),
        listener_b: assess_matched_recall(
            total_playable_ms,
            config,
            &full_review.listener_b,
            &seeded_random.listener_b,
            &ranked_targeted.listener_b,
        ),
        consensus_unsupported: assess_matched_recall(
            total_playable_ms,
            config,
            &full_review.consensus_unsupported,
            &seeded_random.consensus_unsupported,
            &ranked_targeted.consensus_unsupported,
        ),
    };

    let extra_inference_ms_per_recorded_hour = if total_duration_ms == 0 {
        0.0
    } else {
        (tally.extra_inference_ms as f64) * 3_600_000.0 / (total_duration_ms as f64)
    };

    GroupEvaluation {
        language,
        material,
        recording_count: recordings.len(),
        total_duration_ms,
        total_playable_ms,
        extra_inference_ms: tally.extra_inference_ms,
        extra_inference_ms_per_recorded_hour,
        complete_candidates: tally.complete_candidates,
        incomplete_candidates: tally.incomplete_candidates,
        signal_counts: tally.signal_counts,
        equal_budget: StrategyComparison {
            budget_ms,
            full_review,
            seeded_random,
            ranked_targeted,
        },
        matched_recall,
    }
}

#[allow(clippy::cast_precision_loss)]
fn assess_matched_recall(
    full_playable_ms: u64,
    config: EvalConfig,
    full: &StratumScore,
    random: &StratumScore,
    ranked: &StratumScore,
) -> MatchedRecallOutcome {
    if ranked.spans.total == 0 {
        return MatchedRecallOutcome::NoTargets;
    }
    let Some(ranked_ms) = ranked.target_recall_reached_at_ms else {
        return MatchedRecallOutcome::UnattainableRecall {
            target_recall_bps: config.target_recall_bps,
            ranked_max_recall: ranked.max_attainable_recall.unwrap_or(0.0),
            random_max_recall: random.max_attainable_recall.unwrap_or(0.0),
            full_max_recall: full.max_attainable_recall.unwrap_or(0.0),
        };
    };
    let Some(random_ms) = random.target_recall_reached_at_ms else {
        return MatchedRecallOutcome::UnattainableRecall {
            target_recall_bps: config.target_recall_bps,
            ranked_max_recall: ranked.max_attainable_recall.unwrap_or(0.0),
            random_max_recall: random.max_attainable_recall.unwrap_or(0.0),
            full_max_recall: full.max_attainable_recall.unwrap_or(0.0),
        };
    };

    let reduction_factor = if ranked_ms == 0 {
        f64::INFINITY
    } else {
        (full_playable_ms as f64) / (ranked_ms as f64)
    };
    if ranked_ms.saturating_mul(config.min_reduction_factor) > full_playable_ms {
        return MatchedRecallOutcome::FailedTenfoldReduction {
            ranked_ms,
            full_review_ms: full_playable_ms,
            min_reduction_factor: config.min_reduction_factor,
            achieved_reduction_factor: reduction_factor,
        };
    }
    if ranked_ms >= random_ms {
        return MatchedRecallOutcome::NoAdvantageOverRandom {
            ranked_ms,
            random_ms,
        };
    }
    MatchedRecallOutcome::MeetsThreshold {
        ranked_ms,
        random_ms,
        full_review_ms: full_playable_ms,
        achieved_reduction_factor: reduction_factor,
    }
}

fn decide_candidate(groups: &[GroupEvaluation]) -> CandidateDecision {
    let speech_groups: Vec<&GroupEvaluation> = groups
        .iter()
        .filter(|g| g.material == MaterialKind::AuthorizedSpeech)
        .collect();
    let synthetic_silence_passes = groups
        .iter()
        .filter(|g| g.material == MaterialKind::SyntheticSilence)
        .any(group_passes_all_strata);

    if speech_groups.is_empty() {
        let reason = if synthetic_silence_passes
            || groups
                .iter()
                .any(|g| g.material == MaterialKind::SyntheticSilence)
        {
            RejectionReason::GainConfinedToSyntheticSilence
        } else {
            RejectionReason::NoAuthorizedSpeechHoldout
        };
        return CandidateDecision::Rejected {
            reasons: vec![reason],
        };
    }

    let mut reasons = Vec::new();
    let mut any_speech_passes = false;

    for group in &speech_groups {
        if group_passes_all_strata(group) {
            any_speech_passes = true;
            continue;
        }
        collect_group_rejections(group, &mut reasons);
    }

    if reasons.is_empty() {
        return CandidateDecision::PassesOfflineDecisionRule;
    }
    if !any_speech_passes && synthetic_silence_passes {
        reasons.insert(0, RejectionReason::GainConfinedToSyntheticSilence);
    }
    CandidateDecision::Rejected { reasons }
}

fn group_passes_all_strata(group: &GroupEvaluation) -> bool {
    matches!(
        group.matched_recall.listener_a,
        MatchedRecallOutcome::MeetsThreshold { .. }
    ) && matches!(
        group.matched_recall.listener_b,
        MatchedRecallOutcome::MeetsThreshold { .. }
    ) && matches!(
        group.matched_recall.consensus_unsupported,
        MatchedRecallOutcome::MeetsThreshold { .. }
    )
}

fn collect_group_rejections(group: &GroupEvaluation, reasons: &mut Vec<RejectionReason>) {
    for (stratum, outcome) in [
        (
            "consensus_unsupported",
            &group.matched_recall.consensus_unsupported,
        ),
        ("listener_a", &group.matched_recall.listener_a),
        ("listener_b", &group.matched_recall.listener_b),
    ] {
        match outcome {
            MatchedRecallOutcome::MeetsThreshold { .. } => {}
            MatchedRecallOutcome::NoTargets => {
                let reason = RejectionReason::NoTargetsOnAuthorizedSpeech {
                    language: group.language.clone(),
                };
                if !reasons.contains(&reason) {
                    reasons.push(reason);
                }
            }
            MatchedRecallOutcome::UnattainableRecall { .. } => {
                reasons.push(RejectionReason::UnattainableRecall {
                    language: group.language.clone(),
                    stratum: stratum.to_owned(),
                });
            }
            MatchedRecallOutcome::FailedTenfoldReduction { .. } => {
                reasons.push(RejectionReason::InsufficientReviewTimeReduction {
                    language: group.language.clone(),
                    stratum: stratum.to_owned(),
                });
            }
            MatchedRecallOutcome::NoAdvantageOverRandom { .. } => {
                reasons.push(RejectionReason::NoAdvantageOverSeededRandom {
                    language: group.language.clone(),
                    stratum: stratum.to_owned(),
                });
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReplayOrder {
    FullChronological,
    SeededRandom,
    RankedTargeted,
}

#[derive(Debug)]
struct HeardPiece {
    span: TimeSpanMs,
    offset_ms: u64,
    window_index: usize,
}

impl HeardPiece {
    fn heard_within_budget(&self, budget_ms: u64) -> Option<TimeSpanMs> {
        if self.offset_ms >= budget_ms {
            return None;
        }
        let available = budget_ms.saturating_sub(self.offset_ms);
        let end_ms = self
            .span
            .end_ms
            .min(self.span.start_ms.saturating_add(available));
        (self.span.start_ms < end_ms).then_some(TimeSpanMs {
            start_ms: self.span.start_ms,
            end_ms,
        })
    }
}

#[derive(Default)]
struct ReplayTimeline {
    pieces: Vec<HeardPiece>,
}

impl ReplayTimeline {
    fn add_window(&mut self, span: TimeSpanMs, window_index: usize, elapsed_ms: &mut u64) {
        let mut cursor = span.start_ms;
        let mut fresh = Vec::new();
        for piece in &self.pieces {
            if piece.span.start_ms >= span.end_ms {
                break;
            }
            if piece.span.start_ms > cursor {
                fresh.push(TimeSpanMs {
                    start_ms: cursor,
                    end_ms: piece.span.start_ms,
                });
            }
            cursor = cursor.max(piece.span.end_ms);
        }
        if cursor < span.end_ms {
            fresh.push(TimeSpanMs {
                start_ms: cursor,
                end_ms: span.end_ms,
            });
        }
        for piece_span in fresh {
            self.pieces.push(HeardPiece {
                span: piece_span,
                offset_ms: *elapsed_ms,
                window_index,
            });
            *elapsed_ms = elapsed_ms.saturating_add(piece_span.len_ms());
        }
        self.pieces.sort_by_key(|p| p.span.start_ms);
    }

    /// Earliest cumulative listening time at which the merged heard intervals cover the
    /// FULL target span `[target.start_ms, target.end_ms)`.
    fn full_coverage_time(&self, target: TimeSpanMs) -> Option<u64> {
        let mut cursor = target.start_ms;
        let mut finish_ms = 0_u64;
        for piece in &self.pieces {
            if piece.span.start_ms > cursor {
                break;
            }
            if piece.span.end_ms <= cursor {
                continue;
            }
            let covered_end = target.end_ms.min(piece.span.end_ms);
            let piece_finish = piece
                .offset_ms
                .saturating_add(covered_end.saturating_sub(piece.span.start_ms));
            finish_ms = finish_ms.max(piece_finish);
            cursor = covered_end;
            if cursor == target.end_ms {
                return Some(finish_ms);
            }
        }
        None
    }

    fn merged_heard_within_budget(&self, budget_ms: u64) -> Vec<TimeSpanMs> {
        let raw: Vec<TimeSpanMs> = self
            .pieces
            .iter()
            .filter_map(|piece| piece.heard_within_budget(budget_ms))
            .collect();
        merge_intervals(&raw)
    }
}

#[allow(clippy::cast_precision_loss)]
fn run_strategy(
    recordings: &[&EvaluatedRecording],
    budget_ms: u64,
    total_duration_ms: u64,
    config: EvalConfig,
    order: ReplayOrder,
) -> StrategyMetrics {
    let mut schedule: Vec<(u8, [u8; 32], usize, TimeSpanMs)> = Vec::new();
    for (rec_idx, recording) in recordings.iter().enumerate() {
        if order == ReplayOrder::FullChronological {
            let mut cursor = 0_u64;
            for gap in recording
                .missing_audio_gaps
                .iter()
                .copied()
                .chain(std::iter::once(TimeSpanMs {
                    start_ms: recording.duration_ms,
                    end_ms: recording.duration_ms,
                }))
            {
                if cursor < gap.start_ms {
                    schedule.push((
                        0,
                        [0_u8; 32],
                        rec_idx,
                        TimeSpanMs {
                            start_ms: cursor,
                            end_ms: gap.start_ms,
                        },
                    ));
                }
                cursor = gap.end_ms;
            }
            continue;
        }
        for candidate in &recording.candidates {
            let priority = match (&candidate.signal, order) {
                (CandidateSignal::Incomplete { .. }, _) => continue,
                (CandidateSignal::Changed, ReplayOrder::RankedTargeted) => 0,
                (CandidateSignal::Ambiguous, ReplayOrder::RankedTargeted) => 1,
                _ => 2,
            };
            let tie =
                deterministic_tie_hash(config.seed, &recording.recording_id, candidate.quote_span);
            schedule.push((priority, tie, rec_idx, candidate.quote_span));
        }
    }
    if order != ReplayOrder::FullChronological {
        schedule.sort_unstable();
    }

    let mut timelines: Vec<ReplayTimeline> = (0..recordings.len())
        .map(|_| ReplayTimeline::default())
        .collect();
    let mut elapsed_ms = 0_u64;
    let mut windows_started = 0_usize;

    for (window_index, (_, _, rec_idx, span)) in schedule.into_iter().enumerate() {
        let before = elapsed_ms;
        timelines[rec_idx].add_window(span, window_index, &mut elapsed_ms);
        if before < budget_ms && elapsed_ms > before {
            windows_started += 1;
        }
    }

    let heard_ms = budget_ms.min(elapsed_ms);
    let merged_interval_count: usize = timelines
        .iter()
        .map(|tl| tl.merged_heard_within_budget(budget_ms).len())
        .sum();
    let milli_minutes_per_recorded_hour = heard_ms
        .saturating_mul(60_000)
        .checked_div(total_duration_ms)
        .unwrap_or(0);
    let listening_minutes_per_recorded_hour = if total_duration_ms == 0 {
        0.0
    } else {
        (heard_ms as f64) * 60.0 / (total_duration_ms as f64)
    };

    let scorer = StrategyScorer {
        recordings,
        timelines: &timelines,
        budget_ms,
        config,
    };

    StrategyMetrics {
        heard_ms,
        merged_interval_count,
        windows_started,
        milli_minutes_per_recorded_hour,
        listening_minutes_per_recorded_hour,
        listener_a: scorer.score(|l| l.listener_a == ListenerRating::Unsupported),
        listener_b: scorer.score(|l| l.listener_b == ListenerRating::Unsupported),
        consensus_unsupported: scorer.score(|l| {
            l.listener_a == ListenerRating::Unsupported
                && l.listener_b == ListenerRating::Unsupported
        }),
        disagreement_stratum: scorer.score(|l| l.listener_a != l.listener_b).spans,
        uncertain_stratum: scorer
            .score(|l| {
                l.listener_a == ListenerRating::Uncertain
                    || l.listener_b == ListenerRating::Uncertain
            })
            .spans,
    }
}

struct StrategyScorer<'a> {
    recordings: &'a [&'a EvaluatedRecording],
    timelines: &'a [ReplayTimeline],
    budget_ms: u64,
    config: EvalConfig,
}

impl StrategyScorer<'_> {
    #[allow(clippy::cast_precision_loss)]
    fn score(&self, predicate: impl Fn(&ListenerLabel) -> bool) -> StratumScore {
        let mut per_recording_counts: Vec<(usize, usize)> =
            Vec::with_capacity(self.recordings.len());
        let mut completion_times: Vec<Option<u64>> = Vec::new();
        let mut false_alarm_windows = 0_usize;
        let mut missed_stable_errors = 0_usize;

        for (recording, timeline) in self.recordings.iter().zip(self.timelines) {
            let targets: Vec<TimeSpanMs> = recording
                .labels
                .iter()
                .filter(|label| predicate(label))
                .map(|label| label.span)
                .collect();
            let merged_at_budget = timeline.merged_heard_within_budget(self.budget_ms);

            let mut covered_at_budget = 0_usize;
            for &target in &targets {
                let finish = timeline.full_coverage_time(target);
                completion_times.push(finish);
                let is_covered = interval_covered_by_merged(target, &merged_at_budget);
                if is_covered {
                    covered_at_budget += 1;
                } else {
                    let overlaps_stable = recording.candidates.iter().any(|candidate| {
                        matches!(
                            candidate.signal,
                            CandidateSignal::Stable | CandidateSignal::OutsideOnlyNegativeControl
                        ) && candidate.quote_span.overlaps(target)
                    });
                    if overlaps_stable {
                        missed_stable_errors += 1;
                    }
                }
            }
            per_recording_counts.push((covered_at_budget, targets.len()));

            let mut window_hit_target: BTreeMap<usize, bool> = BTreeMap::new();
            for piece in &timeline.pieces {
                let Some(heard_span) = piece.heard_within_budget(self.budget_ms) else {
                    continue;
                };
                let hits = targets.iter().any(|target| heard_span.overlaps(*target));
                *window_hit_target.entry(piece.window_index).or_insert(false) |= hits;
            }
            false_alarm_windows += window_hit_target.values().filter(|&&hit| !hit).count();
        }

        let reviewed: usize = per_recording_counts.iter().map(|&(r, _)| r).sum();
        let total: usize = per_recording_counts.iter().map(|&(_, n)| n).sum();
        let recall = if total == 0 {
            None
        } else {
            Some((reviewed as f64) / (total as f64))
        };

        let recording_recall_ci_95 =
            if per_recording_counts.iter().filter(|&&(_, n)| n > 0).count() >= 2 {
                bootstrap_recording_ratio(
                    &per_recording_counts,
                    self.config.bootstrap_samples,
                    self.config.seed,
                )
            } else {
                None
            };

        let mut finite_completions: Vec<u64> = completion_times.iter().flatten().copied().collect();
        finite_completions.sort_unstable();

        let max_attainable_recall = if total == 0 {
            None
        } else {
            Some((finite_completions.len() as f64) / (total as f64))
        };
        let all_targets_reviewed_at_ms = if total > 0 && finite_completions.len() == total {
            finite_completions.last().copied()
        } else {
            None
        };

        let required_targets = if total == 0 {
            0
        } else {
            (total.saturating_mul(usize::from(self.config.target_recall_bps)))
                .div_ceil(10_000)
                .max(1)
        };
        let target_recall_reached_at_ms =
            if total > 0 && finite_completions.len() >= required_targets {
                Some(finite_completions[required_targets - 1])
            } else {
                None
            };

        StratumScore {
            spans: SpanCoverageMetrics {
                total,
                reviewed,
                missed: total.saturating_sub(reviewed),
                recall,
                recording_recall_ci_95,
            },
            false_alarm_windows,
            missed_stable_errors,
            max_attainable_recall,
            target_recall_reached_at_ms,
            all_targets_reviewed_at_ms,
        }
    }
}

struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    const fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_index(&mut self, bound: usize) -> usize {
        let bound_u64 = u64::try_from(bound).unwrap_or(u64::MAX);
        let zone = u64::MAX - (u64::MAX % bound_u64);
        loop {
            let value = self.next_u64();
            if value < zone {
                return usize::try_from(value % bound_u64).unwrap_or(0);
            }
        }
    }
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn bootstrap_recording_ratio(
    pairs: &[(usize, usize)],
    samples: usize,
    seed: u64,
) -> Option<BootstrapInterval> {
    if pairs.is_empty() || samples == 0 {
        return None;
    }
    let total_targets: usize = pairs.iter().map(|&(_, n)| n).sum();
    if total_targets == 0 {
        return None;
    }
    let mut rng = SplitMix64::new(seed);
    let mut values = Vec::with_capacity(samples);
    let count = pairs.len();
    for _ in 0..samples {
        let mut reviewed = 0_usize;
        let mut total = 0_usize;
        for _ in 0..count {
            let (rec_reviewed, rec_total) = pairs[rng.next_index(count)];
            reviewed = reviewed.saturating_add(rec_reviewed);
            total = total.saturating_add(rec_total);
        }
        if total > 0 {
            values.push((reviewed as f64) / (total as f64));
        }
    }
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    Some(BootstrapInterval {
        lower: quantile(&values, 0.025),
        upper: quantile(&values, 0.975),
        confidence_level: CONFIDENCE_LEVEL_95,
        samples,
        seed,
    })
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn quantile(sorted: &[f64], p: f64) -> f64 {
    if sorted.len() == 1 {
        return sorted[0];
    }
    let pos = p * ((sorted.len() - 1) as f64);
    let lower_idx = pos.floor() as usize;
    let upper_idx = pos.ceil() as usize;
    let weight = pos - (lower_idx as f64);
    sorted[lower_idx] * (1.0 - weight) + sorted[upper_idx] * weight
}

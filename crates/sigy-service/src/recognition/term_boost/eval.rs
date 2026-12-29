//! Offline paired baseline-vs-boosted candidate-pass evaluator and go/no-go decision rule (#87).
//!
//! Uses `crate::monitor::term_matches` verbatim so recall, precision, false insertions per
//! audio hour per term, and RTF overhead match production monitor semantics with zero drift.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::monitor::term_matches;
use crate::recognition::quote_stability::{
    BootstrapInterval, DEFAULT_BOOTSTRAP_SAMPLES, DEFAULT_BOOTSTRAP_SEED, MaterialKind, SplitKind,
};

use super::hotwords::MonitorTermSpec;
use super::{CANDIDATE_NOT_THE_RECORD_NOTICE, TERM_MATCHER_ID, TermBoostError};

/// Issue #87 assumption 1: minimum term instances per evaluated language before gating.
pub const DEFAULT_MIN_TERM_INSTANCES_PER_LANGUAGE: usize = 30;
/// Issue #87 assumption 2: minimum recall gain in percentage points for a boosted pass to earn its cost.
pub const DEFAULT_MIN_RECALL_GAIN_PP: f64 = 20.0;
/// Maximum allowed false insertions per audio hour per active term.
pub const DEFAULT_MAX_FALSE_INSERTIONS_PER_HOUR_PER_TERM: f64 = 0.5;
/// Maximum allowed precision drop in percentage points relative to baseline.
pub const DEFAULT_MAX_PRECISION_DROP_PP: f64 = 10.0;
/// Maximum allowed additional CPU real-time factor (`boosted_rtf - baseline_rtf`).
pub const DEFAULT_MAX_RTF_OVERHEAD: f64 = 0.5;

/// One paired offline evaluation clip comparing unbiased baseline text against a boosted pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairedTermClip {
    pub clip_id: String,
    pub recording_id: String,
    pub language: String,
    pub split: SplitKind,
    pub material: MaterialKind,
    pub audio_duration_ms: u64,
    pub baseline_cpu_ms: u64,
    pub boosted_cpu_ms: u64,
    pub reference_text: String,
    pub baseline_text: String,
    pub boosted_text: String,
}

/// Decision-rule thresholds for evaluating whether a term-boosted candidate pass earns its cost.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TermBoostEvalConfig {
    pub min_term_instances_per_language: usize,
    pub min_recall_gain_pp: f64,
    pub max_false_insertions_per_hour_per_term: f64,
    pub max_precision_drop_pp: f64,
    pub max_rtf_overhead: f64,
    pub bootstrap_samples: usize,
    pub bootstrap_seed: u64,
}

impl Default for TermBoostEvalConfig {
    fn default() -> Self {
        Self {
            min_term_instances_per_language: DEFAULT_MIN_TERM_INSTANCES_PER_LANGUAGE,
            min_recall_gain_pp: DEFAULT_MIN_RECALL_GAIN_PP,
            max_false_insertions_per_hour_per_term: DEFAULT_MAX_FALSE_INSERTIONS_PER_HOUR_PER_TERM,
            max_precision_drop_pp: DEFAULT_MAX_PRECISION_DROP_PP,
            max_rtf_overhead: DEFAULT_MAX_RTF_OVERHEAD,
            bootstrap_samples: DEFAULT_BOOTSTRAP_SAMPLES,
            bootstrap_seed: DEFAULT_BOOTSTRAP_SEED,
        }
    }
}

/// Paired baseline-vs-boosted counts and rates for an evaluation slice.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TermRecallMetrics {
    pub evaluated_clips: usize,
    pub evaluated_pairs: usize,
    pub total_audio_ms: u64,
    pub reference_hits: usize,
    pub baseline_tp: usize,
    pub baseline_fp: usize,
    pub boosted_tp: usize,
    pub boosted_fp: usize,
    pub both_hit: usize,
    pub baseline_only_hits: usize,
    pub boosted_only_hits: usize,
    pub both_missed: usize,
    pub negative_control_pairs: usize,
    pub baseline_negative_control_hits: usize,
    pub boosted_negative_control_hits: usize,
    pub baseline_recall: Option<f64>,
    pub boosted_recall: Option<f64>,
    pub recall_gain_pp: Option<f64>,
    pub baseline_precision: Option<f64>,
    pub boosted_precision: Option<f64>,
    pub precision_drop_pp: Option<f64>,
    pub baseline_false_insertions_per_hour_per_term: Option<f64>,
    pub boosted_false_insertions_per_hour_per_term: Option<f64>,
    pub boosted_negative_insertions_per_hour_per_term: Option<f64>,
    pub baseline_rtf: Option<f64>,
    pub boosted_rtf: Option<f64>,
    pub rtf_overhead: Option<f64>,
}

/// Per-language summary row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanguageBoostMetrics {
    pub language: String,
    pub active_terms: usize,
    pub negative_control_terms: usize,
    pub metrics: TermRecallMetrics,
}

/// Per-term summary row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PerTermBoostMetrics {
    pub id: String,
    pub language: String,
    pub term: String,
    pub negative_control: bool,
    pub reference_hits: usize,
    pub baseline_tp: usize,
    pub baseline_fp: usize,
    pub boosted_tp: usize,
    pub boosted_fp: usize,
    pub boosted_only_hits: usize,
    pub baseline_only_hits: usize,
}

/// Explicit reason a boosted candidate pass failed or could not be decided.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoostRejectionReason {
    MissingHoldoutClips,
    MissingNegativeControls,
    InsufficientTermInstances,
    SyntheticOnlyData,
    RecallGainBelowThreshold,
    FalseInsertionsExceeded,
    PrecisionDropExceeded,
    RtfOverheadExceeded,
}

/// Outcome of the offline go/no-go decision rule for a term-boosted candidate pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoostDecision {
    Go,
    NoGo,
    InsufficientEvidence,
}

/// Complete deterministic report from [`evaluate_term_boost_pass`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TermBoostEvalReport {
    pub matcher_id: String,
    pub notice: String,
    pub decision: BoostDecision,
    pub rejection_reasons: Vec<BoostRejectionReason>,
    pub design_clips_excluded: usize,
    pub holdout_clips_evaluated: usize,
    pub holdout_non_synthetic_clips: usize,
    pub overall: TermRecallMetrics,
    pub paired_recall_gain_pp_ci: Option<BootstrapInterval>,
    pub by_language: BTreeMap<String, LanguageBoostMetrics>,
    pub by_term: Vec<PerTermBoostMetrics>,
}

#[derive(Default)]
struct MetricsAcc {
    clips: usize,
    pairs: usize,
    audio_ms: u64,
    baseline_cpu_ms: u64,
    boosted_cpu_ms: u64,
    ref_hits: usize,
    base_tp: usize,
    base_fp: usize,
    boost_tp: usize,
    boost_fp: usize,
    both_hit: usize,
    base_only: usize,
    boost_only: usize,
    both_missed: usize,
    neg_pairs: usize,
    base_neg_hits: usize,
    boost_neg_hits: usize,
    active_term_ids: BTreeSet<String>,
    neg_term_ids: BTreeSet<String>,
}

impl MetricsAcc {
    fn add_clip(&mut self, clip: &PairedTermClip) {
        self.clips += 1;
        self.audio_ms = self.audio_ms.saturating_add(clip.audio_duration_ms);
        self.baseline_cpu_ms = self.baseline_cpu_ms.saturating_add(clip.baseline_cpu_ms);
        self.boosted_cpu_ms = self.boosted_cpu_ms.saturating_add(clip.boosted_cpu_ms);
    }

    fn observe(&mut self, term: &MonitorTermSpec, ref_hit: bool, base_hit: bool, boost_hit: bool) {
        self.pairs += 1;
        self.active_term_ids.insert(term.id.clone());
        if term.negative_control {
            self.neg_term_ids.insert(term.id.clone());
            self.neg_pairs += 1;
            self.base_neg_hits += usize::from(base_hit);
            self.boost_neg_hits += usize::from(boost_hit);
        }
        if ref_hit {
            self.ref_hits += 1;
            self.base_tp += usize::from(base_hit);
            self.boost_tp += usize::from(boost_hit);
            match (base_hit, boost_hit) {
                (true, true) => self.both_hit += 1,
                (true, false) => self.base_only += 1,
                (false, true) => self.boost_only += 1,
                (false, false) => self.both_missed += 1,
            }
        } else {
            self.base_fp += usize::from(base_hit);
            self.boost_fp += usize::from(boost_hit);
        }
    }

    fn finish(&self) -> Result<TermRecallMetrics, TermBoostError> {
        let base_recall = ratio(self.base_tp, self.ref_hits)?;
        let boost_recall = ratio(self.boost_tp, self.ref_hits)?;
        let recall_gain_pp = match (base_recall, boost_recall) {
            (Some(b), Some(p)) => Some((p - b) * 100.0),
            _ => None,
        };

        let base_precision = ratio(self.base_tp, self.base_tp + self.base_fp)?;
        let boost_precision = ratio(self.boost_tp, self.boost_tp + self.boost_fp)?;
        let precision_drop_pp = match (base_precision, boost_precision) {
            (Some(b), Some(p)) => Some((b - p) * 100.0),
            _ => None,
        };

        let audio_hours = u64_to_f64(self.audio_ms)? / 3_600_000.0;
        let active_terms = usize_to_f64(self.active_term_ids.len())?;
        let neg_terms = usize_to_f64(self.neg_term_ids.len())?;

        let (base_fi, boost_fi) = if audio_hours > 0.0 && active_terms > 0.0 {
            let denom = audio_hours * active_terms;
            (
                Some(usize_to_f64(self.base_fp)? / denom),
                Some(usize_to_f64(self.boost_fp)? / denom),
            )
        } else {
            (None, None)
        };
        let boost_neg_fi = if audio_hours > 0.0 && neg_terms > 0.0 {
            Some(usize_to_f64(self.boost_neg_hits)? / (audio_hours * neg_terms))
        } else {
            None
        };

        let (base_rtf, boost_rtf, rtf_overhead) = if self.audio_ms > 0 {
            let denom = u64_to_f64(self.audio_ms)?;
            let b = u64_to_f64(self.baseline_cpu_ms)? / denom;
            let p = u64_to_f64(self.boosted_cpu_ms)? / denom;
            (Some(b), Some(p), Some(p - b))
        } else {
            (None, None, None)
        };

        Ok(TermRecallMetrics {
            evaluated_clips: self.clips,
            evaluated_pairs: self.pairs,
            total_audio_ms: self.audio_ms,
            reference_hits: self.ref_hits,
            baseline_tp: self.base_tp,
            baseline_fp: self.base_fp,
            boosted_tp: self.boost_tp,
            boosted_fp: self.boost_fp,
            both_hit: self.both_hit,
            baseline_only_hits: self.base_only,
            boosted_only_hits: self.boost_only,
            both_missed: self.both_missed,
            negative_control_pairs: self.neg_pairs,
            baseline_negative_control_hits: self.base_neg_hits,
            boosted_negative_control_hits: self.boost_neg_hits,
            baseline_recall: base_recall,
            boosted_recall: boost_recall,
            recall_gain_pp,
            baseline_precision: base_precision,
            boosted_precision: boost_precision,
            precision_drop_pp,
            baseline_false_insertions_per_hour_per_term: base_fi,
            boosted_false_insertions_per_hour_per_term: boost_fi,
            boosted_negative_insertions_per_hour_per_term: boost_neg_fi,
            baseline_rtf: base_rtf,
            boosted_rtf: boost_rtf,
            rtf_overhead,
        })
    }
}

/// Evaluate paired baseline vs term-boosted clips on the holdout split using exact
/// `sigy_service::monitor::term_matches` semantics and strict precision/false-insertion guards.
///
/// # Errors
/// Returns [`TermBoostError`] on empty inputs, duplicate clip/term IDs, zero audio duration,
/// design/holdout recording ID leakage, or a negative-control term appearing in reference text.
#[allow(clippy::too_many_lines)]
pub fn evaluate_term_boost_pass(
    clips: &[PairedTermClip],
    terms: &[MonitorTermSpec],
    config: &TermBoostEvalConfig,
) -> Result<TermBoostEvalReport, TermBoostError> {
    if clips.is_empty() {
        return Err(TermBoostError::EmptyInput("clips"));
    }
    if terms.is_empty() {
        return Err(TermBoostError::EmptyInput("terms"));
    }
    if config.bootstrap_samples == 0 {
        return Err(TermBoostError::InvalidField {
            field: "bootstrap_samples",
            detail: "must be >= 1".to_owned(),
        });
    }

    let mut seen_clip_ids = BTreeSet::new();
    let mut design_recordings = BTreeSet::new();
    let mut holdout_recordings = BTreeSet::new();

    for clip in clips {
        if clip.clip_id.trim().is_empty() || !seen_clip_ids.insert(clip.clip_id.as_str()) {
            return Err(TermBoostError::DuplicateIdentifier {
                field: "clip_id",
                id: clip.clip_id.clone(),
            });
        }
        if clip.recording_id.trim().is_empty() {
            return Err(TermBoostError::InvalidField {
                field: "recording_id",
                detail: "must not be empty".to_owned(),
            });
        }
        if clip.audio_duration_ms == 0 {
            return Err(TermBoostError::InvalidField {
                field: "audio_duration_ms",
                detail: format!("clip '{}' has zero audio duration", clip.clip_id),
            });
        }
        match clip.split {
            SplitKind::Train => {
                design_recordings.insert(clip.recording_id.as_str());
            }
            SplitKind::Holdout => {
                holdout_recordings.insert(clip.recording_id.as_str());
            }
        }
    }

    if let Some(leaked) = design_recordings.intersection(&holdout_recordings).next() {
        return Err(TermBoostError::SplitLeakage {
            recording_id: (*leaked).to_owned(),
        });
    }

    let mut seen_term_ids = BTreeSet::new();
    for term in terms {
        if term.id.trim().is_empty() || !seen_term_ids.insert(term.id.as_str()) {
            return Err(TermBoostError::DuplicateIdentifier {
                field: "term.id",
                id: term.id.clone(),
            });
        }
    }

    let mut overall_acc = MetricsAcc::default();
    let mut by_lang_acc: BTreeMap<String, MetricsAcc> = BTreeMap::new();
    let mut by_term_acc: Vec<PerTermBoostMetrics> = terms
        .iter()
        .map(|t| PerTermBoostMetrics {
            id: t.id.clone(),
            language: t.language.to_ascii_lowercase(),
            term: t.term.clone(),
            negative_control: t.negative_control,
            reference_hits: 0,
            baseline_tp: 0,
            baseline_fp: 0,
            boosted_tp: 0,
            boosted_fp: 0,
            boosted_only_hits: 0,
            baseline_only_hits: 0,
        })
        .collect();

    let mut design_clips_excluded = 0_usize;
    let mut holdout_clips_evaluated = 0_usize;
    let mut holdout_non_synthetic_clips = 0_usize;
    let mut clip_recall_triples: Vec<(usize, usize, usize)> = Vec::new();

    for clip in clips {
        if clip.split != SplitKind::Holdout {
            design_clips_excluded += 1;
            continue;
        }
        holdout_clips_evaluated += 1;
        if clip.material == MaterialKind::AuthorizedSpeech {
            holdout_non_synthetic_clips += 1;
        }
        let clip_lang = clip.language.to_ascii_lowercase();
        let lang_acc = by_lang_acc.entry(clip_lang.clone()).or_default();
        overall_acc.add_clip(clip);
        lang_acc.add_clip(clip);

        let mut clip_base_tp = 0_usize;
        let mut clip_boost_tp = 0_usize;
        let mut clip_ref = 0_usize;

        for (idx, term) in terms.iter().enumerate() {
            if term.language.to_ascii_lowercase() != clip_lang {
                continue;
            }
            let ref_hit = term_matches(&term.term, &clip.reference_text);
            if ref_hit && term.negative_control {
                return Err(TermBoostError::NegativeControlInReference {
                    term_id: term.id.clone(),
                    clip_id: clip.clip_id.clone(),
                });
            }
            let base_hit = term_matches(&term.term, &clip.baseline_text);
            let boost_hit = term_matches(&term.term, &clip.boosted_text);

            overall_acc.observe(term, ref_hit, base_hit, boost_hit);
            lang_acc.observe(term, ref_hit, base_hit, boost_hit);

            let row = &mut by_term_acc[idx];
            if ref_hit {
                clip_ref += 1;
                clip_base_tp += usize::from(base_hit);
                clip_boost_tp += usize::from(boost_hit);
                row.reference_hits += 1;
                row.baseline_tp += usize::from(base_hit);
                row.boosted_tp += usize::from(boost_hit);
                if boost_hit && !base_hit {
                    row.boosted_only_hits += 1;
                } else if base_hit && !boost_hit {
                    row.baseline_only_hits += 1;
                }
            } else {
                row.baseline_fp += usize::from(base_hit);
                row.boosted_fp += usize::from(boost_hit);
            }
        }
        if clip_ref > 0 {
            clip_recall_triples.push((clip_base_tp, clip_boost_tp, clip_ref));
        }
    }

    let overall = overall_acc.finish()?;
    let mut by_language = BTreeMap::new();
    for (lang, acc) in &by_lang_acc {
        by_language.insert(
            lang.clone(),
            LanguageBoostMetrics {
                language: lang.clone(),
                active_terms: acc.active_term_ids.len(),
                negative_control_terms: acc.neg_term_ids.len(),
                metrics: acc.finish()?,
            },
        );
    }

    let paired_recall_gain_pp_ci = bootstrap_recall_gain_pp(
        &clip_recall_triples,
        config.bootstrap_samples,
        config.bootstrap_seed,
    )?;

    let mut rejection_reasons = Vec::new();
    if holdout_clips_evaluated == 0 {
        rejection_reasons.push(BoostRejectionReason::MissingHoldoutClips);
    }
    if overall.negative_control_pairs == 0 {
        rejection_reasons.push(BoostRejectionReason::MissingNegativeControls);
    }
    let any_underpowered_language = by_language.is_empty()
        || by_language
            .values()
            .any(|row| row.metrics.reference_hits < config.min_term_instances_per_language);
    if any_underpowered_language {
        rejection_reasons.push(BoostRejectionReason::InsufficientTermInstances);
    }
    if holdout_clips_evaluated > 0 && holdout_non_synthetic_clips == 0 {
        rejection_reasons.push(BoostRejectionReason::SyntheticOnlyData);
    }
    if overall
        .recall_gain_pp
        .is_some_and(|gain| gain < config.min_recall_gain_pp)
    {
        rejection_reasons.push(BoostRejectionReason::RecallGainBelowThreshold);
    }
    let fi_exceeded = overall
        .boosted_false_insertions_per_hour_per_term
        .is_some_and(|fi| fi > config.max_false_insertions_per_hour_per_term)
        || overall
            .boosted_negative_insertions_per_hour_per_term
            .is_some_and(|fi| fi > config.max_false_insertions_per_hour_per_term);
    if fi_exceeded {
        rejection_reasons.push(BoostRejectionReason::FalseInsertionsExceeded);
    }
    if overall
        .precision_drop_pp
        .is_some_and(|drop| drop > config.max_precision_drop_pp)
    {
        rejection_reasons.push(BoostRejectionReason::PrecisionDropExceeded);
    }
    if overall
        .rtf_overhead
        .is_some_and(|overhead| overhead > config.max_rtf_overhead)
    {
        rejection_reasons.push(BoostRejectionReason::RtfOverheadExceeded);
    }

    let decision = if rejection_reasons.is_empty() {
        BoostDecision::Go
    } else if rejection_reasons.iter().all(|r| {
        matches!(
            r,
            BoostRejectionReason::MissingHoldoutClips
                | BoostRejectionReason::MissingNegativeControls
                | BoostRejectionReason::InsufficientTermInstances
        )
    }) {
        BoostDecision::InsufficientEvidence
    } else {
        BoostDecision::NoGo
    };

    Ok(TermBoostEvalReport {
        matcher_id: TERM_MATCHER_ID.to_owned(),
        notice: CANDIDATE_NOT_THE_RECORD_NOTICE.to_owned(),
        decision,
        rejection_reasons,
        design_clips_excluded,
        holdout_clips_evaluated,
        holdout_non_synthetic_clips,
        overall,
        paired_recall_gain_pp_ci,
        by_language,
        by_term: by_term_acc,
    })
}

fn usize_to_f64(value: usize) -> Result<f64, TermBoostError> {
    u32::try_from(value)
        .map(f64::from)
        .map_err(|_| TermBoostError::NumericRange("usize_to_f64"))
}

fn u64_to_f64(value: u64) -> Result<f64, TermBoostError> {
    u32::try_from(value)
        .map(f64::from)
        .map_err(|_| TermBoostError::NumericRange("u64_to_f64"))
}

fn ratio(num: usize, den: usize) -> Result<Option<f64>, TermBoostError> {
    if den == 0 {
        return Ok(None);
    }
    Ok(Some(usize_to_f64(num)? / usize_to_f64(den)?))
}

fn bootstrap_recall_gain_pp(
    clip_triples: &[(usize, usize, usize)],
    samples: usize,
    seed: u64,
) -> Result<Option<BootstrapInterval>, TermBoostError> {
    if clip_triples.is_empty() {
        return Ok(None);
    }
    let mut state = if seed == 0 {
        0x9E37_79B9_7F4A_7C15
    } else {
        seed
    };
    let n = clip_triples.len();
    let mut diffs = Vec::with_capacity(samples);

    for _ in 0..samples {
        let mut base_tp = 0_usize;
        let mut boost_tp = 0_usize;
        let mut ref_total = 0_usize;
        for _ in 0..n {
            state = splitmix64(state);
            let idx = usize::try_from(state % (n as u64)).unwrap_or(0);
            let (b, p, r) = clip_triples[idx];
            base_tp += b;
            boost_tp += p;
            ref_total += r;
        }
        if ref_total > 0 {
            let denom = usize_to_f64(ref_total)?;
            let gain_pp = ((usize_to_f64(boost_tp)? - usize_to_f64(base_tp)?) / denom) * 100.0;
            diffs.push(gain_pp);
        }
    }

    if diffs.is_empty() {
        return Ok(None);
    }
    diffs.sort_by(f64::total_cmp);
    let lo_idx = (diffs.len().saturating_mul(25)) / 1000;
    let hi_idx = ((diffs.len().saturating_mul(975)) / 1000).min(diffs.len() - 1);
    Ok(Some(BootstrapInterval {
        lower: diffs[lo_idx],
        upper: diffs[hi_idx],
        confidence_level: 0.95,
        samples: diffs.len(),
        seed,
    }))
}

const fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

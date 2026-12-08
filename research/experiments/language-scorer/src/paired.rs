use std::collections::BTreeMap;

use serde::Serialize;

use crate::intervals::{
    BootstrapInterval, DEFAULT_BOOTSTRAP_SAMPLES, WilsonInterval, bootstrap_paired_diff,
    language_matches_expected, wilson_95,
};
use crate::metrics::{
    MAX_ALIGNMENT_CELLS, Metrics, NORMALIZATION_ID, Rule, alignment_cells, normalize, rule,
};
use crate::records::{Outcome, Validated};
use crate::selection::{CONFIGS, DATASET_REVISION, MANIFEST_SHA256, Partition, Selection};

#[derive(Clone, Debug, Default, Serialize)]
pub struct PairedMetricDiff {
    pub shared_reference_units: usize,
    pub errors_a: usize,
    pub errors_b: usize,
    pub delta_errors: isize,
    pub rate_a: Option<f64>,
    pub rate_b: Option<f64>,
    pub diff: Option<f64>,
    pub paired_ci: Option<BootstrapInterval>,
    pub a_better: usize,
    pub tied: usize,
    pub b_better: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct PairedMetrics {
    pub clips: usize,
    pub cer: PairedMetricDiff,
    pub whitespace_wer: PairedMetricDiff,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct PairedLidSummary {
    pub recognized_a: usize,
    pub recognized_b: usize,
    pub language_expected_match_a_ci: Option<WilsonInterval>,
    pub language_expected_match_b_ci: Option<WilsonInterval>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct PairedAggregate {
    pub all_clips_missing_output_as_empty: PairedMetrics,
    pub both_recognized: PairedMetrics,
    pub lid: PairedLidSummary,
}

#[derive(Serialize)]
pub struct PairedLanguageReport {
    pub normalization: Rule,
    pub comparison: PairedAggregate,
}

#[derive(Serialize)]
pub struct PairedClipReport {
    pub clip_id: String,
    pub config: String,
    pub outcome_a: Outcome,
    pub outcome_b: Outcome,
    pub metrics_a: Metrics,
    pub metrics_b: Metrics,
    pub cer_delta_errors: isize,
    pub wer_delta_errors: isize,
}

#[derive(Serialize)]
pub struct PairedReport {
    pub schema_version: u32,
    pub scope: &'static str,
    pub scorer_version: &'static str,
    pub scorer_source_bundle_sha256: String,
    pub manifest_sha256: &'static str,
    pub dataset_revision: &'static str,
    pub partition: Partition,
    pub reference_artifact_sha256: String,
    pub candidate_a_artifact_sha256: String,
    pub candidate_b_artifact_sha256: String,
    pub declared_profile_a_sha256: String,
    pub declared_profile_b_sha256: String,
    pub normalization_id: &'static str,
    pub sign_convention: &'static str,
    pub bootstrap_seed: u64,
    pub bootstrap_samples: usize,
    pub total: PairedAggregate,
    pub by_language: BTreeMap<String, PairedLanguageReport>,
    pub clips: Vec<PairedClipReport>,
}

struct ClipPair {
    clip_id: String,
    config: String,
    outcome_a: Outcome,
    outcome_b: Outcome,
    metrics_a: Metrics,
    metrics_b: Metrics,
}

pub struct PairedDigests {
    pub reference: String,
    pub first_candidate: String,
    pub second_candidate: String,
}

/// Compare two validated ASR candidate artifacts over identical clip sets using paired
/// clip-level bootstrap confidence intervals.
///
/// # Errors
/// Fails closed if clip sets or references differ, or if alignment bounds are exceeded.
pub fn compare(
    selection: &Selection,
    partition: Partition,
    first: &Validated,
    second: &Validated,
    digests: PairedDigests,
    seed: u64,
) -> Result<PairedReport, String> {
    let pairs = prepare_pairs(selection, first, second)?;
    let total = summarize(&pairs, seed)?;
    let mut by_language = BTreeMap::new();
    for config in CONFIGS {
        let subset: Vec<&ClipPair> = pairs.iter().filter(|pair| pair.config == *config).collect();
        by_language.insert(
            config.to_owned(),
            PairedLanguageReport {
                normalization: rule(config)?,
                comparison: summarize_refs(&subset, seed)?,
            },
        );
    }
    let clips = clip_reports(pairs)?;
    Ok(PairedReport {
        schema_version: 1,
        scope: "paired offline comparison over shared clip IDs; smoke screening is not language qualification",
        scorer_version: env!("CARGO_PKG_VERSION"),
        scorer_source_bundle_sha256: crate::scoring::source_bundle_digest(),
        manifest_sha256: MANIFEST_SHA256,
        dataset_revision: DATASET_REVISION,
        partition,
        reference_artifact_sha256: digests.reference,
        candidate_a_artifact_sha256: digests.first_candidate,
        candidate_b_artifact_sha256: digests.second_candidate,
        declared_profile_a_sha256: first.profile_sha256.clone(),
        declared_profile_b_sha256: second.profile_sha256.clone(),
        normalization_id: NORMALIZATION_ID,
        sign_convention: "delta = candidate_b - candidate_a; negative values indicate lower error for candidate B",
        bootstrap_seed: seed,
        bootstrap_samples: DEFAULT_BOOTSTRAP_SAMPLES,
        total,
        by_language,
        clips,
    })
}

fn prepare_pairs(
    selection: &Selection,
    first: &Validated,
    second: &Validated,
) -> Result<Vec<ClipPair>, String> {
    if !first.references.keys().eq(second.references.keys())
        || !first.candidates.keys().eq(second.candidates.keys())
        || !first.references.keys().eq(first.candidates.keys())
    {
        return Err("paired comparison requires identical clip sets for both candidates".into());
    }
    let mut pairs = Vec::with_capacity(first.references.len());
    let mut cells = 0_usize;
    for (id, reference_first) in &first.references {
        let reference_second = second
            .references
            .get(id)
            .ok_or("missing reference for candidate B")?;
        if reference_first.text != reference_second.text {
            return Err("paired comparison references disagree".into());
        }
        let candidate_first = first
            .candidates
            .get(id)
            .ok_or("missing validated candidate A")?;
        let candidate_second = second
            .candidates
            .get(id)
            .ok_or("missing validated candidate B")?;
        let asset = selection.by_id.get(id).ok_or("missing validated asset")?;
        let norm_ref = normalize(&reference_first.text)?;
        let norm_first = normalize(candidate_first.outcome.text().unwrap_or(""))?;
        let norm_second = normalize(candidate_second.outcome.text().unwrap_or(""))?;
        cells = cells
            .checked_add(alignment_cells(&norm_ref, &norm_first))
            .and_then(|value| value.checked_add(alignment_cells(&norm_ref, &norm_second)))
            .ok_or("paired alignment work budget overflow")?;
        if cells > MAX_ALIGNMENT_CELLS {
            return Err(
                "paired run exceeds 32000000 alignment-cell budget; no partial report".into(),
            );
        }
        pairs.push(ClipPair {
            clip_id: id.clone(),
            config: asset.config.clone(),
            outcome_a: candidate_first.outcome.clone(),
            outcome_b: candidate_second.outcome.clone(),
            metrics_a: Metrics::measured(&norm_ref, &norm_first),
            metrics_b: Metrics::measured(&norm_ref, &norm_second),
        });
    }
    Ok(pairs)
}

fn clip_reports(pairs: Vec<ClipPair>) -> Result<Vec<PairedClipReport>, String> {
    let mut clips = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let cer_delta_errors = signed_delta(pair.metrics_a.cer.errors, pair.metrics_b.cer.errors)?;
        let wer_delta_errors = signed_delta(
            pair.metrics_a.whitespace_wer.errors,
            pair.metrics_b.whitespace_wer.errors,
        )?;
        clips.push(PairedClipReport {
            clip_id: pair.clip_id,
            config: pair.config,
            outcome_a: pair.outcome_a,
            outcome_b: pair.outcome_b,
            metrics_a: pair.metrics_a,
            metrics_b: pair.metrics_b,
            cer_delta_errors,
            wer_delta_errors,
        });
    }
    Ok(clips)
}

fn summarize(pairs: &[ClipPair], seed: u64) -> Result<PairedAggregate, String> {
    let refs: Vec<&ClipPair> = pairs.iter().collect();
    summarize_refs(&refs, seed)
}

fn summarize_refs(pairs: &[&ClipPair], seed: u64) -> Result<PairedAggregate, String> {
    let both_recognized_pairs: Vec<&ClipPair> = pairs
        .iter()
        .copied()
        .filter(|pair| {
            matches!(pair.outcome_a, Outcome::Recognized { .. })
                && matches!(pair.outcome_b, Outcome::Recognized { .. })
        })
        .collect();

    let mut recognized_a = 0_usize;
    let mut match_a = 0_usize;
    let mut recognized_b = 0_usize;
    let mut match_b = 0_usize;
    for pair in pairs {
        if let Outcome::Recognized { language, .. } = &pair.outcome_a {
            recognized_a += 1;
            match_a += usize::from(language_matches_expected(&pair.config, language));
        }
        if let Outcome::Recognized { language, .. } = &pair.outcome_b {
            recognized_b += 1;
            match_b += usize::from(language_matches_expected(&pair.config, language));
        }
    }

    Ok(PairedAggregate {
        all_clips_missing_output_as_empty: paired_metrics(pairs, seed)?,
        both_recognized: paired_metrics(&both_recognized_pairs, seed)?,
        lid: PairedLidSummary {
            recognized_a,
            recognized_b,
            language_expected_match_a_ci: wilson_95(match_a, recognized_a),
            language_expected_match_b_ci: wilson_95(match_b, recognized_b),
        },
    })
}

fn paired_metrics(pairs: &[&ClipPair], seed: u64) -> Result<PairedMetrics, String> {
    let cer_tuples: Vec<(usize, usize, usize)> = pairs
        .iter()
        .map(|pair| {
            (
                pair.metrics_a.cer.errors,
                pair.metrics_b.cer.errors,
                pair.metrics_a.cer.reference_units,
            )
        })
        .collect();
    let wer_tuples: Vec<(usize, usize, usize)> = pairs
        .iter()
        .map(|pair| {
            (
                pair.metrics_a.whitespace_wer.errors,
                pair.metrics_b.whitespace_wer.errors,
                pair.metrics_a.whitespace_wer.reference_units,
            )
        })
        .collect();
    Ok(PairedMetrics {
        clips: pairs.len(),
        cer: metric_diff(&cer_tuples, seed)?,
        whitespace_wer: metric_diff(&wer_tuples, seed)?,
    })
}

#[allow(clippy::cast_precision_loss)]
fn metric_diff(tuples: &[(usize, usize, usize)], seed: u64) -> Result<PairedMetricDiff, String> {
    let mut shared_reference_units = 0_usize;
    let mut errors_a = 0_usize;
    let mut errors_b = 0_usize;
    let mut a_better = 0_usize;
    let mut tied = 0_usize;
    let mut b_better = 0_usize;
    for &(a, b, units) in tuples {
        shared_reference_units = shared_reference_units
            .checked_add(units)
            .ok_or("shared reference units overflow")?;
        errors_a = errors_a.checked_add(a).ok_or("errors_a overflow")?;
        errors_b = errors_b.checked_add(b).ok_or("errors_b overflow")?;
        match a.cmp(&b) {
            std::cmp::Ordering::Less => a_better += 1,
            std::cmp::Ordering::Equal => tied += 1,
            std::cmp::Ordering::Greater => b_better += 1,
        }
    }
    let delta_errors = signed_delta(errors_a, errors_b)?;
    let (rate_a, rate_b, diff) = if shared_reference_units == 0 {
        (None, None, None)
    } else {
        let denom = shared_reference_units as f64;
        let ra = errors_a as f64 / denom;
        let rb = errors_b as f64 / denom;
        (Some(ra), Some(rb), Some(delta_errors as f64 / denom))
    };
    let paired_ci = bootstrap_paired_diff(tuples, DEFAULT_BOOTSTRAP_SAMPLES, seed);
    Ok(PairedMetricDiff {
        shared_reference_units,
        errors_a,
        errors_b,
        delta_errors,
        rate_a,
        rate_b,
        diff,
        paired_ci,
        a_better,
        tied,
        b_better,
    })
}

fn signed_delta(a: usize, b: usize) -> Result<isize, String> {
    let a = isize::try_from(a).map_err(|_| "error count exceeds isize")?;
    let b = isize::try_from(b).map_err(|_| "error count exceeds isize")?;
    b.checked_sub(a)
        .ok_or_else(|| "delta_errors overflow".into())
}

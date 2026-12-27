use std::collections::BTreeMap;

use serde::Serialize;

use crate::intervals::{
    BootstrapInterval, DEFAULT_BOOTSTRAP_SAMPLES, DEFAULT_BOOTSTRAP_SEED, MetricIntervals,
    RateIntervals, bootstrap_ratio, language_matches_expected, wilson_95,
};
use crate::metrics::{
    GRAPHEME_CER_ID, LOOSE_NORMALIZATION_ID, MAX_ALIGNMENT_CELLS, Metric, Metrics,
    NORMALIZATION_ID, Rule, SupplementaryMetrics, alignment_cells, normalize, rule,
};
use crate::records::{Language, Outcome, Validated};
use crate::selection::{CONFIGS, DATASET_REVISION, MANIFEST_SHA256, Partition, Selection, sha256};

#[derive(Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub scope: &'static str,
    pub scorer_version: &'static str,
    pub scorer_source_bundle_sha256: String,
    pub manifest_sha256: &'static str,
    pub dataset_revision: &'static str,
    pub partition: Partition,
    pub reference_artifact_sha256: String,
    pub candidate_artifact_sha256: String,
    pub declared_profile_sha256: String,
    pub declared_tuning_partition: Partition,
    pub normalization_id: &'static str,
    pub supplementary_rules: [&'static str; 2],
    pub bootstrap_seed: u64,
    pub bootstrap_samples: usize,
    pub interpretation: &'static str,
    pub limits: &'static str,
    pub total: Aggregate,
    pub by_language: BTreeMap<String, LanguageReport>,
    pub clips: Vec<ClipReport>,
}

#[derive(Default, Serialize)]
pub struct Counts {
    pub clips: usize,
    pub recognized: usize,
    pub recognized_empty: usize,
    pub abstained: usize,
    pub failed: usize,
    pub unsupported: usize,
    pub language_known: usize,
    pub language_expected_matches: usize,
    pub language_mixed: usize,
    pub language_unknown: usize,
    pub empty_reference: usize,
    pub empty_reference_with_insertions: usize,
    pub exact_normalized_matches_all_clips: usize,
    pub exact_normalized_matches_recognized: usize,
}

#[derive(Default, Serialize)]
pub struct SupplementaryAggregate {
    pub loose_v1: Metrics,
    pub loose_v1_intervals: MetricIntervals,
    pub grapheme_cer_v1: Metric,
    pub grapheme_cer_v1_ci: Option<BootstrapInterval>,
}

#[derive(Default, Serialize)]
pub struct Aggregate {
    pub counts: Counts,
    pub all_clips_missing_output_as_empty: Metrics,
    pub all_clips_intervals: MetricIntervals,
    pub recognized_only: Metrics,
    pub recognized_only_intervals: MetricIntervals,
    pub rate_intervals: RateIntervals,
    pub supplementary_all_clips: SupplementaryAggregate,
    pub supplementary_recognized_only: SupplementaryAggregate,
}

#[derive(Serialize)]
pub struct LanguageReport {
    pub normalization: Rule,
    pub scores: Aggregate,
}

#[derive(Serialize)]
pub struct ClipReport {
    pub clip_id: String,
    pub config: String,
    pub raw_reference: String,
    pub outcome: Outcome,
    pub normalized_reference: String,
    pub normalized_candidate: String,
    pub absent_output_scored_as_empty: bool,
    pub metrics: Metrics,
    pub supplementary: SupplementaryMetrics,
}

impl Aggregate {
    fn add(&mut self, clip: &ClipReport) {
        self.counts.clips += 1;
        self.all_clips_missing_output_as_empty.add(&clip.metrics);
        self.supplementary_all_clips
            .loose_v1
            .add(&clip.supplementary.loose_v1);
        self.supplementary_all_clips
            .grapheme_cer_v1
            .add(&clip.supplementary.grapheme_cer_v1);
        self.counts.exact_normalized_matches_all_clips += usize::from(clip.metrics.cer.errors == 0);
        if clip.normalized_reference.is_empty() {
            self.counts.empty_reference += 1;
            self.counts.empty_reference_with_insertions += usize::from(clip.metrics.cer.errors > 0);
        }
        match &clip.outcome {
            Outcome::Recognized { language, .. } => {
                self.counts.recognized += 1;
                self.counts.recognized_empty += usize::from(clip.normalized_candidate.is_empty());
                self.counts.exact_normalized_matches_recognized +=
                    usize::from(clip.metrics.cer.errors == 0);
                self.recognized_only.add(&clip.metrics);
                self.supplementary_recognized_only
                    .loose_v1
                    .add(&clip.supplementary.loose_v1);
                self.supplementary_recognized_only
                    .grapheme_cer_v1
                    .add(&clip.supplementary.grapheme_cer_v1);
                match language {
                    Language::Known { .. } => {
                        self.counts.language_known += 1;
                        self.counts.language_expected_matches +=
                            usize::from(language_matches_expected(&clip.config, language));
                    }
                    Language::Mixed { .. } => self.counts.language_mixed += 1,
                    Language::Unknown {} => self.counts.language_unknown += 1,
                }
            }
            Outcome::Abstained { .. } => self.counts.abstained += 1,
            Outcome::Failed { .. } => self.counts.failed += 1,
            Outcome::Unsupported { .. } => self.counts.unsupported += 1,
        }
    }

    fn finish_intervals(&mut self, clips: &[&ClipReport], seed: u64) {
        let recognized: Vec<&ClipReport> = clips
            .iter()
            .copied()
            .filter(|clip| matches!(clip.outcome, Outcome::Recognized { .. }))
            .collect();
        self.all_clips_intervals = metric_intervals(clips, seed);
        self.recognized_only_intervals = metric_intervals(&recognized, seed);
        self.supplementary_all_clips.loose_v1_intervals = loose_intervals(clips, seed);
        self.supplementary_all_clips.grapheme_cer_v1_ci = grapheme_ci(clips, seed);
        self.supplementary_recognized_only.loose_v1_intervals = loose_intervals(&recognized, seed);
        self.supplementary_recognized_only.grapheme_cer_v1_ci = grapheme_ci(&recognized, seed);
        self.rate_intervals = RateIntervals {
            recognized: wilson_95(self.counts.recognized, self.counts.clips),
            language_known: wilson_95(self.counts.language_known, self.counts.recognized),
            language_expected_match: wilson_95(
                self.counts.language_expected_matches,
                self.counts.recognized,
            ),
        };
    }
}

fn metric_intervals(clips: &[&ClipReport], seed: u64) -> MetricIntervals {
    let cer: Vec<(usize, usize)> = clips
        .iter()
        .map(|clip| (clip.metrics.cer.errors, clip.metrics.cer.reference_units))
        .collect();
    let wer: Vec<(usize, usize)> = clips
        .iter()
        .map(|clip| {
            (
                clip.metrics.whitespace_wer.errors,
                clip.metrics.whitespace_wer.reference_units,
            )
        })
        .collect();
    MetricIntervals {
        cer: bootstrap_ratio(&cer, DEFAULT_BOOTSTRAP_SAMPLES, seed),
        whitespace_wer: bootstrap_ratio(&wer, DEFAULT_BOOTSTRAP_SAMPLES, seed),
    }
}

fn loose_intervals(clips: &[&ClipReport], seed: u64) -> MetricIntervals {
    let cer: Vec<(usize, usize)> = clips
        .iter()
        .map(|clip| {
            (
                clip.supplementary.loose_v1.cer.errors,
                clip.supplementary.loose_v1.cer.reference_units,
            )
        })
        .collect();
    let wer: Vec<(usize, usize)> = clips
        .iter()
        .map(|clip| {
            (
                clip.supplementary.loose_v1.whitespace_wer.errors,
                clip.supplementary.loose_v1.whitespace_wer.reference_units,
            )
        })
        .collect();
    MetricIntervals {
        cer: bootstrap_ratio(&cer, DEFAULT_BOOTSTRAP_SAMPLES, seed),
        whitespace_wer: bootstrap_ratio(&wer, DEFAULT_BOOTSTRAP_SAMPLES, seed),
    }
}

fn grapheme_ci(clips: &[&ClipReport], seed: u64) -> Option<BootstrapInterval> {
    let pairs: Vec<(usize, usize)> = clips
        .iter()
        .map(|clip| {
            (
                clip.supplementary.grapheme_cer_v1.errors,
                clip.supplementary.grapheme_cer_v1.reference_units,
            )
        })
        .collect();
    bootstrap_ratio(&pairs, DEFAULT_BOOTSTRAP_SAMPLES, seed)
}

/// Validate or score bounded offline artifacts using the default recorded bootstrap seed.
///
/// # Errors
/// Rejects invalid identities, references, partitions, text bounds or evidence.
pub fn score(
    selection: &Selection,
    partition: Partition,
    validated: Validated,
    reference_digest: String,
    candidate_digest: String,
) -> Result<Report, String> {
    score_with_seed(
        selection,
        partition,
        validated,
        reference_digest,
        candidate_digest,
        DEFAULT_BOOTSTRAP_SEED,
    )
}

/// Validate or score bounded offline artifacts with an explicit recorded bootstrap seed.
///
/// # Errors
/// Rejects invalid identities, references, partitions, text bounds or evidence.
pub fn score_with_seed(
    selection: &Selection,
    partition: Partition,
    validated: Validated,
    reference_digest: String,
    candidate_digest: String,
    seed: u64,
) -> Result<Report, String> {
    let mut clips = prepare_clips(selection, &validated)?;
    let mut total = Aggregate::default();
    let mut by_language = BTreeMap::new();
    for config in CONFIGS {
        by_language.insert(
            config.to_owned(),
            LanguageReport {
                normalization: rule(config)?,
                scores: Aggregate::default(),
            },
        );
    }
    for clip in &mut clips {
        clip.metrics = Metrics::measured(&clip.normalized_reference, &clip.normalized_candidate);
        clip.supplementary = SupplementaryMetrics::measured(
            &clip.config,
            &clip.normalized_reference,
            &clip.normalized_candidate,
            &clip.raw_reference,
            clip.outcome.text().unwrap_or(""),
        )?;
        total.add(clip);
        by_language
            .get_mut(&clip.config)
            .ok_or("missing language aggregation rule")?
            .scores
            .add(clip);
    }
    let all_refs: Vec<&ClipReport> = clips.iter().collect();
    total.finish_intervals(&all_refs, seed);
    for (config, language) in &mut by_language {
        let lang_refs: Vec<&ClipReport> =
            clips.iter().filter(|clip| clip.config == *config).collect();
        language.scores.finish_intervals(&lang_refs, seed);
    }
    Ok(Report {
        schema_version: 1,
        scope: "offline scorer prototype; 4 calibration and 10 holdout clips per language are smoke screening, not qualification",
        scorer_version: env!("CARGO_PKG_VERSION"),
        scorer_source_bundle_sha256: source_bundle_digest(),
        manifest_sha256: MANIFEST_SHA256,
        dataset_revision: DATASET_REVISION,
        partition,
        reference_artifact_sha256: reference_digest,
        candidate_artifact_sha256: candidate_digest,
        declared_profile_sha256: validated.profile_sha256,
        declared_tuning_partition: Partition::Calibration,
        normalization_id: NORMALIZATION_ID,
        supplementary_rules: [LOOSE_NORMALIZATION_ID, GRAPHEME_CER_ID],
        bootstrap_seed: seed,
        bootstrap_samples: DEFAULT_BOOTSTRAP_SAMPLES,
        interpretation: "Rates are exact unreduced integer fractions (S+D+I)/reference units, can exceed 1, and are null for zero reference units even with insertions. Counts use per-clip alignment then micro sums. All-clips scores include absent outputs as empty strings; recognized-only scores are conditional and must be read with coverage/outcome counts. Mixed and unknown language labels do not exclude recognized text. Language labels are opaque provider assertions, not validated tags or measured language accuracy. Overall micro scores are descriptive, not a multilingual pass/fail criterion. Bootstrap 95 percent intervals resample clips with the recorded fixed seed; Wilson 95 percent intervals report binomial proportion uncertainty. Raw and normalized text in this report are evaluator-only. Partition checks do not prove worker isolation, prior model exposure, honest tuning declarations or profile contents.",
        limits: "2 MiB per input artifact; 8192 UTF-8 bytes, 1024 raw/normalized Unicode scalars and 512 normalized tokens per text; 32000000 alignment cells per run; 2 dynamic-programming rows; no network client, audio/model processing, process launch or file output. Mapped filesystems, reparse points and UNC input paths can cause operating-system network access; this is not network isolation.",
        total,
        by_language,
        clips,
    })
}

#[must_use]
pub fn source_bundle_digest() -> String {
    let files: [(&str, &[u8]); 27] = [
        ("Cargo.toml", include_bytes!("../Cargo.toml")),
        ("Cargo.lock", include_bytes!("../Cargo.lock")),
        ("build.rs", include_bytes!("../build.rs")),
        (
            "rust-toolchain.toml",
            include_bytes!("../rust-toolchain.toml"),
        ),
        ("src/main.rs", include_bytes!("main.rs")),
        ("src/lib.rs", include_bytes!("lib.rs")),
        ("src/intervals.rs", include_bytes!("intervals.rs")),
        ("src/metrics.rs", include_bytes!("metrics.rs")),
        ("src/paired.rs", include_bytes!("paired.rs")),
        ("src/quote_review.rs", include_bytes!("quote_review.rs")),
        (
            "src/quote_review/replay.rs",
            include_bytes!("quote_review/replay.rs"),
        ),
        (
            "src/quote_review/tests.rs",
            include_bytes!("quote_review/tests.rs"),
        ),
        (
            "quote-review.synthetic.json",
            include_bytes!("../quote-review.synthetic.json"),
        ),
        ("src/records.rs", include_bytes!("records.rs")),
        ("src/scoring.rs", include_bytes!("scoring.rs")),
        ("src/selection.rs", include_bytes!("selection.rs")),
        ("src/term_recall.rs", include_bytes!("term_recall.rs")),
        (
            "src/term_recall_tests.rs",
            include_bytes!("term_recall_tests.rs"),
        ),
        ("src/tests.rs", include_bytes!("tests.rs")),
        ("src/judge_records.rs", include_bytes!("judge_records.rs")),
        ("src/judge_scoring.rs", include_bytes!("judge_scoring.rs")),
        ("src/judge_tests.rs", include_bytes!("judge_tests.rs")),
        (
            "src/translation_metric.rs",
            include_bytes!("translation_metric.rs"),
        ),
        (
            "src/translation_records.rs",
            include_bytes!("translation_records.rs"),
        ),
        (
            "src/translation_scoring.rs",
            include_bytes!("translation_scoring.rs"),
        ),
        (
            "src/translation_tests.rs",
            include_bytes!("translation_tests.rs"),
        ),
        (
            "../language-corpus/fleurs-screening-manifest.json",
            include_bytes!("../../language-corpus/fleurs-screening-manifest.json"),
        ),
    ];
    let mut inventory = String::new();
    for (path, bytes) in files {
        inventory.push_str(path);
        inventory.push(':');
        inventory.push_str(&sha256(bytes));
        inventory.push('\n');
    }
    sha256(inventory.as_bytes())
}

fn prepare_clips(selection: &Selection, validated: &Validated) -> Result<Vec<ClipReport>, String> {
    let mut clips = Vec::new();
    let mut cells = 0_usize;
    for (id, reference) in &validated.references {
        let candidate = validated
            .candidates
            .get(id)
            .ok_or("missing validated candidate")?;
        let asset = selection.by_id.get(id).ok_or("missing validated asset")?;
        let normalized_reference = normalize(&reference.text)?;
        let normalized_candidate = normalize(candidate.outcome.text().unwrap_or(""))?;
        cells = cells
            .checked_add(alignment_cells(
                &normalized_reference,
                &normalized_candidate,
            ))
            .ok_or("alignment work budget overflow")?;
        if cells > MAX_ALIGNMENT_CELLS {
            return Err("run exceeds 32000000 alignment-cell budget; no partial report".into());
        }
        clips.push(ClipReport {
            clip_id: id.clone(),
            config: asset.config.clone(),
            raw_reference: reference.text.clone(),
            outcome: candidate.outcome.clone(),
            normalized_reference,
            normalized_candidate,
            absent_output_scored_as_empty: candidate.outcome.text().is_none(),
            metrics: Metrics::default(),
            supplementary: SupplementaryMetrics::default(),
        });
    }
    Ok(clips)
}

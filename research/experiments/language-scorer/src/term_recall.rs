//! Named-term recall and precision metrics porting `sigy-service::monitor::term_matches` (#87).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::intervals::{
    BootstrapInterval, DEFAULT_BOOTSTRAP_SAMPLES, WilsonInterval, bootstrap_paired_diff, wilson_95,
};
use crate::records::{Reference, Validated};
use crate::selection::{CONFIGS, DATASET_REVISION, MANIFEST_SHA256, Partition, Selection};

pub const MATCHER_ID: &str = "sigy-monitor-term-matches-v1";
const MAX_TERMS: usize = 512;
const MAX_TERM_BYTES: usize = 256;

/// Verbatim port of `sigy-service::monitor::term_matches`:
/// case-insensitive Unicode literal substring containment, with no NFC or whitespace folding.
#[must_use]
pub fn term_matches(term: &str, text: &str) -> bool {
    text.to_lowercase().contains(&term.to_lowercase())
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TermSet {
    pub schema_version: u32,
    pub manifest_sha256: String,
    pub partition: Partition,
    pub terms: Vec<TermEntry>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TermEntry {
    pub id: String,
    #[serde(default)]
    pub config: Option<String>,
    pub term: String,
    #[serde(default)]
    pub negative_control: bool,
}

impl TermEntry {
    fn reference_hit(&self, text: &str) -> Result<bool, String> {
        let hit = term_matches(&self.term, text);
        if hit && self.negative_control {
            return Err("negative control matches an in-scope reference".into());
        }
        Ok(hit)
    }
}

#[derive(Clone, Debug)]
pub struct ValidatedTerms {
    pub terms: Vec<TermEntry>,
}

/// Validate a bounded named-term evaluation set against the frozen screening manifest.
///
/// # Errors
/// Rejects schema mismatches, empty/oversized/duplicate IDs, empty or control-char terms, or unknown configs.
pub fn validate_terms(partition: Partition, term_set: TermSet) -> Result<ValidatedTerms, String> {
    if term_set.schema_version != 1 {
        return Err("unsupported term-set schema_version".into());
    }
    if term_set.manifest_sha256 != MANIFEST_SHA256 {
        return Err("term-set manifest_sha256 does not match frozen manifest".into());
    }
    if term_set.partition != partition {
        return Err("term-set partition does not match requested partition".into());
    }
    if term_set.terms.is_empty() || term_set.terms.len() > MAX_TERMS {
        return Err("term-set must contain between 1 and 512 terms".into());
    }
    let mut seen_ids = BTreeSet::new();
    let mut seen_literals = BTreeSet::new();
    for entry in &term_set.terms {
        if entry.id.trim().is_empty()
            || entry.id.len() > 128
            || entry.id.chars().any(char::is_control)
            || !seen_ids.insert(entry.id.as_str())
        {
            return Err("invalid or duplicate term entry id".into());
        }
        if entry.term.trim().is_empty()
            || entry.term.len() > MAX_TERM_BYTES
            || entry.term.chars().any(char::is_control)
        {
            return Err("invalid or oversized named term".into());
        }
        if let Some(config) = &entry.config
            && !CONFIGS.contains(&config.as_str())
        {
            return Err("term config does not match any frozen screening config".into());
        }
        for config in CONFIGS {
            if entry.config.as_deref().is_none_or(|cfg| cfg == config)
                && !seen_literals.insert((config, entry.term.to_lowercase()))
            {
                return Err("duplicate named term in overlapping language scopes".into());
            }
        }
    }
    Ok(ValidatedTerms {
        terms: term_set.terms,
    })
}

fn to_f64(value: usize) -> Result<f64, String> {
    u32::try_from(value)
        .map(f64::from)
        .map_err(|_| "count exceeds 32-bit exact range".into())
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct TermAggregate {
    pub evaluated_pairs: usize,
    pub negative_control_pairs: usize,
    pub negative_control_hits: usize,
    pub reference_hits: usize,
    pub candidate_hits: usize,
    pub true_positives: usize,
    pub false_negatives: usize,
    pub false_positives: usize,
    pub true_negatives: usize,
    pub terms_with_reference_hits: usize,
    pub macro_term_recall: Option<f64>,
    pub recall_ci: Option<WilsonInterval>,
    pub precision_ci: Option<WilsonInterval>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PerTermReport {
    pub id: String,
    pub config: Option<String>,
    pub term: String,
    pub aggregate: TermAggregate,
}

#[derive(Clone, Debug, Serialize)]
pub struct TermRecallReport {
    pub schema_version: u32,
    pub scope: &'static str,
    pub scorer_version: &'static str,
    pub scorer_source_bundle_sha256: String,
    pub manifest_sha256: &'static str,
    pub dataset_revision: &'static str,
    pub partition: Partition,
    pub matcher_id: &'static str,
    pub reference_artifact_sha256: String,
    pub candidate_artifact_sha256: String,
    pub terms_artifact_sha256: String,
    pub declared_profile_sha256: String,
    pub total: TermAggregate,
    pub by_language: BTreeMap<String, TermAggregate>,
    pub by_term: Vec<PerTermReport>,
}

pub struct TermScoreDigests {
    pub references: String,
    pub candidates: String,
    pub terms: String,
}

/// Evaluate literal named-term recall and precision across validated clips.
///
/// # Errors
/// Rejects contaminated controls, missing inputs or counts outside exact 32-bit bounds.
pub fn score_terms(
    selection: &Selection,
    partition: Partition,
    validated: &Validated,
    terms: &ValidatedTerms,
    digests: TermScoreDigests,
) -> Result<TermRecallReport, String> {
    let mut total_acc = CountsAcc::default();
    let mut by_lang_acc: BTreeMap<String, CountsAcc> = CONFIGS
        .iter()
        .map(|cfg| ((*cfg).to_owned(), CountsAcc::default()))
        .collect();
    let mut by_term = Vec::with_capacity(terms.terms.len());
    let mut term_recalls = Vec::new();
    let mut language_recalls: BTreeMap<&str, Vec<f64>> = BTreeMap::new();

    for entry in &terms.terms {
        let mut term_acc = CountsAcc::default();
        let mut term_by_language: BTreeMap<&str, CountsAcc> = BTreeMap::new();
        for (clip_id, reference) in &validated.references {
            let asset = selection.by_id.get(clip_id).ok_or("missing clip asset")?;
            if let Some(cfg) = &entry.config
                && asset.config != *cfg
            {
                continue;
            }
            let candidate = validated
                .candidates
                .get(clip_id)
                .ok_or("missing validated candidate")?;
            let ref_hit = entry.reference_hit(&reference.text)?;
            let cand_hit = candidate
                .outcome
                .text()
                .is_some_and(|text| term_matches(&entry.term, text));
            term_acc.observe(entry, ref_hit, cand_hit);
            total_acc.observe(entry, ref_hit, cand_hit);
            if let Some(lang_acc) = by_lang_acc.get_mut(&asset.config) {
                lang_acc.observe(entry, ref_hit, cand_hit);
            }
            term_by_language
                .entry(&asset.config)
                .or_default()
                .observe(entry, ref_hit, cand_hit);
        }
        for (config, single) in term_by_language {
            if single.ref_hits() > 0 {
                language_recalls
                    .entry(config)
                    .or_default()
                    .push(to_f64(single.tp)? / to_f64(single.ref_hits())?);
            }
        }
        let mut agg = term_acc.finish()?;
        if agg.reference_hits > 0 {
            let recall = to_f64(agg.true_positives)? / to_f64(agg.reference_hits)?;
            term_recalls.push(recall);
            agg.terms_with_reference_hits = 1;
            agg.macro_term_recall = Some(recall);
        }
        by_term.push(PerTermReport {
            id: entry.id.clone(),
            config: entry.config.clone(),
            term: entry.term.clone(),
            aggregate: agg,
        });
    }

    let mut total = total_acc.finish()?;
    total.terms_with_reference_hits = term_recalls.len();
    total.macro_term_recall = mean_opt(&term_recalls)?;

    let mut by_language = BTreeMap::new();
    for (config, acc) in by_lang_acc {
        let lang_recalls = language_recalls.remove(config.as_str()).unwrap_or_default();
        let mut lang_agg = acc.finish()?;
        lang_agg.terms_with_reference_hits = lang_recalls.len();
        lang_agg.macro_term_recall = mean_opt(&lang_recalls)?;
        by_language.insert(config, lang_agg);
    }

    Ok(TermRecallReport {
        schema_version: 1,
        scope: "offline literal named-term recall under monitor::term_matches; does not measure semantic paraphrase matching",
        scorer_version: env!("CARGO_PKG_VERSION"),
        scorer_source_bundle_sha256: crate::scoring::source_bundle_digest(),
        manifest_sha256: MANIFEST_SHA256,
        dataset_revision: DATASET_REVISION,
        partition,
        matcher_id: MATCHER_ID,
        reference_artifact_sha256: digests.references,
        candidate_artifact_sha256: digests.candidates,
        terms_artifact_sha256: digests.terms,
        declared_profile_sha256: validated.profile_sha256.clone(),
        total,
        by_language,
        by_term,
    })
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct PairedTermSummary {
    pub evaluated_pairs: usize,
    pub evaluated_clips: usize,
    pub clips_with_reference_hits: usize,
    pub negative_control_pairs: usize,
    pub negative_control_hits_a: usize,
    pub negative_control_hits_b: usize,
    pub reference_hits: usize,
    pub true_positives_a: usize,
    pub true_positives_b: usize,
    pub false_positives_a: usize,
    pub false_positives_b: usize,
    pub recall_a: Option<f64>,
    pub recall_b: Option<f64>,
    pub recall_delta: Option<f64>,
    pub paired_recall_ci: Option<BootstrapInterval>,
    pub a_only_hits: usize,
    pub b_only_hits: usize,
    pub both_hit: usize,
    pub both_missed: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct TermCompareReport {
    pub schema_version: u32,
    pub scope: &'static str,
    pub scorer_version: &'static str,
    pub scorer_source_bundle_sha256: String,
    pub manifest_sha256: &'static str,
    pub dataset_revision: &'static str,
    pub partition: Partition,
    pub matcher_id: &'static str,
    pub sign_convention: &'static str,
    pub bootstrap_seed: u64,
    pub bootstrap_samples: usize,
    pub reference_artifact_sha256: String,
    pub candidate_a_artifact_sha256: String,
    pub candidate_b_artifact_sha256: String,
    pub terms_artifact_sha256: String,
    pub total: PairedTermSummary,
    pub by_language: BTreeMap<String, PairedTermSummary>,
}

pub struct TermCompareDigests {
    pub references: String,
    pub first_candidate: String,
    pub second_candidate: String,
    pub terms: String,
}

/// Compare two validated ASR candidate outputs on identical clip sets for named-term recall.
///
/// # Errors
/// Rejects contaminated controls or mismatched clip sets and reference texts.
pub fn compare_terms(
    selection: &Selection,
    partition: Partition,
    first: &Validated,
    second: &Validated,
    terms: &ValidatedTerms,
    digests: TermCompareDigests,
    seed: u64,
) -> Result<TermCompareReport, String> {
    verify_paired_inputs(first, second)?;
    let total = paired_subset_summary(selection, first, second, terms, None, seed)?;
    let mut by_language = BTreeMap::new();
    for config in CONFIGS {
        by_language.insert(
            (*config).to_owned(),
            paired_subset_summary(selection, first, second, terms, Some(config), seed)?,
        );
    }
    Ok(TermCompareReport {
        schema_version: 1,
        scope: "paired literal named-term recall comparison; smoke screening is not qualification",
        scorer_version: env!("CARGO_PKG_VERSION"),
        scorer_source_bundle_sha256: crate::scoring::source_bundle_digest(),
        manifest_sha256: MANIFEST_SHA256,
        dataset_revision: DATASET_REVISION,
        partition,
        matcher_id: MATCHER_ID,
        sign_convention: "delta = recall_b - recall_a; positive values indicate higher term recall for candidate B",
        bootstrap_seed: seed,
        bootstrap_samples: DEFAULT_BOOTSTRAP_SAMPLES,
        reference_artifact_sha256: digests.references,
        candidate_a_artifact_sha256: digests.first_candidate,
        candidate_b_artifact_sha256: digests.second_candidate,
        terms_artifact_sha256: digests.terms,
        total,
        by_language,
    })
}

fn verify_paired_inputs(first: &Validated, second: &Validated) -> Result<(), String> {
    if !first.references.keys().eq(second.references.keys())
        || !first.candidates.keys().eq(second.candidates.keys())
        || !first.references.keys().eq(first.candidates.keys())
    {
        return Err("paired comparison requires identical clip sets for both candidates".into());
    }
    for (id, ref_a) in &first.references {
        let ref_b = second
            .references
            .get(id)
            .ok_or("missing reference for candidate B")?;
        if ref_a.text != ref_b.text {
            return Err("paired comparison references disagree".into());
        }
    }
    Ok(())
}

fn paired_clip_pair_fn(
    entry: &TermEntry,
    reference: &Reference,
    first: &Validated,
    second: &Validated,
    clip_id: &str,
) -> Result<(bool, bool, bool), String> {
    let cand_a = first.candidates.get(clip_id).ok_or("missing candidate A")?;
    let cand_b = second
        .candidates
        .get(clip_id)
        .ok_or("missing candidate B")?;
    let ref_hit = entry.reference_hit(&reference.text)?;
    let a_hit = cand_a
        .outcome
        .text()
        .is_some_and(|text| term_matches(&entry.term, text));
    let b_hit = cand_b
        .outcome
        .text()
        .is_some_and(|text| term_matches(&entry.term, text));
    Ok((ref_hit, a_hit, b_hit))
}

fn paired_subset_summary(
    selection: &Selection,
    first: &Validated,
    second: &Validated,
    terms: &ValidatedTerms,
    config_filter: Option<&str>,
    seed: u64,
) -> Result<PairedTermSummary, String> {
    let mut report = PairedTermSummary::default();
    let mut clip_fn_triples = Vec::new();

    for (clip_id, reference) in &first.references {
        let asset = selection.by_id.get(clip_id).ok_or("missing clip asset")?;
        if config_filter.is_some_and(|cfg| asset.config != cfg) {
            continue;
        }
        let mut clip_fn_a = 0_usize;
        let mut clip_fn_b = 0_usize;
        let mut clip_ref = 0_usize;
        let before = report.evaluated_pairs;
        for entry in &terms.terms {
            if let Some(cfg) = &entry.config
                && asset.config != *cfg
            {
                continue;
            }
            let (ref_hit, a_hit, b_hit) =
                paired_clip_pair_fn(entry, reference, first, second, clip_id)?;
            report.evaluated_pairs += 1;
            if ref_hit {
                report.reference_hits += 1;
                clip_ref += 1;
                report.true_positives_a += usize::from(a_hit);
                report.true_positives_b += usize::from(b_hit);
                clip_fn_a += usize::from(!a_hit);
                clip_fn_b += usize::from(!b_hit);
                match (a_hit, b_hit) {
                    (true, true) => report.both_hit += 1,
                    (true, false) => report.a_only_hits += 1,
                    (false, true) => report.b_only_hits += 1,
                    (false, false) => report.both_missed += 1,
                }
            } else {
                report.false_positives_a += usize::from(a_hit);
                report.false_positives_b += usize::from(b_hit);
                if entry.negative_control {
                    report.negative_control_pairs += 1;
                    report.negative_control_hits_a += usize::from(a_hit);
                    report.negative_control_hits_b += usize::from(b_hit);
                }
            }
        }
        if report.evaluated_pairs > before {
            clip_fn_triples.push((clip_fn_a, clip_fn_b, clip_ref));
        }
    }

    report.evaluated_clips = clip_fn_triples.len();
    report.clips_with_reference_hits = clip_fn_triples.iter().filter(|t| t.2 > 0).count();
    if report.reference_hits > 0 {
        let denominator = to_f64(report.reference_hits)?;
        let a = to_f64(report.true_positives_a)? / denominator;
        let b = to_f64(report.true_positives_b)? / denominator;
        report.recall_a = Some(a);
        report.recall_b = Some(b);
        report.recall_delta = Some(b - a);
    }
    report.paired_recall_ci =
        bootstrap_paired_diff(&clip_fn_triples, DEFAULT_BOOTSTRAP_SAMPLES, seed).map(|ci| {
            BootstrapInterval {
                lower: -ci.upper,
                upper: -ci.lower,
                confidence_level: ci.confidence_level,
                samples: ci.samples,
                seed: ci.seed,
            }
        });

    Ok(report)
}

#[derive(Default)]
struct CountsAcc {
    pairs: usize,
    negative_control_pairs: usize,
    negative_control_hits: usize,
    tp: usize,
    fn_count: usize,
    fp: usize,
    tn: usize,
}

impl CountsAcc {
    fn observe(&mut self, entry: &TermEntry, ref_hit: bool, cand_hit: bool) {
        self.pairs += 1;
        if entry.negative_control {
            self.negative_control_pairs += 1;
            self.negative_control_hits += usize::from(cand_hit);
        }
        match (ref_hit, cand_hit) {
            (true, true) => self.tp += 1,
            (true, false) => self.fn_count += 1,
            (false, true) => self.fp += 1,
            (false, false) => self.tn += 1,
        }
    }

    const fn ref_hits(&self) -> usize {
        self.tp + self.fn_count
    }

    fn finish(self) -> Result<TermAggregate, String> {
        let reference_hits = self.tp + self.fn_count;
        let candidate_hits = self.tp + self.fp;
        // Verify u32 bounds eagerly for exact metric conversion.
        let _ = to_f64(reference_hits.max(candidate_hits))?;
        Ok(TermAggregate {
            evaluated_pairs: self.pairs,
            negative_control_pairs: self.negative_control_pairs,
            negative_control_hits: self.negative_control_hits,
            reference_hits,
            candidate_hits,
            true_positives: self.tp,
            false_negatives: self.fn_count,
            false_positives: self.fp,
            true_negatives: self.tn,
            terms_with_reference_hits: 0,
            macro_term_recall: None,
            recall_ci: wilson_95(self.tp, reference_hits),
            precision_ci: wilson_95(self.tp, candidate_hits),
        })
    }
}

fn mean_opt(values: &[f64]) -> Result<Option<f64>, String> {
    if values.is_empty() {
        return Ok(None);
    }
    let denom = to_f64(values.len())?;
    Ok(Some(values.iter().sum::<f64>() / denom))
}

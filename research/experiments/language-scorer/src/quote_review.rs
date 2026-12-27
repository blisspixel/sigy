//! Offline quote replay accounting. This scores frozen annotations and
//! paired-window decisions, never speech, models, or the wording itself.
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::selection::{Partition, is_sha256, sha256};

mod replay;
use replay::Order;
#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Study {
    schema_version: u8,
    profile_sha256: String,
    listeners: [String; 2],
    seed: u64,
    budget_per_mille: u16,
    padding_ms: u32,
    shift_ms: u32,
    recordings: Vec<Recording>,
}

#[derive(Clone, Copy, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
enum Material {
    Speech,
    Synthetic,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recording {
    audio_sha256: String,
    language: String,
    partition: Partition,
    material: Material,
    duration_ms: u32,
    gaps: Vec<Span>,
    labels: Vec<Label>,
    quotes: Vec<Quote>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
struct Span(u32, u32);

impl Span {
    fn valid(self, duration: u32) -> bool {
        self.0 < self.1 && self.1 <= duration
    }
    fn overlaps(self, other: Self) -> bool {
        self.0 < other.1 && other.0 < self.1
    }
    fn len(self) -> u64 {
        u64::from(self.1 - self.0)
    }
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Rating {
    Supported,
    Unsupported,
    Uncertain,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Label {
    span: Span,
    ratings: [Rating; 2],
}

#[derive(Clone, Copy, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
enum Signal {
    Changed,
    Ambiguous,
    Stable,
    OutsideOnly,
    Incomplete,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Quote {
    span: Span,
    signal: Signal,
    extra_inference_ms: u32,
}

fn token(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

impl Recording {
    fn playable(&self, span: Span) -> bool {
        span.valid(self.duration_ms) && !self.gaps.iter().any(|gap| gap.overlaps(span))
    }

    fn validate(&self, study: &Study) -> Result<(), String> {
        if !is_sha256(&self.audio_sha256)
            || !token(&self.language)
            || !(1..=86_400_000).contains(&self.duration_ms)
            || self.gaps.len() > 256
            || self.labels.len() > 256
            || self.quotes.len() > 256
        {
            return Err("invalid audio identity, language, duration or row limit".into());
        }
        if self.gaps.iter().any(|gap| !gap.valid(self.duration_ms))
            || self.gaps.windows(2).any(|pair| pair[0].1 > pair[1].0)
            || self.playable_ms() == 0
        {
            return Err("invalid, unordered or overlapping gaps, or no playable audio".into());
        }
        let mut seen = BTreeSet::new();
        for label in &self.labels {
            if !self.playable(label.span) || !seen.insert(label.span) {
                return Err("duplicate or unplayable listener span".into());
            }
        }
        seen.clear();
        for quote in &self.quotes {
            let Span(start, end) = quote.span;
            if !self.playable(quote.span) || !seen.insert(quote.span) {
                return Err("duplicate or unplayable quote span".into());
            }
            // With shift <= padding the two context windows overlap. Their
            // union must be available, including both outside margins.
            let complete = start.checked_sub(study.padding_ms).is_some_and(|left| {
                self.playable(Span(left, end + study.padding_ms + study.shift_ms))
            });
            if complete == (quote.signal == Signal::Incomplete) {
                return Err("paired-window availability contradicts recorded signal".into());
            }
        }
        Ok(())
    }

    fn playable_ms(&self) -> u64 {
        u64::from(self.duration_ms) - self.gaps.iter().map(|s| s.len()).sum::<u64>()
    }
}

#[derive(Serialize)]
pub(super) struct Report {
    schema_version: u8,
    scorer_source_bundle_sha256: String,
    study_sha256: String,
    profile_sha256: String,
    seed: u64,
    budget_per_mille: u16,
    excluded_calibration: usize,
    groups: Vec<Group>,
}

#[derive(Serialize)]
struct Group {
    language: String,
    material: Material,
    recordings: usize,
    full_review_ms: u64,
    budget_ms: u64,
    extra_inference_ms: u64,
    signals: BTreeMap<Signal, usize>,
    chronological: replay::Metrics,
    ranked: replay::Metrics,
    random: replay::Metrics,
    matched_recall: BTreeMap<&'static str, Comparison>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Comparison {
    NoTargets,
    Unreachable,
    BelowTenfold,
    NoRandomAdvantage,
    TenfoldAndFaster,
}

fn compare(full: u64, ranked: &replay::Score, random: &replay::Score) -> Comparison {
    match (ranked.all_spans_at_ms, random.all_spans_at_ms) {
        _ if ranked.spans.total == 0 => Comparison::NoTargets,
        (Some(cost), Some(_)) if cost > full / 10 => Comparison::BelowTenfold,
        (Some(cost), Some(control)) if cost >= control => Comparison::NoRandomAdvantage,
        (Some(_), Some(_)) => Comparison::TenfoldAndFaster,
        _ => Comparison::Unreachable,
    }
}

pub(super) fn score(bytes: &[u8]) -> Result<Report, String> {
    let study: Study = serde_json::from_slice(bytes).map_err(|_| "invalid quote study JSON")?;
    if study.schema_version != 1
        || !is_sha256(&study.profile_sha256)
        || study.listeners[0] == study.listeners[1]
        || !study.listeners.iter().all(|s| token(s))
        || study.recordings.len() > 128
        || !(1..=1000).contains(&study.budget_per_mille)
        || !(1..=60_000).contains(&study.padding_ms)
        || !(1..=study.padding_ms).contains(&study.shift_ms)
    {
        return Err("invalid study version, identity, listeners, count, budget or context".into());
    }
    let mut seen = BTreeSet::new();
    let mut groups = BTreeMap::new();
    let mut excluded_calibration = 0;
    for r in &study.recordings {
        r.validate(&study)?;
        if !seen.insert(&r.audio_sha256) {
            return Err("recording repeated within or across splits".into());
        }
        if r.partition == Partition::Calibration {
            excluded_calibration += 1;
            continue;
        }
        groups
            .entry((r.language.clone(), r.material))
            .or_insert_with(Vec::new)
            .push(r);
    }
    if groups.is_empty() {
        return Err("no held-out recordings".into());
    }
    let groups = groups
        .into_iter()
        .map(|((language, material), mut recordings)| {
            recordings.sort_by_key(|r| &r.audio_sha256);
            let full_review_ms = recordings.iter().map(|r| r.playable_ms()).sum::<u64>();
            let budget_ms = full_review_ms * u64::from(study.budget_per_mille) / 1000;
            let mut signals = BTreeMap::new();
            let mut extra_inference_ms = 0;
            for q in recordings.iter().flat_map(|r| &r.quotes) {
                *signals.entry(q.signal).or_default() += 1;
                extra_inference_ms += u64::from(q.extra_inference_ms);
            }
            let ranked = replay::measure(&recordings, budget_ms, study.seed, Order::Ranked);
            let random = replay::measure(&recordings, budget_ms, study.seed, Order::Random);
            let matched_recall = BTreeMap::from([
                (
                    "listener_a",
                    compare(full_review_ms, &ranked.listener_a, &random.listener_a),
                ),
                (
                    "listener_b",
                    compare(full_review_ms, &ranked.listener_b, &random.listener_b),
                ),
                (
                    "consensus",
                    compare(full_review_ms, &ranked.consensus, &random.consensus),
                ),
            ]);
            Group {
                language,
                material,
                recordings: recordings.len(),
                full_review_ms,
                budget_ms,
                extra_inference_ms,
                signals,
                chronological: replay::measure(
                    &recordings,
                    budget_ms,
                    study.seed,
                    Order::Chronological,
                ),
                ranked,
                random,
                matched_recall,
            }
        })
        .collect();
    Ok(Report {
        schema_version: 1,
        scorer_source_bundle_sha256: crate::scoring::source_bundle_digest(),
        study_sha256: sha256(bytes),
        profile_sha256: study.profile_sha256,
        seed: study.seed,
        budget_per_mille: study.budget_per_mille,
        excluded_calibration,
        groups,
    })
}

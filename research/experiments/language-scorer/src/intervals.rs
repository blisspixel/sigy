use serde::Serialize;

use crate::records::Language;
use crate::translation_metric::Statistics;

/// Fixed default seed recorded on every bootstrap interval receipt.
pub const DEFAULT_BOOTSTRAP_SEED: u64 = 0x5169_5343_4f52_4552;
/// Fixed default bootstrap resample count for 95 percent percentile intervals.
pub const DEFAULT_BOOTSTRAP_SAMPLES: usize = 10_000;
/// Nominal two-sided confidence level for reported intervals.
pub const CONFIDENCE_LEVEL_95: f64 = 0.95;
/// Two-sided 95 percent standard normal quantile (`Phi^-1(0.975)`).
const Z_95: f64 = 1.959_963_984_540_054;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BootstrapInterval {
    pub lower: f64,
    pub upper: f64,
    pub confidence_level: f64,
    pub samples: usize,
    pub seed: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WilsonInterval {
    pub successes: usize,
    pub trials: usize,
    pub rate: f64,
    pub lower: f64,
    pub upper: f64,
    pub confidence_level: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct MetricIntervals {
    pub cer: Option<BootstrapInterval>,
    pub whitespace_wer: Option<BootstrapInterval>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct RateIntervals {
    pub recognized: Option<WilsonInterval>,
    pub language_known: Option<WilsonInterval>,
    pub language_expected_match: Option<WilsonInterval>,
}

/// Deterministic `SplitMix64` generator for seeded clip-level bootstrap resampling.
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
        debug_assert!(bound > 0);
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

/// Closed-form two-sided 95 percent Wilson score interval for a binomial proportion.
///
/// Returns `None` when `trials == 0` or `successes > trials`.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn wilson_95(successes: usize, trials: usize) -> Option<WilsonInterval> {
    if trials == 0 || successes > trials {
        return None;
    }
    let k = successes as f64;
    let n = trials as f64;
    let p = k / n;
    let z2 = Z_95 * Z_95;
    let denom = 1.0 + z2 / n;
    let center = (p + z2 / (2.0 * n)) / denom;
    let margin = (Z_95 / denom) * ((p * (1.0 - p)) / n + z2 / (4.0 * n * n)).sqrt();
    Some(WilsonInterval {
        successes,
        trials,
        rate: p,
        lower: (center - margin).clamp(0.0, 1.0),
        upper: (center + margin).clamp(0.0, 1.0),
        confidence_level: CONFIDENCE_LEVEL_95,
    })
}

/// Clip-level bootstrap 95 percent percentile interval for micro-averaged error rates.
///
/// Each element of `pairs` is `(errors, reference_units)` for one clip.
/// Returns `None` if `pairs` is empty, `samples == 0`, or total reference units are zero.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn bootstrap_ratio(
    pairs: &[(usize, usize)],
    samples: usize,
    seed: u64,
) -> Option<BootstrapInterval> {
    if pairs.is_empty() || samples == 0 {
        return None;
    }
    let total_ref: usize = pairs.iter().map(|&(_, r)| r).sum();
    if total_ref == 0 {
        return None;
    }
    let mut rng = SplitMix64::new(seed);
    let mut values = Vec::with_capacity(samples);
    let count = pairs.len();
    for _ in 0..samples {
        let mut errors = 0_usize;
        let mut units = 0_usize;
        for _ in 0..count {
            let (clip_errors, clip_units) = pairs[rng.next_index(count)];
            errors = errors.saturating_add(clip_errors);
            units = units.saturating_add(clip_units);
        }
        if units > 0 {
            values.push(errors as f64 / units as f64);
        }
    }
    percentile_interval(&mut values, samples, seed)
}

/// Paired clip-level bootstrap 95 percent interval for `(errors_b - errors_a) / shared_ref_units`.
///
/// Negative values mean candidate B had lower error than candidate A.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn bootstrap_paired_diff(
    pairs: &[(usize, usize, usize)],
    samples: usize,
    seed: u64,
) -> Option<BootstrapInterval> {
    if pairs.is_empty() || samples == 0 {
        return None;
    }
    let total_ref: usize = pairs.iter().map(|&(_, _, r)| r).sum();
    if total_ref == 0 {
        return None;
    }
    let mut rng = SplitMix64::new(seed);
    let mut values = Vec::with_capacity(samples);
    let count = pairs.len();
    for _ in 0..samples {
        let mut errors_a = 0_usize;
        let mut errors_b = 0_usize;
        let mut units = 0_usize;
        for _ in 0..count {
            let (clip_a, clip_b, clip_units) = pairs[rng.next_index(count)];
            errors_a = errors_a.saturating_add(clip_a);
            errors_b = errors_b.saturating_add(clip_b);
            units = units.saturating_add(clip_units);
        }
        if units > 0 {
            let delta = errors_b as f64 - errors_a as f64;
            values.push(delta / units as f64);
        }
    }
    percentile_interval(&mut values, samples, seed)
}

/// Clip-level bootstrap 95 percent interval for corpus-level chrF++.
#[must_use]
pub fn bootstrap_chrfpp(
    clips: &[Statistics],
    samples: usize,
    seed: u64,
) -> Option<BootstrapInterval> {
    if clips.is_empty() || samples == 0 {
        return None;
    }
    let mut rng = SplitMix64::new(seed);
    let mut values = Vec::with_capacity(samples);
    let count = clips.len();
    for _ in 0..samples {
        let mut aggregate = Statistics::default();
        for _ in 0..count {
            aggregate.add(&clips[rng.next_index(count)]);
        }
        values.push(aggregate.score());
    }
    percentile_interval(&mut values, samples, seed)
}

fn percentile_interval(values: &mut [f64], samples: usize, seed: u64) -> Option<BootstrapInterval> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    Some(BootstrapInterval {
        lower: quantile(values, 0.025),
        upper: quantile(values, 0.975),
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
    let position = p * (sorted.len() - 1) as f64;
    let lower_index = position.floor() as usize;
    let upper_index = position.ceil() as usize;
    let weight = position - lower_index as f64;
    sorted[lower_index] * (1.0 - weight) + sorted[upper_index] * weight
}

/// Primary ISO 639-1 code expected for each frozen FLEURS screening config.
#[must_use]
pub fn expected_primary_language(config: &str) -> Option<&'static str> {
    match config {
        "ar_eg" => Some("ar"),
        "cmn_hans_cn" => Some("zh"),
        "en_us" => Some("en"),
        "es_419" => Some("es"),
        "fr_fr" => Some("fr"),
        "hi_in" => Some("hi"),
        "pt_br" => Some("pt"),
        "sw_ke" => Some("sw"),
        _ => None,
    }
}

/// Whether a provider's declared `Known` language label matches the config's primary code.
///
/// Accepts exact primary tags (such as `zh`, `ar`, `fr`) or subtag-qualified forms
/// (such as `zh-CN`, `fr_FR`, `cmn`). Unknown and mixed labels do not match.
#[must_use]
pub fn language_matches_expected(config: &str, language: &Language) -> bool {
    let Some(expected) = expected_primary_language(config) else {
        return false;
    };
    let Language::Known { label } = language else {
        return false;
    };
    let primary = label
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if primary == expected {
        return true;
    }
    expected == "zh" && primary == "cmn"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wilson_matches_published_calibration_32_lid_intervals() {
        let turbo = wilson_95(30, 31).unwrap_or_else(|| panic!("turbo interval"));
        assert!(
            (turbo.lower - 0.838).abs() < 0.001,
            "turbo lower {}",
            turbo.lower
        );
        assert!(
            (turbo.upper - 0.994).abs() < 0.001,
            "turbo upper {}",
            turbo.upper
        );
        let small = wilson_95(31, 31).unwrap_or_else(|| panic!("small interval"));
        assert!(
            (small.lower - 0.890).abs() < 0.001,
            "small lower {}",
            small.lower
        );
        assert!(
            (small.upper - 1.000).abs() < 1e-12,
            "small upper {}",
            small.upper
        );
        assert!(wilson_95(0, 0).is_none());
        assert!(wilson_95(2, 1).is_none());
    }

    #[test]
    fn bootstrap_is_deterministic_and_exact_on_single_or_identical_clips() {
        let single = bootstrap_ratio(&[(3, 10)], 1_000, DEFAULT_BOOTSTRAP_SEED)
            .unwrap_or_else(|| panic!("single"));
        assert!((single.lower - 0.3).abs() < 1e-12);
        assert!((single.upper - 0.3).abs() < 1e-12);
        assert_eq!(single.seed, DEFAULT_BOOTSTRAP_SEED);
        assert_eq!(single.samples, 1_000);

        let identical = bootstrap_ratio(&[(2, 8), (2, 8), (2, 8), (2, 8)], 2_000, 42)
            .unwrap_or_else(|| panic!("identical"));
        assert!((identical.lower - 0.25).abs() < 1e-12);
        assert!((identical.upper - 0.25).abs() < 1e-12);

        let varied = &[(0, 10), (5, 10), (1, 10), (4, 10)];
        let first = bootstrap_ratio(varied, 2_000, 99).unwrap_or_else(|| panic!("first"));
        let second = bootstrap_ratio(varied, 2_000, 99).unwrap_or_else(|| panic!("second"));
        assert_eq!(first, second);
        assert!(first.lower < 0.25 && first.upper > 0.25);

        assert!(bootstrap_ratio(&[], 1_000, 1).is_none());
        assert!(bootstrap_ratio(&[(2, 0)], 1_000, 1).is_none());
    }

    #[test]
    fn paired_bootstrap_detects_constant_offset_despite_clip_variance() {
        // Candidate A has wildly varying clip errors (0, 10, 2, 8), while B is always
        // exactly 1 error better on every clip of 10 units -> paired diff is exact -0.10.
        let pairs = &[(1, 0, 10), (10, 9, 10), (2, 1, 10), (8, 7, 10)];
        let interval = bootstrap_paired_diff(pairs, 2_000, 7).unwrap_or_else(|| panic!("paired"));
        assert!((interval.lower - (-0.1)).abs() < 1e-12);
        assert!((interval.upper - (-0.1)).abs() < 1e-12);
    }
}

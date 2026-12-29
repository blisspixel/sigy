//! Deterministic offline go/no-go evaluators for issue #86 Lever 1 (per-job model load)
//! and Lever 2 (small X-to-English NMT profile class).
//!
//! Enforces the decision rules stated in issue #86:
//! - Lever 1: Go requires real-host benchmark evidence, zero unexplained byte-for-byte output
//!   diffs vs per-cue baseline, single model load per job (`spawn_count == 1`), zero leaked
//!   process groups, zero cross-cue bleed, zero listening TCP ports, unchanged worker sandbox,
//!   and at least 1.5x lower wall time per cue.
//! - Lever 2: Go per X-to-English pair requires real-host benchmark evidence, `target == "en"`,
//!   NMT chrF++ not below the LLM baseline's lower 95% confidence interval bound, at least 5x
//!   cue throughput over the LLM baseline, and explicit owner acceptance of a second engine
//!   under INTENT.md. Quality-estimator diagnostics never influence pass/fail verdicts.

use serde::{Deserialize, Serialize};

use super::nmt::NmtQualityDiagnostic;
use crate::{Error, Result, translation::DEFAULT_TARGET};

pub const LEVER1_MIN_SPEEDUP: f64 = 1.5;
pub const LEVER2_MIN_THROUGHPUT_SPEEDUP: f64 = 5.0;
pub const MIN_QUALIFICATION_ITEMS_PER_LANGUAGE: usize = 10;

/// Origin of measured benchmark inputs. Synthetic fixtures can verify logic but never produce `Go`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceOrigin {
    RealHostBenchmark,
    SyntheticFixture,
}

/// One cue observation paired between per-cue and per-job runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedCueObservation {
    pub ordinal: u32,
    pub language: String,
    pub per_cue_state: String,
    pub per_cue_text: Option<String>,
    pub per_cue_wall_ms: u64,
    pub per_job_state: String,
    pub per_job_text: Option<String>,
    pub per_job_wall_ms: u64,
}

/// Byte-for-byte output difference found between per-cue and per-job runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CueOutputDiff {
    pub ordinal: u32,
    pub language: String,
    pub per_cue_state: String,
    pub per_cue_text: Option<String>,
    pub per_job_state: String,
    pub per_job_text: Option<String>,
}

/// Inputs to the Lever 1 per-cue vs per-job evaluator.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lever1BenchmarkInput {
    pub origin: EvidenceOrigin,
    pub pairs: Vec<PairedCueObservation>,
    pub per_job_spawn_count: u32,
    pub per_job_drained_groups: u32,
    pub per_job_startup_load_ms: u64,
    pub per_job_total_wall_ms: u64,
    pub per_cue_total_wall_ms: u64,
    pub bleed_violation_count: usize,
    pub zero_listening_tcp_ports: bool,
    pub worker_sandbox_unchanged: bool,
}

/// Specific reason why Lever 1 cannot advance to `Go`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lever1GateFailure {
    SyntheticOnlyEvidence,
    OutputMismatch,
    SpeedupBelowThreshold,
    MultipleLoadsPerJob,
    UndrainedProcessGroup,
    CrossCueBleedDetected,
    ListeningTcpPortDetected,
    SandboxPolicyModified,
}

/// Decision verdict for Lever 1 or Lever 2 evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateVerdict {
    Go,
    NoGo,
    InsufficientEvidence,
}

/// Report emitted by [`evaluate_lever1`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lever1Evaluation {
    pub verdict: GateVerdict,
    pub cue_count: usize,
    pub byte_identical_count: usize,
    pub diffs: Vec<CueOutputDiff>,
    pub per_cue_median_wall_ms: f64,
    pub per_job_median_wall_ms: f64,
    pub per_cue_mean_wall_ms: f64,
    pub per_job_mean_wall_ms: f64,
    pub wall_speedup_ratio: f64,
    pub load_share_per_job: f64,
    pub failures: Vec<Lever1GateFailure>,
}

/// Evaluate Lever 1 (per-job single model load vs per-cue baseline) under issue #86's decision rule.
///
/// # Errors
/// Rejects empty pair lists or zero total wall time.
#[allow(clippy::cast_precision_loss)]
pub fn evaluate_lever1(input: &Lever1BenchmarkInput) -> Result<Lever1Evaluation> {
    if input.pairs.is_empty()
        || input.per_job_total_wall_ms == 0
        || input.per_cue_total_wall_ms == 0
    {
        return Err(Error::InvalidInput("lever1 benchmark input"));
    }

    let mut diffs = Vec::new();
    let mut per_cue_walls = Vec::with_capacity(input.pairs.len());
    let mut per_job_walls = Vec::with_capacity(input.pairs.len());

    for pair in &input.pairs {
        per_cue_walls.push(pair.per_cue_wall_ms);
        per_job_walls.push(pair.per_job_wall_ms);
        if pair.per_cue_state != pair.per_job_state || pair.per_cue_text != pair.per_job_text {
            diffs.push(CueOutputDiff {
                ordinal: pair.ordinal,
                language: pair.language.clone(),
                per_cue_state: pair.per_cue_state.clone(),
                per_cue_text: pair.per_cue_text.clone(),
                per_job_state: pair.per_job_state.clone(),
                per_job_text: pair.per_job_text.clone(),
            });
        }
    }

    let cue_count = input.pairs.len();
    let byte_identical_count = cue_count.saturating_sub(diffs.len());
    let per_cue_median_wall_ms = median_u64(&mut per_cue_walls);
    let per_job_median_wall_ms = median_u64(&mut per_job_walls);
    let per_cue_mean_wall_ms = input.per_cue_total_wall_ms as f64 / cue_count as f64;
    let per_job_mean_wall_ms = input.per_job_total_wall_ms as f64 / cue_count as f64;
    let wall_speedup_ratio =
        input.per_cue_total_wall_ms as f64 / input.per_job_total_wall_ms as f64;
    let load_share_per_job =
        (input.per_job_startup_load_ms as f64 / input.per_job_total_wall_ms as f64).min(1.0);

    let mut failures = Vec::new();
    if !diffs.is_empty() {
        failures.push(Lever1GateFailure::OutputMismatch);
    }
    if wall_speedup_ratio < LEVER1_MIN_SPEEDUP {
        failures.push(Lever1GateFailure::SpeedupBelowThreshold);
    }
    if input.per_job_spawn_count != 1 {
        failures.push(Lever1GateFailure::MultipleLoadsPerJob);
    }
    if input.per_job_drained_groups != input.per_job_spawn_count {
        failures.push(Lever1GateFailure::UndrainedProcessGroup);
    }
    if input.bleed_violation_count > 0 {
        failures.push(Lever1GateFailure::CrossCueBleedDetected);
    }
    if !input.zero_listening_tcp_ports {
        failures.push(Lever1GateFailure::ListeningTcpPortDetected);
    }
    if !input.worker_sandbox_unchanged {
        failures.push(Lever1GateFailure::SandboxPolicyModified);
    }

    let verdict = if !failures.is_empty() {
        GateVerdict::NoGo
    } else if input.origin == EvidenceOrigin::SyntheticFixture {
        failures.push(Lever1GateFailure::SyntheticOnlyEvidence);
        GateVerdict::InsufficientEvidence
    } else {
        GateVerdict::Go
    };

    Ok(Lever1Evaluation {
        verdict,
        cue_count,
        byte_identical_count,
        diffs,
        per_cue_median_wall_ms,
        per_job_median_wall_ms,
        per_cue_mean_wall_ms,
        per_job_mean_wall_ms,
        wall_speedup_ratio,
        load_share_per_job,
        failures,
    })
}

/// Summary metrics for one model on one X-to-English language pair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairModelMetrics {
    pub chrf_pp: f64,
    pub chrf_ci_low: f64,
    pub chrf_ci_high: f64,
    pub cues_per_sec: f64,
    pub peak_memory_bytes: u64,
}

impl PairModelMetrics {
    fn validate(&self) -> bool {
        self.chrf_pp.is_finite()
            && self.chrf_ci_low.is_finite()
            && self.chrf_ci_high.is_finite()
            && self.chrf_ci_low <= self.chrf_pp
            && self.chrf_pp <= self.chrf_ci_high
            && (0.0..=100.0).contains(&self.chrf_ci_low)
            && (0.0..=100.0).contains(&self.chrf_ci_high)
            && self.cues_per_sec.is_finite()
            && self.cues_per_sec > 0.0
            && self.peak_memory_bytes > 0
    }
}

/// Inputs to the Lever 2 per-pair small-NMT vs LLM baseline evaluator.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lever2PairInput {
    pub origin: EvidenceOrigin,
    pub source_language: String,
    pub target: String,
    pub item_count: usize,
    pub llm_baseline: PairModelMetrics,
    pub small_nmt: PairModelMetrics,
    /// Optional QE diagnostics recorded alongside the pair; strictly ignored by the quality gate.
    pub qe_diagnostics: Vec<NmtQualityDiagnostic>,
    /// Whether the project owner explicitly accepted a second translation engine (INTENT.md:84).
    pub owner_accepts_second_engine: bool,
}

/// Specific reason why a Lever 2 X-to-English pair cannot advance to `Go`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lever2GateFailure {
    SyntheticOnlyEvidence,
    ChrfBelowBaselineInterval,
    ThroughputBelow5x,
    ScreeningSampleTooSmall,
    SecondEngineNotApproved,
}

/// Per-pair decision report emitted by [`evaluate_lever2_pair`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lever2PairEvaluation {
    pub source_language: String,
    pub target: String,
    pub verdict: GateVerdict,
    pub throughput_speedup_ratio: f64,
    pub chrf_margin_above_baseline_low: f64,
    pub peak_memory_ratio: f64,
    pub qe_diagnostic_count: usize,
    pub qe_used_in_gate: bool,
    pub unqualified_machine_translation: bool,
    pub failures: Vec<Lever2GateFailure>,
}

/// Evaluate one X-to-English pair for Lever 2 (Small NMT vs Hy-MT2 baseline).
///
/// # Errors
/// Refuses non-`en` targets, `en` source, zero items, or non-finite/out-of-range metrics.
#[allow(clippy::cast_precision_loss)]
pub fn evaluate_lever2_pair(input: &Lever2PairInput) -> Result<Lever2PairEvaluation> {
    if input.target != DEFAULT_TARGET
        || input.source_language.trim().is_empty()
        || input.source_language.eq_ignore_ascii_case(DEFAULT_TARGET)
        || input.item_count == 0
        || !input.llm_baseline.validate()
        || !input.small_nmt.validate()
    {
        return Err(Error::InvalidInput("lever2 pair benchmark input"));
    }

    let throughput_speedup_ratio = input.small_nmt.cues_per_sec / input.llm_baseline.cues_per_sec;
    let chrf_margin_above_baseline_low = input.small_nmt.chrf_pp - input.llm_baseline.chrf_ci_low;
    let peak_memory_ratio =
        input.small_nmt.peak_memory_bytes as f64 / input.llm_baseline.peak_memory_bytes as f64;

    let mut hard_failures = Vec::new();
    let mut gating_holds = Vec::new();

    if input.small_nmt.chrf_pp < input.llm_baseline.chrf_ci_low {
        hard_failures.push(Lever2GateFailure::ChrfBelowBaselineInterval);
    }
    if throughput_speedup_ratio < LEVER2_MIN_THROUGHPUT_SPEEDUP {
        hard_failures.push(Lever2GateFailure::ThroughputBelow5x);
    }
    if input.origin == EvidenceOrigin::SyntheticFixture {
        gating_holds.push(Lever2GateFailure::SyntheticOnlyEvidence);
    }
    if input.item_count < MIN_QUALIFICATION_ITEMS_PER_LANGUAGE {
        gating_holds.push(Lever2GateFailure::ScreeningSampleTooSmall);
    }
    if !input.owner_accepts_second_engine {
        gating_holds.push(Lever2GateFailure::SecondEngineNotApproved);
    }

    let verdict = if !hard_failures.is_empty() {
        GateVerdict::NoGo
    } else if !gating_holds.is_empty() {
        GateVerdict::InsufficientEvidence
    } else {
        GateVerdict::Go
    };

    let mut failures = hard_failures;
    failures.extend(gating_holds);

    Ok(Lever2PairEvaluation {
        source_language: input.source_language.clone(),
        target: input.target.clone(),
        verdict,
        throughput_speedup_ratio,
        chrf_margin_above_baseline_low,
        peak_memory_ratio,
        qe_diagnostic_count: input.qe_diagnostics.len(),
        qe_used_in_gate: false,
        unqualified_machine_translation: true,
        failures,
    })
}

/// Explicit required-case coverage gaps documented in issue #86 for Firefox Translations NMT.
#[must_use]
pub fn required_nmt_coverage_gaps() -> &'static [(&'static str, &'static str)] {
    &[
        (
            "sw",
            "No Firefox Translations sw-en model; stays on LLM profile.",
        ),
        (
            "nv",
            "No Firefox Translations nv-en model; stays on LLM profile.",
        ),
        (
            "tlh",
            "No Firefox Translations tlh-en model; stays on LLM profile.",
        ),
        (
            "fr-CA",
            "Generic fr-en NMT does not qualify Canadian French varieties without separate Wave 12 checks.",
        ),
    ]
}

#[allow(clippy::cast_precision_loss)]
fn median_u64(values: &mut [u64]) -> f64 {
    values.sort_unstable();
    let len = values.len();
    if len == 0 {
        return 0.0;
    }
    if len % 2 == 1 {
        values[len / 2] as f64
    } else {
        f64::midpoint(values[len / 2 - 1] as f64, values[len / 2] as f64)
    }
}

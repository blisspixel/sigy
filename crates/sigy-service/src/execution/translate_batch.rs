//! Bounded per-job contained translation runner contract over stdin/stdout JSON pipes (#86 Lever 1).
//!
//! Spawns AT MOST ONE contained child process per translation job (`max_processes = 1`) during
//! normal execution, speaks line-delimited JSON over private stdin/stdout pipes (zero listening
//! TCP sockets on every OS), enforces per-cue wall deadlines, strict byte-bounded pipe reads,
//! prompt/cue boundary isolation, optional pre-spawn and pre-restart asset integrity checks,
//! bounded crash/timeout recovery, and drains every process group cleanly before returning.

pub mod eval;
pub mod nmt;

use std::{
    path::PathBuf,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use processkit::{ProcessGroup, ProcessGroupOptions};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::watch,
};

use super::{
    TRANSLATION_OUTPUT_BYTES,
    files::{hash_file, runtime_manifest},
    local::{GroupSnapshot, blocking, contained, drain, prepare_scratch, stopped},
    sandbox::{self, SandboxRole},
    translate::completion_text,
};
use crate::{
    Error, Result,
    recognition::sha256_hex,
    storage::{Store, memo::MemoKeyParts},
    translation::{
        DEFAULT_TARGET, MAX_TRANSLATION_MODEL_BYTES, TranslatedCue, languages_valid, target_valid,
    },
};

#[cfg(test)]
mod tests;

pub const MAX_TRANSLATION_CUES: usize = 256;
pub const MAX_LINE_BYTES: usize = 16 * 1024;
pub const MAX_ENGLISH_BYTES: usize = 4_096;
pub const MAX_JOB_RESTARTS: u32 = 4;
pub const DEFAULT_STARTUP_DEADLINE_MS: u64 = 30_000;
pub const MAX_STARTUP_DEADLINE_MS: u64 = 300_000;
const MAX_READY_LINE_BYTES: usize = 4_096;

/// Result of running one contained per-job batch translation process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchTranslationOutcome {
    Succeeded(Vec<TranslatedCue>),
    Failed(&'static str),
    Cancelled,
}

impl From<BatchTranslationOutcome> for crate::translation::TranslationResult {
    fn from(value: BatchTranslationOutcome) -> Self {
        match value {
            BatchTranslationOutcome::Succeeded(cues) => Self::Succeeded(cues),
            BatchTranslationOutcome::Failed(reason) => Self::Failed(reason),
            BatchTranslationOutcome::Cancelled => Self::Cancelled,
        }
    }
}

/// One cue sent over the job-private stdin pipe to the per-job translator process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchCueRequest {
    pub ordinal: u32,
    pub prompt: String,
}

/// One cue reply read from the job-private stdout pipe of the per-job translator process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchCueResponse {
    pub ordinal: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

/// Wire request sent to the per-job process when strict cue-boundary isolation is active.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireCueRequest<'a> {
    ordinal: u32,
    prompt: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reset_context: Option<bool>,
}

/// Optional ready handshake emitted once by a per-job worker after model load completes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchReadySignal {
    pub ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_cache: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_ms: Option<u64>,
}

/// Pinned local runtime and model hashes verified before spawn and before any bounded restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedBatchAssets {
    pub runtime_dir: PathBuf,
    pub executable: String,
    pub runtime_sha256: String,
    pub runtime_files: u32,
    pub runtime_bytes: u64,
    pub model_path: PathBuf,
    pub model_sha256: String,
    pub model_bytes: u64,
}

impl PinnedBatchAssets {
    /// Hash a local runtime directory and model file into a pinned asset manifest.
    ///
    /// # Errors
    /// Fails closed on missing, symlinked, empty, or oversized runtime or model files.
    pub fn from_local(
        runtime_dir: &std::path::Path,
        executable: &str,
        model_path: &std::path::Path,
    ) -> Result<Self> {
        let never = AtomicBool::new(false);
        let runtime = runtime_manifest(runtime_dir, executable, &never)?;
        let (model_sha256, model_bytes) =
            hash_file(model_path, MAX_TRANSLATION_MODEL_BYTES, &never)?;
        Ok(Self {
            runtime_dir: runtime_dir.to_path_buf(),
            executable: executable.to_owned(),
            runtime_sha256: runtime.sha256,
            runtime_files: runtime.files,
            runtime_bytes: runtime.bytes,
            model_path: model_path.to_path_buf(),
            model_sha256,
            model_bytes,
        })
    }

    /// Hash the pinned runtime directory and model file, proving they still match.
    ///
    /// # Errors
    /// Fails closed on I/O, symlink, or cancellation faults while hashing.
    pub fn verify(&self, stop: &AtomicBool) -> Result<bool> {
        let runtime = runtime_manifest(&self.runtime_dir, &self.executable, stop)?;
        let model = hash_file(&self.model_path, MAX_TRANSLATION_MODEL_BYTES, stop)?;
        Ok(runtime.sha256 == self.runtime_sha256
            && runtime.files == self.runtime_files
            && runtime.bytes == self.runtime_bytes
            && model.0 == self.model_sha256
            && model.1 == self.model_bytes)
    }
}

/// Decision 0041 block-level source-language pre-gate evaluated before spawning any process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLanguageGate {
    pub source_language: Option<String>,
    pub declared_languages: String,
    pub target: String,
}

impl SourceLanguageGate {
    /// Determine whether every cue in the job must be skipped before spawning a worker.
    ///
    /// # Errors
    /// Rejects non-canonical declared languages or invalid target tags.
    pub fn skip_reason(&self) -> Result<Option<&'static str>> {
        if !languages_valid(&self.declared_languages) || !target_valid(&self.target) {
            return Err(Error::InvalidInput("source language gate"));
        }
        let declares = |code: &str| {
            self.declared_languages
                .split(',')
                .any(|declared| declared == code)
        };
        let reason = match self.source_language.as_deref() {
            Some(code) if code.eq_ignore_ascii_case(&self.target) => {
                if self.target == DEFAULT_TARGET {
                    Some("source-english")
                } else {
                    Some("source-matches-target")
                }
            }
            Some(code) if !declares(code) => Some("unsupported-language"),
            _ => None,
        };
        Ok(reason)
    }
}

/// How the per-job runner handles a mid-job crash, timeout, output-limit, or protocol violation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrashRecoveryPolicy {
    /// Kill and drain the faulty process group and mark all remaining cues `translator-failed`.
    FailRemaining,
    /// Kill and drain the faulty process group, then spawn a clean replacement incarnation up to
    /// `max_restarts` times (capped at `MAX_JOB_RESTARTS`) so subsequent cues stay isolated.
    RestartBounded { max_restarts: u32 },
}

/// Execution options for [`run_per_job_translation_with_receipt`].
#[derive(Debug, Clone)]
pub struct PerJobRunOptions {
    /// Require worker ready handshake line after model load, separating load time from cue 0.
    pub ready_handshake: bool,
    /// Maximum time allowed for initial model load before ready handshake completes.
    pub startup_deadline_ms: u64,
    /// Bind every cue wire request to a deterministic per-job/incarnation/cue `request_id`
    /// and send `reset_context: true`, rejecting missing or mismatched echoes.
    pub require_request_id: bool,
    /// Crash/timeout/protocol recovery policy.
    pub recovery: CrashRecoveryPolicy,
    /// Optional pre-spawn and pre-restart asset integrity check (Decision 0041).
    pub pinned_assets: Option<PinnedBatchAssets>,
    /// Optional Decision 0041 block-level source-language pre-gate.
    pub language_gate: Option<SourceLanguageGate>,
}

impl PerJobRunOptions {
    /// Legacy options compatible with simple stdin/stdout mock workers.
    #[must_use]
    pub fn legacy() -> Self {
        Self {
            ready_handshake: false,
            startup_deadline_ms: DEFAULT_STARTUP_DEADLINE_MS,
            require_request_id: false,
            recovery: CrashRecoveryPolicy::FailRemaining,
            pinned_assets: None,
            language_gate: None,
        }
    }

    /// Strict per-job single-load protocol with ready handshake, request-ID boundary binding,
    /// and bounded crash/timeout isolation recovery.
    #[must_use]
    pub fn strict_per_job(max_restarts: u32) -> Self {
        Self {
            ready_handshake: true,
            startup_deadline_ms: DEFAULT_STARTUP_DEADLINE_MS,
            require_request_id: true,
            recovery: CrashRecoveryPolicy::RestartBounded {
                max_restarts: max_restarts.min(MAX_JOB_RESTARTS),
            },
            pinned_assets: None,
            language_gate: None,
        }
    }

    /// Validate option bounds.
    ///
    /// # Errors
    /// Rejects zero or over-limit startup deadlines or restart limits above `MAX_JOB_RESTARTS`.
    pub fn validate(&self) -> Result<()> {
        if self.startup_deadline_ms == 0 || self.startup_deadline_ms > MAX_STARTUP_DEADLINE_MS {
            return Err(Error::InvalidInput("per-job startup deadline"));
        }
        if let CrashRecoveryPolicy::RestartBounded { max_restarts } = self.recovery
            && max_restarts > MAX_JOB_RESTARTS
        {
            return Err(Error::InvalidInput("per-job restart limit"));
        }
        Ok(())
    }
}

/// Kind of cue-boundary isolation or cross-cue bleed violation detected on the pipe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BleedViolationKind {
    OrdinalMismatch,
    RequestIdMismatch,
    MissingRequestId,
    UnsolicitedBufferedBytes,
    MisconfiguredRuntime,
}

/// One recorded boundary-isolation violation caught and isolated by the runner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BleedViolation {
    pub incarnation_id: u32,
    pub expected_ordinal: u32,
    pub kind: BleedViolationKind,
    pub detail: String,
}

/// Honest accounting for one contained worker process incarnation inside a job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncarnationReceipt {
    pub incarnation_id: u32,
    pub startup_load_ms: u64,
    pub reported_load_ms: Option<u64>,
    pub cues_served: u32,
    pub peak_memory_bytes: Option<u64>,
    pub cpu_time_us: Option<u64>,
    pub mechanism: String,
    pub teardown_reason: String,
}

/// Honest cue-level attribution for one source cue in a per-job translation run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CueAttribution {
    pub ordinal: u32,
    pub incarnation_id: Option<u32>,
    pub state: String,
    pub reason: Option<String>,
    pub wall_ms: u64,
    pub output_bytes: usize,
    pub memo_reused: bool,
    pub bleed_detected: bool,
}

/// Measured load-amortization accounting for one per-job run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoadAmortizationSummary {
    pub cue_count: u32,
    pub translated_count: u32,
    pub untranslated_count: u32,
    pub total_wall_ms: u64,
    pub total_startup_load_ms: u64,
    pub total_inference_ms: u64,
    pub per_job_mean_cue_ms: f64,
    pub per_job_load_share: f64,
    pub estimated_per_cue_total_ms: u64,
    pub amortized_speedup_ratio: f64,
}

/// Full verifiable receipt proving single-load lifecycle, teardown, cue attribution, and timing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PerJobRunReceipt {
    pub job_id: String,
    pub spawn_count: u32,
    pub restarts_used: u32,
    pub drained_groups: u32,
    pub incarnations: Vec<IncarnationReceipt>,
    pub cues: Vec<CueAttribution>,
    pub bleed_violations: Vec<BleedViolation>,
    pub amortization: LoadAmortizationSummary,
}

/// Combined outcome and receipt returned by [`run_per_job_translation_with_receipt`].
#[derive(Debug, Clone, PartialEq)]
pub struct PerJobRunResult {
    pub outcome: BatchTranslationOutcome,
    pub receipt: PerJobRunReceipt,
}

/// Context binding exact translation memoization keys for [`run_per_job_translation_with_memo`].
#[derive(Debug, Clone, Copy)]
pub struct MemoBatchContext<'a> {
    pub engine: &'a str,
    pub template: &'a str,
    pub profile_sha256: &'a str,
    pub source_language: &'a str,
    pub target: &'a str,
    pub now_ms: i64,
}

/// Bounds and command template for running one contained batch translator process for a whole job.
#[derive(Debug, Clone)]
pub struct PerJobTranslationSpec {
    pub job_id: String,
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub scratch_dir: PathBuf,
    pub env_overrides: Vec<(String, String)>,
    pub memory_bytes: u64,
    pub cpu_rate: u32,
    pub cue_deadline_ms: u64,
    pub output_bytes: u64,
    pub cues: Vec<BatchCueRequest>,
}

impl PerJobTranslationSpec {
    /// Validate process bounds, non-empty cue sequence, and strict no-TCP argument policy.
    ///
    /// # Errors
    /// Rejects empty cues, over-limit deadlines/bytes, control characters, or any TCP port/bind arguments.
    pub fn validate(&self) -> Result<()> {
        if self.job_id.trim().is_empty()
            || self.job_id.len() > 128
            || self.job_id.chars().any(char::is_control)
            || self.cues.is_empty()
            || self.cues.len() > MAX_TRANSLATION_CUES
            || self.cue_deadline_ms == 0
            || self.cue_deadline_ms > 300_000
            || self.output_bytes == 0
            || self.output_bytes > TRANSLATION_OUTPUT_BYTES
            || self.memory_bytes < 128 * 1024 * 1024
            || self.cpu_rate == 0
        {
            return Err(Error::InvalidInput("per-job translation bounds"));
        }
        validate_no_tcp_args(&self.args)?;
        for (k, v) in &self.env_overrides {
            if k.is_empty()
                || k.chars().any(|c| c.is_control() || c == '=')
                || v.chars().any(char::is_control)
            {
                return Err(Error::InvalidInput("per-job environment override"));
            }
        }
        for (idx, cue) in self.cues.iter().enumerate() {
            if u32::try_from(idx).ok() != Some(cue.ordinal)
                || cue.prompt.is_empty()
                || cue.prompt.len() > MAX_LINE_BYTES
                || cue.prompt.contains('\0')
            {
                return Err(Error::InvalidInput("per-job cue ordinal or prompt"));
            }
        }
        Ok(())
    }
}

pub(crate) fn validate_no_tcp_args(args: &[String]) -> Result<()> {
    for arg in args {
        if arg.contains('\0') || arg.chars().any(char::is_control) {
            return Err(Error::InvalidInput("per-job translator argument control"));
        }
        let lower = arg.to_ascii_lowercase();
        let forbidden_flag = matches!(
            lower.as_str(),
            "--port" | "--host" | "--listen" | "--bind" | "-p"
        ) || lower.starts_with("--port=")
            || lower.starts_with("--host=")
            || lower.starts_with("--listen=")
            || lower.starts_with("--bind=")
            || lower.contains("://");
        if forbidden_flag {
            return Err(Error::InvalidInput(
                "per-job translator forbids listening TCP ports or URLs",
            ));
        }
    }
    Ok(())
}

/// Run one contained per-job batch translation process over a stdin/stdout JSON pipe and
/// prove the process group is empty before returning.
///
/// # Errors
/// Fails closed on invalid spec bounds, unprovable process-group drain, or sandbox refusal.
pub async fn run_per_job_contained_translation(
    spec: &PerJobTranslationSpec,
    signal: watch::Receiver<bool>,
) -> Result<BatchTranslationOutcome> {
    let run =
        run_per_job_translation_with_receipt(spec, &PerJobRunOptions::legacy(), signal).await?;
    Ok(run.outcome)
}

/// Run a per-job single-load contained translation with full lifecycle receipt, optional ready
/// handshake, strict request-ID boundary isolation, asset verification, and bounded recovery.
///
/// # Errors
/// Fails closed on invalid spec/option bounds, unprovable process-group drain, or sandbox refusal.
pub async fn run_per_job_translation_with_receipt(
    spec: &PerJobTranslationSpec,
    options: &PerJobRunOptions,
    mut signal: watch::Receiver<bool>,
) -> Result<PerJobRunResult> {
    spec.validate()?;
    options.validate()?;
    let job_start = Instant::now();

    if let Some(gate) = &options.language_gate
        && let Some(reason) = gate.skip_reason()?
    {
        let out_cues: Vec<TranslatedCue> = spec
            .cues
            .iter()
            .map(|c| untranslated(c.ordinal, reason))
            .collect();
        let attrs: Vec<CueAttribution> = spec
            .cues
            .iter()
            .map(|c| CueAttribution {
                ordinal: c.ordinal,
                incarnation_id: None,
                state: "untranslated".to_owned(),
                reason: Some(reason.to_owned()),
                wall_ms: 0,
                output_bytes: 0,
                memo_reused: false,
                bleed_detected: false,
            })
            .collect();
        let receipt = build_receipt(
            &spec.job_id,
            0,
            0,
            0,
            Vec::new(),
            attrs,
            Vec::new(),
            elapsed_ms(job_start),
        );
        return Ok(PerJobRunResult {
            outcome: BatchTranslationOutcome::Succeeded(out_cues),
            receipt,
        });
    }

    if let Some(assets) = &options.pinned_assets {
        match verify_pinned_assets(assets, &mut signal).await? {
            AssetCheckResult::Cancelled => {
                let receipt = build_receipt(
                    &spec.job_id,
                    0,
                    0,
                    0,
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    elapsed_ms(job_start),
                );
                return Ok(PerJobRunResult {
                    outcome: BatchTranslationOutcome::Cancelled,
                    receipt,
                });
            }
            AssetCheckResult::Tampered => {
                let receipt = build_receipt(
                    &spec.job_id,
                    0,
                    0,
                    0,
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    elapsed_ms(job_start),
                );
                return Ok(PerJobRunResult {
                    outcome: BatchTranslationOutcome::Failed("profile-unavailable"),
                    receipt,
                });
            }
            AssetCheckResult::Valid => {}
        }
    }

    prepare_scratch(&spec.scratch_dir)?;
    let result = execute_per_job_loop(spec, options, &mut signal, job_start).await;
    let _ = std::fs::remove_dir_all(&spec.scratch_dir);
    result
}

/// Run a per-job single-load translation backed by `Store`'s bounded exact translation memo table.
///
/// Exact `(engine, template, profile_sha256, source_language, target, sha256(prompt))` hits are
/// returned with `memo_reused: true` without invoking the worker; only missed cues are sent to a
/// single contained per-job worker process, and newly translated outputs are persisted back into
/// `translation_memo_entries`.
///
/// # Errors
/// Fails closed on invalid spec/option bounds, catalog errors, or unprovable containment drain.
#[allow(clippy::too_many_lines)]
pub async fn run_per_job_translation_with_memo(
    store: &mut Store,
    memo_ctx: MemoBatchContext<'_>,
    spec: &PerJobTranslationSpec,
    options: &PerJobRunOptions,
    signal: watch::Receiver<bool>,
) -> Result<PerJobRunResult> {
    spec.validate()?;
    options.validate()?;
    let job_start = Instant::now();

    let mut memo_hits: Vec<Option<(TranslatedCue, usize)>> = vec![None; spec.cues.len()];
    let mut missed_indices: Vec<usize> = Vec::new();
    let mut missed_cues: Vec<BatchCueRequest> = Vec::new();

    for (idx, cue) in spec.cues.iter().enumerate() {
        let prompt_hash = sha256_hex(cue.prompt.as_bytes());
        let parts = MemoKeyParts {
            engine: memo_ctx.engine,
            template: memo_ctx.template,
            profile_sha256: memo_ctx.profile_sha256,
            source_language: memo_ctx.source_language,
            target: memo_ctx.target,
            input_cue_sha256: &prompt_hash,
        };
        if let Some(hit) = store.lookup_translation_memo(parts, memo_ctx.now_ms)?
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&hit.output_json)
            && let Some(text) = val.get("english").and_then(serde_json::Value::as_str)
            && let Ok(clean) = completion_text(text.as_bytes())
        {
            let bytes = clean.len();
            memo_hits[idx] = Some((
                TranslatedCue {
                    ordinal: cue.ordinal,
                    state: "translated".to_owned(),
                    english: Some(clean),
                    reason: None,
                },
                bytes,
            ));
            continue;
        }
        let wire_ordinal =
            u32::try_from(missed_cues.len()).map_err(|_| Error::InvalidInput("cue ordinal"))?;
        missed_indices.push(idx);
        missed_cues.push(BatchCueRequest {
            ordinal: wire_ordinal,
            prompt: cue.prompt.clone(),
        });
    }

    if missed_cues.is_empty() {
        let mut out_cues = Vec::with_capacity(spec.cues.len());
        let mut attrs = Vec::with_capacity(spec.cues.len());
        for (idx, hit_slot) in memo_hits.into_iter().enumerate() {
            let Some((translated, bytes)) = hit_slot else {
                return Err(Error::StorageIntegrity);
            };
            let ordinal = spec.cues[idx].ordinal;
            out_cues.push(translated);
            attrs.push(CueAttribution {
                ordinal,
                incarnation_id: None,
                state: "translated".to_owned(),
                reason: None,
                wall_ms: 0,
                output_bytes: bytes,
                memo_reused: true,
                bleed_detected: false,
            });
        }
        let receipt = build_receipt(
            &spec.job_id,
            0,
            0,
            0,
            Vec::new(),
            attrs,
            Vec::new(),
            elapsed_ms(job_start),
        );
        return Ok(PerJobRunResult {
            outcome: BatchTranslationOutcome::Succeeded(out_cues),
            receipt,
        });
    }

    let sub_spec = PerJobTranslationSpec {
        cues: missed_cues,
        ..spec.clone()
    };
    let sub_run = run_per_job_translation_with_receipt(&sub_spec, options, signal).await?;
    let BatchTranslationOutcome::Succeeded(sub_cues) = sub_run.outcome else {
        return Ok(sub_run);
    };

    let mut final_cues: Vec<Option<TranslatedCue>> = vec![None; spec.cues.len()];
    let mut final_attrs: Vec<Option<CueAttribution>> = vec![None; spec.cues.len()];

    for (idx, hit_slot) in memo_hits.into_iter().enumerate() {
        if let Some((translated, bytes)) = hit_slot {
            final_cues[idx] = Some(translated);
            final_attrs[idx] = Some(CueAttribution {
                ordinal: spec.cues[idx].ordinal,
                incarnation_id: None,
                state: "translated".to_owned(),
                reason: None,
                wall_ms: 0,
                output_bytes: bytes,
                memo_reused: true,
                bleed_detected: false,
            });
        }
    }

    for ((orig_idx, mut translated), mut attr) in missed_indices
        .into_iter()
        .zip(sub_cues)
        .zip(sub_run.receipt.cues)
    {
        let orig_ord = spec.cues[orig_idx].ordinal;
        translated.ordinal = orig_ord;
        attr.ordinal = orig_ord;
        if translated.state == "translated"
            && let Some(english) = &translated.english
        {
            let prompt_hash = sha256_hex(spec.cues[orig_idx].prompt.as_bytes());
            let parts = MemoKeyParts {
                engine: memo_ctx.engine,
                template: memo_ctx.template,
                profile_sha256: memo_ctx.profile_sha256,
                source_language: memo_ctx.source_language,
                target: memo_ctx.target,
                input_cue_sha256: &prompt_hash,
            };
            let payload = serde_json::to_string(&serde_json::json!({ "english": english }))?;
            let _ = store.store_translation_memo(parts, &payload, memo_ctx.now_ms)?;
        }
        final_cues[orig_idx] = Some(translated);
        final_attrs[orig_idx] = Some(attr);
    }

    let out_cues: Vec<TranslatedCue> = final_cues
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or(Error::StorageIntegrity)?;
    let attrs: Vec<CueAttribution> = final_attrs
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or(Error::StorageIntegrity)?;
    let receipt = build_receipt(
        &spec.job_id,
        sub_run.receipt.spawn_count,
        sub_run.receipt.restarts_used,
        sub_run.receipt.drained_groups,
        sub_run.receipt.incarnations,
        attrs,
        sub_run.receipt.bleed_violations,
        elapsed_ms(job_start),
    );
    Ok(PerJobRunResult {
        outcome: BatchTranslationOutcome::Succeeded(out_cues),
        receipt,
    })
}

enum AssetCheckResult {
    Valid,
    Tampered,
    Cancelled,
}

async fn verify_pinned_assets(
    assets: &PinnedBatchAssets,
    signal: &mut watch::Receiver<bool>,
) -> Result<AssetCheckResult> {
    let stop = Arc::new(AtomicBool::new(false));
    let owned = assets.clone();
    let res = blocking(&stop, signal, move |stop| owned.verify(stop)).await?;
    if stop.load(Ordering::Acquire) || stopped(signal) {
        return Ok(AssetCheckResult::Cancelled);
    }
    if matches!(res, Ok(true)) {
        Ok(AssetCheckResult::Valid)
    } else {
        Ok(AssetCheckResult::Tampered)
    }
}

struct ActiveWorker {
    incarnation_id: u32,
    group: ProcessGroup,
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    reader: BufReader<tokio::process::ChildStdout>,
    startup_load_ms: u64,
    reported_load_ms: Option<u64>,
    cues_served: u32,
}

impl ActiveWorker {
    async fn teardown(mut self, reason: &str) -> Result<IncarnationReceipt> {
        drop(self.stdin);
        let _ = self.group.kill_all();
        let _ = self.child.wait().await;
        let snapshot: GroupSnapshot = drain(&self.group).await?;
        Ok(IncarnationReceipt {
            incarnation_id: self.incarnation_id,
            startup_load_ms: self.startup_load_ms,
            reported_load_ms: self.reported_load_ms,
            cues_served: self.cues_served,
            peak_memory_bytes: snapshot.peak_memory_bytes,
            cpu_time_us: snapshot.cpu_time_us,
            mechanism: snapshot.mechanism.to_owned(),
            teardown_reason: reason.to_owned(),
        })
    }
}

enum SpawnAttempt {
    Ready(Box<ActiveWorker>),
    Failed {
        reason: &'static str,
        incarnation: IncarnationReceipt,
        bleed: Option<BleedViolation>,
    },
    Cancelled {
        incarnation: IncarnationReceipt,
    },
}

#[allow(clippy::too_many_lines)]
async fn spawn_worker_incarnation(
    spec: &PerJobTranslationSpec,
    options: &PerJobRunOptions,
    incarnation_id: u32,
    signal: &mut watch::Receiver<bool>,
) -> Result<SpawnAttempt> {
    let start = Instant::now();
    let group = contained(
        &ProcessGroupOptions::default()
            .max_processes(1)
            .max_memory(spec.memory_bytes)
            .cpu_quota(f64::from(spec.cpu_rate)),
    )?;
    let mut command = build_batch_command(spec)?;
    let Ok(mut child) = group.spawn(command.take_std_or_self()) else {
        let snapshot = drain(&group).await?;
        return Ok(SpawnAttempt::Failed {
            reason: "translator-failed",
            incarnation: IncarnationReceipt {
                incarnation_id,
                startup_load_ms: elapsed_ms(start),
                reported_load_ms: None,
                cues_served: 0,
                peak_memory_bytes: snapshot.peak_memory_bytes,
                cpu_time_us: snapshot.cpu_time_us,
                mechanism: snapshot.mechanism.to_owned(),
                teardown_reason: "spawn-failed".to_owned(),
            },
            bleed: None,
        });
    };
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = group.kill_all();
        let _ = child.wait().await;
        let snapshot = drain(&group).await?;
        return Ok(SpawnAttempt::Failed {
            reason: "translator-failed",
            incarnation: IncarnationReceipt {
                incarnation_id,
                startup_load_ms: elapsed_ms(start),
                reported_load_ms: None,
                cues_served: 0,
                peak_memory_bytes: snapshot.peak_memory_bytes,
                cpu_time_us: snapshot.cpu_time_us,
                mechanism: snapshot.mechanism.to_owned(),
                teardown_reason: "pipe-unavailable".to_owned(),
            },
            bleed: None,
        });
    };
    let mut worker = ActiveWorker {
        incarnation_id,
        group,
        child,
        stdin,
        reader: BufReader::new(stdout),
        startup_load_ms: 0,
        reported_load_ms: None,
        cues_served: 0,
    };

    if options.ready_handshake {
        let deadline = Duration::from_millis(options.startup_deadline_ms);
        let read_fut = read_bounded_line(&mut worker.reader, MAX_READY_LINE_BYTES);
        let ready_res = tokio::select! {
            timed = tokio::time::timeout(deadline, read_fut) => Some(timed),
            _ = signal.changed() => None,
        };
        worker.startup_load_ms = elapsed_ms(start);
        match ready_res {
            None => {
                let inc = worker.teardown("cancelled-during-startup").await?;
                return Ok(SpawnAttempt::Cancelled { incarnation: inc });
            }
            Some(Err(_)) => {
                let inc = worker.teardown("startup-deadline").await?;
                return Ok(SpawnAttempt::Failed {
                    reason: "deadline",
                    incarnation: inc,
                    bleed: None,
                });
            }
            Some(Ok(Err(_) | Ok(BoundedLine::Eof))) => {
                let inc = worker.teardown("startup-eof").await?;
                return Ok(SpawnAttempt::Failed {
                    reason: "translator-failed",
                    incarnation: inc,
                    bleed: None,
                });
            }
            Some(Ok(Ok(BoundedLine::OverLimit))) => {
                let inc = worker.teardown("startup-output-limit").await?;
                return Ok(SpawnAttempt::Failed {
                    reason: "output-limit",
                    incarnation: inc,
                    bleed: None,
                });
            }
            Some(Ok(Ok(BoundedLine::Line(raw)))) => match validate_ready_signal(&raw) {
                Ok(ready) => {
                    worker.reported_load_ms = ready.load_ms;
                }
                Err(detail) => {
                    let inc = worker.teardown("ready-misconfigured").await?;
                    return Ok(SpawnAttempt::Failed {
                        reason: "translator-failed",
                        incarnation: inc,
                        bleed: Some(BleedViolation {
                            incarnation_id,
                            expected_ordinal: 0,
                            kind: BleedViolationKind::MisconfiguredRuntime,
                            detail,
                        }),
                    });
                }
            },
        }
    } else {
        worker.startup_load_ms = elapsed_ms(start);
    }

    Ok(SpawnAttempt::Ready(Box::new(worker)))
}

fn validate_ready_signal(raw: &[u8]) -> std::result::Result<BatchReadySignal, String> {
    let text = std::str::from_utf8(raw).map_err(|_| "non-utf8 ready line".to_owned())?;
    let parsed: BatchReadySignal =
        serde_json::from_str(text.trim()).map_err(|_| "invalid ready JSON".to_owned())?;
    if !parsed.ready {
        return Err("worker reported ready=false".to_owned());
    }
    if let Some(slots) = parsed.slot_count
        && slots != 1
    {
        return Err(format!("expected slot_count=1, got {slots}"));
    }
    if parsed.prompt_cache == Some(true) {
        return Err("prompt_cache must be disabled for cue isolation".to_owned());
    }
    Ok(parsed)
}

#[allow(clippy::too_many_lines)]
async fn execute_per_job_loop(
    spec: &PerJobTranslationSpec,
    options: &PerJobRunOptions,
    signal: &mut watch::Receiver<bool>,
    job_start: Instant,
) -> Result<PerJobRunResult> {
    let mut spawn_count = 0_u32;
    let mut restarts_used = 0_u32;
    let mut drained_groups = 0_u32;
    let mut incarnations: Vec<IncarnationReceipt> = Vec::new();
    let mut bleed_violations: Vec<BleedViolation> = Vec::new();
    let mut out_cues: Vec<TranslatedCue> = Vec::with_capacity(spec.cues.len());
    let mut cue_attrs: Vec<CueAttribution> = Vec::with_capacity(spec.cues.len());

    let mut active: Option<ActiveWorker> = None;
    let mut aborted_reason: Option<&'static str> = None;
    let mut cancelled = false;

    for cue in &spec.cues {
        if stopped(signal) {
            cancelled = true;
            break;
        }
        if let Some(reason) = aborted_reason {
            out_cues.push(untranslated(cue.ordinal, reason));
            cue_attrs.push(CueAttribution {
                ordinal: cue.ordinal,
                incarnation_id: None,
                state: "untranslated".to_owned(),
                reason: Some(reason.to_owned()),
                wall_ms: 0,
                output_bytes: 0,
                memo_reused: false,
                bleed_detected: false,
            });
            continue;
        }

        if active.is_none() {
            if spawn_count > 0
                && let Some(assets) = &options.pinned_assets
            {
                match verify_pinned_assets(assets, signal).await? {
                    AssetCheckResult::Cancelled => {
                        cancelled = true;
                        break;
                    }
                    AssetCheckResult::Tampered => {
                        aborted_reason = Some("profile-unavailable");
                        out_cues.push(untranslated(cue.ordinal, "profile-unavailable"));
                        cue_attrs.push(CueAttribution {
                            ordinal: cue.ordinal,
                            incarnation_id: None,
                            state: "untranslated".to_owned(),
                            reason: Some("profile-unavailable".to_owned()),
                            wall_ms: 0,
                            output_bytes: 0,
                            memo_reused: false,
                            bleed_detected: false,
                        });
                        continue;
                    }
                    AssetCheckResult::Valid => {}
                }
            }

            let next_id = spawn_count.saturating_add(1);
            spawn_count = next_id;
            match spawn_worker_incarnation(spec, options, next_id, signal).await? {
                SpawnAttempt::Ready(worker) => {
                    active = Some(*worker);
                }
                SpawnAttempt::Cancelled { incarnation } => {
                    drained_groups = drained_groups.saturating_add(1);
                    incarnations.push(incarnation);
                    cancelled = true;
                    break;
                }
                SpawnAttempt::Failed {
                    reason,
                    incarnation,
                    bleed,
                } => {
                    drained_groups = drained_groups.saturating_add(1);
                    incarnations.push(incarnation);
                    if let Some(v) = bleed {
                        bleed_violations.push(v);
                    }
                    if spawn_count == 1 {
                        let receipt = build_receipt(
                            &spec.job_id,
                            spawn_count,
                            restarts_used,
                            drained_groups,
                            incarnations,
                            cue_attrs,
                            bleed_violations,
                            elapsed_ms(job_start),
                        );
                        return Ok(PerJobRunResult {
                            outcome: BatchTranslationOutcome::Failed(reason),
                            receipt,
                        });
                    }
                    aborted_reason = Some(reason);
                    out_cues.push(untranslated(cue.ordinal, reason));
                    cue_attrs.push(CueAttribution {
                        ordinal: cue.ordinal,
                        incarnation_id: Some(next_id),
                        state: "untranslated".to_owned(),
                        reason: Some(reason.to_owned()),
                        wall_ms: 0,
                        output_bytes: 0,
                        memo_reused: false,
                        bleed_detected: false,
                    });
                    continue;
                }
            }
        }

        let Some(worker) = active.as_mut() else {
            return Err(Error::StorageIntegrity);
        };
        let inc_id = worker.incarnation_id;
        let cue_start = Instant::now();
        let req_id = options.require_request_id.then(|| {
            format!(
                "{}:inc{}:cue{}:{}",
                spec.job_id,
                inc_id,
                cue.ordinal,
                &sha256_hex(cue.prompt.as_bytes())[..12]
            )
        });

        let step = step_cue(worker, cue, req_id.as_deref(), options, spec, signal).await;
        let cue_wall_ms = elapsed_ms(cue_start);

        match step {
            StepOutcome::Translated(translated) => {
                worker.cues_served = worker.cues_served.saturating_add(1);
                let out_len = translated.english.as_ref().map_or(0, String::len);
                out_cues.push(translated);
                cue_attrs.push(CueAttribution {
                    ordinal: cue.ordinal,
                    incarnation_id: Some(inc_id),
                    state: "translated".to_owned(),
                    reason: None,
                    wall_ms: cue_wall_ms,
                    output_bytes: out_len,
                    memo_reused: false,
                    bleed_detected: false,
                });
            }
            StepOutcome::Cancelled => {
                cancelled = true;
                break;
            }
            StepOutcome::Failed {
                cue_reason,
                teardown_reason,
                bleed,
            } => {
                let bleed_flag = bleed.is_some();
                if let Some(v) = bleed {
                    bleed_violations.push(v);
                }
                out_cues.push(untranslated(cue.ordinal, cue_reason));
                cue_attrs.push(CueAttribution {
                    ordinal: cue.ordinal,
                    incarnation_id: Some(inc_id),
                    state: "untranslated".to_owned(),
                    reason: Some(cue_reason.to_owned()),
                    wall_ms: cue_wall_ms,
                    output_bytes: 0,
                    memo_reused: false,
                    bleed_detected: bleed_flag,
                });
                // Immediately kill and drain the faulty/contaminated process group before
                // deciding whether to recover in a fresh incarnation or fail remaining cues.
                if let Some(dead_worker) = active.take() {
                    let inc = dead_worker.teardown(teardown_reason).await?;
                    drained_groups = drained_groups.saturating_add(1);
                    incarnations.push(inc);
                }
                match options.recovery {
                    CrashRecoveryPolicy::FailRemaining => {
                        aborted_reason = Some("translator-failed");
                    }
                    CrashRecoveryPolicy::RestartBounded { max_restarts } => {
                        if restarts_used < max_restarts {
                            restarts_used = restarts_used.saturating_add(1);
                        } else {
                            aborted_reason = Some("translator-failed");
                        }
                    }
                }
            }
        }
    }

    if let Some(worker) = active.take() {
        let reason = if cancelled {
            "cancelled"
        } else {
            "job-complete"
        };
        let inc = worker.teardown(reason).await?;
        drained_groups = drained_groups.saturating_add(1);
        incarnations.push(inc);
    }

    let receipt = build_receipt(
        &spec.job_id,
        spawn_count,
        restarts_used,
        drained_groups,
        incarnations,
        cue_attrs,
        bleed_violations,
        elapsed_ms(job_start),
    );
    if cancelled {
        return Ok(PerJobRunResult {
            outcome: BatchTranslationOutcome::Cancelled,
            receipt,
        });
    }
    Ok(PerJobRunResult {
        outcome: BatchTranslationOutcome::Succeeded(out_cues),
        receipt,
    })
}

enum StepOutcome {
    Translated(TranslatedCue),
    Failed {
        cue_reason: &'static str,
        teardown_reason: &'static str,
        bleed: Option<BleedViolation>,
    },
    Cancelled,
}

async fn step_cue(
    worker: &mut ActiveWorker,
    cue: &BatchCueRequest,
    request_id: Option<&str>,
    options: &PerJobRunOptions,
    spec: &PerJobTranslationSpec,
    signal: &mut watch::Receiver<bool>,
) -> StepOutcome {
    // Reject any unsolicited surplus bytes already queued on stdout before sending this cue.
    if !worker.reader.buffer().is_empty() {
        return StepOutcome::Failed {
            cue_reason: "invalid-output",
            teardown_reason: "unsolicited-stdout-bleed",
            bleed: Some(BleedViolation {
                incarnation_id: worker.incarnation_id,
                expected_ordinal: cue.ordinal,
                kind: BleedViolationKind::UnsolicitedBufferedBytes,
                detail: format!(
                    "{} unsolicited buffered bytes present before cue {}",
                    worker.reader.buffer().len(),
                    cue.ordinal
                ),
            }),
        };
    }

    let wire = WireCueRequest {
        ordinal: cue.ordinal,
        prompt: &cue.prompt,
        request_id,
        reset_context: options.require_request_id.then_some(true),
    };
    let Ok(mut req_line) = serde_json::to_string(&wire) else {
        return StepOutcome::Failed {
            cue_reason: "translator-failed",
            teardown_reason: "serialize-failed",
            bleed: None,
        };
    };
    if req_line.contains('\n') || req_line.contains('\r') {
        return StepOutcome::Failed {
            cue_reason: "translator-failed",
            teardown_reason: "wire-framing-error",
            bleed: None,
        };
    }
    req_line.push('\n');

    let max_bytes = usize::try_from(spec.output_bytes).unwrap_or(MAX_LINE_BYTES);
    let deadline = Duration::from_millis(spec.cue_deadline_ms);
    let exchange = async {
        worker.stdin.write_all(req_line.as_bytes()).await?;
        worker.stdin.flush().await?;
        read_bounded_line(&mut worker.reader, max_bytes).await
    };

    let res = tokio::select! {
        timed = tokio::time::timeout(deadline, exchange) => Some(timed),
        _ = signal.changed() => None,
    };

    match res {
        None => StepOutcome::Cancelled,
        Some(Err(_)) => StepOutcome::Failed {
            cue_reason: "deadline",
            teardown_reason: "cue-deadline",
            bleed: None,
        },
        Some(Ok(Err(_))) => StepOutcome::Failed {
            cue_reason: "translator-failed",
            teardown_reason: "pipe-io-error",
            bleed: None,
        },
        Some(Ok(Ok(BoundedLine::Eof))) => StepOutcome::Failed {
            cue_reason: "translator-failed",
            teardown_reason: "worker-eof",
            bleed: None,
        },
        Some(Ok(Ok(BoundedLine::OverLimit))) => StepOutcome::Failed {
            cue_reason: "output-limit",
            teardown_reason: "cue-output-limit",
            bleed: None,
        },
        Some(Ok(Ok(BoundedLine::Line(raw)))) => {
            match parse_cue_reply(&raw, cue.ordinal, request_id, worker.incarnation_id) {
                Ok(translated) => StepOutcome::Translated(translated),
                Err((reason, bleed)) => StepOutcome::Failed {
                    cue_reason: reason,
                    teardown_reason: if bleed.is_some() {
                        "boundary-bleed-violation"
                    } else {
                        "invalid-cue-reply"
                    },
                    bleed,
                },
            }
        }
    }
}

pub(crate) enum BoundedLine {
    Eof,
    Line(Vec<u8>),
    OverLimit,
}

/// Read a single `\n`-terminated line without ever buffering more than `max_bytes`.
pub(crate) async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<BoundedLine> {
    let mut out = Vec::new();
    loop {
        let buf = reader.fill_buf().await?;
        if buf.is_empty() {
            if out.is_empty() {
                return Ok(BoundedLine::Eof);
            }
            return Ok(BoundedLine::Line(out));
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if out.len().saturating_add(take) > max_bytes {
                reader.consume(take);
                return Ok(BoundedLine::OverLimit);
            }
            out.extend_from_slice(&buf[..take]);
            reader.consume(take);
            return Ok(BoundedLine::Line(out));
        }
        if out.len().saturating_add(buf.len()) > max_bytes {
            let len = buf.len();
            reader.consume(len);
            return Ok(BoundedLine::OverLimit);
        }
        out.extend_from_slice(buf);
        let len = buf.len();
        reader.consume(len);
    }
}

fn parse_cue_reply(
    raw: &[u8],
    expected_ordinal: u32,
    expected_request_id: Option<&str>,
    incarnation_id: u32,
) -> std::result::Result<TranslatedCue, (&'static str, Option<BleedViolation>)> {
    let text = std::str::from_utf8(raw).map_err(|_| ("invalid-output", None))?;
    let parsed: BatchCueResponse =
        serde_json::from_str(text.trim()).map_err(|_| ("invalid-output", None))?;
    if parsed.ordinal != expected_ordinal {
        return Err((
            "invalid-output",
            Some(BleedViolation {
                incarnation_id,
                expected_ordinal,
                kind: BleedViolationKind::OrdinalMismatch,
                detail: format!(
                    "expected ordinal {expected_ordinal}, got {}",
                    parsed.ordinal
                ),
            }),
        ));
    }
    if let Some(expected_id) = expected_request_id {
        match parsed.request_id.as_deref() {
            None => {
                return Err((
                    "invalid-output",
                    Some(BleedViolation {
                        incarnation_id,
                        expected_ordinal,
                        kind: BleedViolationKind::MissingRequestId,
                        detail: format!("missing required request_id {expected_id}"),
                    }),
                ));
            }
            Some(actual) if actual != expected_id => {
                return Err((
                    "invalid-output",
                    Some(BleedViolation {
                        incarnation_id,
                        expected_ordinal,
                        kind: BleedViolationKind::RequestIdMismatch,
                        detail: format!("expected request_id {expected_id}, got {actual}"),
                    }),
                ));
            }
            Some(_) => {}
        }
    }
    if parsed.error.is_some() {
        return Err(("translator-failed", None));
    }
    let Some(body) = parsed.text else {
        return Err(("empty-output", None));
    };
    let clean = completion_text(body.as_bytes()).map_err(|reason| (reason, None))?;
    Ok(TranslatedCue {
        ordinal: expected_ordinal,
        state: "translated".to_owned(),
        english: Some(clean),
        reason: None,
    })
}

fn untranslated(ordinal: u32, reason: &str) -> TranslatedCue {
    TranslatedCue {
        ordinal,
        state: "untranslated".to_owned(),
        english: None,
        reason: Some(reason.to_owned()),
    }
}

#[allow(clippy::cast_precision_loss, clippy::too_many_arguments)]
fn build_receipt(
    job_id: &str,
    spawn_count: u32,
    restarts_used: u32,
    drained_groups: u32,
    incarnations: Vec<IncarnationReceipt>,
    cues: Vec<CueAttribution>,
    bleed_violations: Vec<BleedViolation>,
    total_wall_ms: u64,
) -> PerJobRunReceipt {
    let cue_count = u32::try_from(cues.len()).unwrap_or(u32::MAX);
    let translated_count =
        u32::try_from(cues.iter().filter(|c| c.state == "translated").count()).unwrap_or(u32::MAX);
    let untranslated_count = cue_count.saturating_sub(translated_count);
    let total_startup_load_ms: u64 = incarnations
        .iter()
        .map(|inc| inc.reported_load_ms.unwrap_or(inc.startup_load_ms))
        .fold(0_u64, u64::saturating_add);
    let total_inference_ms: u64 = cues
        .iter()
        .map(|c| c.wall_ms)
        .fold(0_u64, u64::saturating_add);
    let effective_total_ms =
        total_wall_ms.max(total_startup_load_ms.saturating_add(total_inference_ms));
    let per_job_mean_cue_ms = if cue_count > 0 {
        effective_total_ms as f64 / f64::from(cue_count)
    } else {
        0.0
    };
    let per_job_load_share = if effective_total_ms > 0 {
        (total_startup_load_ms as f64 / effective_total_ms as f64).min(1.0)
    } else {
        0.0
    };
    let non_memo_cues = u64::try_from(cues.iter().filter(|c| !c.memo_reused).count()).unwrap_or(0);
    let single_load_ms = incarnations
        .first()
        .map_or(0, |inc| inc.reported_load_ms.unwrap_or(inc.startup_load_ms));
    let estimated_per_cue_total_ms = non_memo_cues
        .saturating_mul(single_load_ms)
        .saturating_add(total_inference_ms);
    let amortized_speedup_ratio = if effective_total_ms > 0 && estimated_per_cue_total_ms > 0 {
        estimated_per_cue_total_ms as f64 / effective_total_ms as f64
    } else {
        1.0
    };
    PerJobRunReceipt {
        job_id: job_id.to_owned(),
        spawn_count,
        restarts_used,
        drained_groups,
        incarnations,
        cues,
        bleed_violations,
        amortization: LoadAmortizationSummary {
            cue_count,
            translated_count,
            untranslated_count,
            total_wall_ms: effective_total_ms,
            total_startup_load_ms,
            total_inference_ms,
            per_job_mean_cue_ms,
            per_job_load_share,
            estimated_per_cue_total_ms,
            amortized_speedup_ratio,
        },
    }
}

pub(crate) fn elapsed_ms(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

pub(crate) struct WrappedCommand(tokio::process::Command);

impl WrappedCommand {
    pub(crate) fn take_std_or_self(&mut self) -> tokio::process::Command {
        std::mem::replace(&mut self.0, tokio::process::Command::new("unused"))
    }
}

fn build_batch_command(spec: &PerJobTranslationSpec) -> Result<WrappedCommand> {
    let mut cmd = sandbox::command(
        &spec.executable,
        &SandboxRole::Worker {
            scratch: spec.scratch_dir.clone(),
            single_process: true,
        },
    )?;
    cmd.env_clear()
        .current_dir(&spec.scratch_dir)
        .env("OMP_WAIT_POLICY", "PASSIVE")
        .args(&spec.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SystemRoot") {
        cmd.env("SystemRoot", root);
    }
    for (k, v) in &spec.env_overrides {
        cmd.env(k, v);
    }
    Ok(WrappedCommand(cmd))
}

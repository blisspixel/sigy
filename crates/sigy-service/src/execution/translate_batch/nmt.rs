//! Small NMT X-to-English profile class and line-aligned contained runner (#86 Lever 2).
//!
//! Models a dedicated X-to-English neural machine translation profile (such as Firefox
//! Translations `translator-cli`) alongside target-aware LLM profiles, never replacing them:
//! - Strictly X-to-English (`target == "en"`, single declared source language `!= "en"`).
//! - Every bundle file (runtime directory, model, vocabularies, optional lexical shortlist,
//!   and optional quality-estimator model) is hashed locally by sigy at profile creation and
//!   re-verified before spawn.
//! - Optional upstream registry model hash (`uncompressedHash`) is verified against the local
//!   SHA-256 digest at profile creation.
//! - One cue per line over private stdin/stdout pipes with strict line-count verification:
//!   any line-count mismatch refuses the batch instead of inventing alignment.
//! - Optional quality-estimator output is stored strictly as a labeled diagnostic, never as a
//!   quality claim.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use processkit::ProcessGroupOptions;
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::watch,
};

use super::{
    BatchTranslationOutcome, MAX_ENGLISH_BYTES, MAX_LINE_BYTES, MAX_TRANSLATION_CUES,
    WrappedCommand, elapsed_ms, untranslated, validate_no_tcp_args,
};
use crate::{
    Error, Result,
    execution::{
        files::{hash_file, runtime_manifest},
        local::{GroupSnapshot, blocking, contained, drain, prepare_scratch, stopped},
        sandbox::{self, SandboxRole},
        translate::completion_text,
    },
    recognition::{
        MAX_PROFILE_PATH_BYTES, MAX_WORKER_MEMORY, MAX_WORKER_THREADS, MIN_WORKER_DEADLINE_MS,
        MIN_WORKER_MEMORY, is_sha256, sha256_hex,
    },
    storage::validate_key,
    translation::{DEFAULT_TARGET, MAX_CUE_DEADLINE_MS, TranslatedCue, canonical_languages},
};

pub const FIREFOX_TRANSLATIONS_CLI: &str = "firefox-translations-cli-v1";
pub const NMT_X_TO_EN_LINE_V1: &str = "nmt-x-to-en-line-v1";
pub const NMT_QE_DIAGNOSTIC_LABEL: &str = "unverified-nmt-qe-diagnostic";
pub const MAX_NMT_MODEL_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_NMT_AUX_FILE_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_NMT_BATCH_OUTPUT_BYTES: u64 = 1024 * 1024;

/// One locally hashed NMT bundle file (model, vocabulary, shortlist, or optional QE model).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedAssetFile {
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
}

impl PinnedAssetFile {
    fn validate(&self, max_bytes: u64) -> bool {
        valid_abs_path(&self.path)
            && is_sha256(&self.sha256)
            && (1..=max_bytes).contains(&self.bytes)
    }

    fn verify(&self, max_bytes: u64, stop: &AtomicBool) -> Result<bool> {
        let (sha, bytes) = hash_file(Path::new(&self.path), max_bytes, stop)?;
        Ok(sha == self.sha256 && bytes == self.bytes)
    }
}

/// Inputs for hashing an immutable small NMT X-to-English profile from local files.
#[derive(Debug, Clone)]
pub struct NmtProfileDraft<'a> {
    pub id: &'a str,
    pub runtime_dir: &'a Path,
    pub executable: &'a str,
    pub source_language: &'a str,
    pub model_path: &'a Path,
    /// Optional 64-hex-digit registry hash checked against the locally computed SHA-256.
    pub expected_registry_model_sha256: Option<&'a str>,
    pub vocab_paths: Vec<&'a Path>,
    pub shortlist_path: Option<&'a Path>,
    pub quality_estimator_path: Option<&'a Path>,
    pub engine_commit: Option<&'a str>,
    pub license_notice: &'a str,
    pub threads: u32,
    pub memory_bytes: u64,
    pub cue_deadline_ms: u64,
}

/// Immutable small NMT X-to-English translation profile.
///
/// Paths locate files on disk; `profile_sha256` covers only canonical metadata and file hashes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NmtProfile {
    pub id: String,
    pub engine: String,
    pub template: String,
    pub source_language: String,
    pub target: String,
    pub runtime_dir: String,
    pub executable: String,
    pub runtime_sha256: String,
    pub runtime_files: u32,
    pub runtime_bytes: u64,
    pub model: PinnedAssetFile,
    pub registry_model_hash_verified: bool,
    pub vocab_files: Vec<PinnedAssetFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortlist: Option<PinnedAssetFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_estimator: Option<PinnedAssetFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_commit: Option<String>,
    pub license_notice: String,
    pub threads: u32,
    pub memory_bytes: u64,
    pub cue_deadline_ms: u64,
    pub profile_sha256: String,
}

impl NmtProfile {
    /// Deterministic path-independent profile identity hash covering every pinned asset digest.
    ///
    /// # Errors
    /// Fails only if canonical JSON serialization fails.
    pub fn identity(&self) -> Result<String> {
        let vocab_hashes: Vec<(&str, u64)> = self
            .vocab_files
            .iter()
            .map(|v| (v.sha256.as_str(), v.bytes))
            .collect();
        let shortlist_hash = self
            .shortlist
            .as_ref()
            .map(|s| (s.sha256.as_str(), s.bytes));
        let qe_hash = self
            .quality_estimator
            .as_ref()
            .map(|q| (q.sha256.as_str(), q.bytes));
        Ok(sha256_hex(&serde_json::to_vec(&(
            "sigy-nmt-profile-v1",
            &self.engine,
            &self.template,
            &self.source_language,
            &self.target,
            &self.executable,
            &self.runtime_sha256,
            self.runtime_files,
            self.runtime_bytes,
            (&self.model.sha256, self.model.bytes),
            &vocab_hashes,
            shortlist_hash,
            qe_hash,
            self.threads,
            self.memory_bytes,
            self.cue_deadline_ms,
        ))?))
    }

    /// Validate strict X-to-English constraints, asset bounds, and derived identity hash.
    ///
    /// # Errors
    /// Refuses non-English targets, `en` source, missing/invalid hashes, or tampered identity.
    pub fn validate(&self) -> Result<()> {
        validate_key(&self.id, "nmt profile")?;
        let invalid = Error::InvalidInput("nmt translation profile");
        let source_ok = canonical_single_source(&self.source_language)
            .is_ok_and(|c| c == self.source_language && c != DEFAULT_TARGET);
        let executable_ok = !self.executable.is_empty()
            && self.executable.len() <= 128
            && !matches!(self.executable.as_str(), "." | "..")
            && !self
                .executable
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'));
        let commit_ok = self.engine_commit.as_deref().is_none_or(|c| {
            (7..=64).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_hexdigit())
        });
        let license_ok = !self.license_notice.trim().is_empty()
            && self.license_notice.len() <= 128
            && !self.license_notice.chars().any(char::is_control);
        let vocab_ok = (1..=2).contains(&self.vocab_files.len())
            && self
                .vocab_files
                .iter()
                .all(|v| v.validate(MAX_NMT_AUX_FILE_BYTES));
        let shortlist_ok = self
            .shortlist
            .as_ref()
            .is_none_or(|s| s.validate(MAX_NMT_AUX_FILE_BYTES));
        let qe_ok = self
            .quality_estimator
            .as_ref()
            .is_none_or(|q| q.validate(MAX_NMT_AUX_FILE_BYTES));

        if self.engine != FIREFOX_TRANSLATIONS_CLI
            || self.template != NMT_X_TO_EN_LINE_V1
            || !source_ok
            || self.target != DEFAULT_TARGET
            || !valid_abs_path(&self.runtime_dir)
            || !executable_ok
            || !is_sha256(&self.runtime_sha256)
            || !(1..=256).contains(&self.runtime_files)
            || !(1..=1024 * 1024 * 1024).contains(&self.runtime_bytes)
            || !self.model.validate(MAX_NMT_MODEL_BYTES)
            || !vocab_ok
            || !shortlist_ok
            || !qe_ok
            || !commit_ok
            || !license_ok
            || !(1..=MAX_WORKER_THREADS).contains(&self.threads)
            || !(MIN_WORKER_MEMORY..=MAX_WORKER_MEMORY).contains(&self.memory_bytes)
            || !(MIN_WORKER_DEADLINE_MS..=MAX_CUE_DEADLINE_MS).contains(&self.cue_deadline_ms)
        {
            return Err(invalid);
        }
        if self.identity()? != self.profile_sha256 {
            return Err(invalid);
        }
        Ok(())
    }

    /// Re-hash every pinned asset on disk (runtime, model, vocabs, shortlist, QE).
    ///
    /// # Errors
    /// Fails closed on I/O, symlink, or cancellation faults while hashing.
    pub fn verify_assets(&self, stop: &AtomicBool) -> Result<bool> {
        let runtime = runtime_manifest(Path::new(&self.runtime_dir), &self.executable, stop)?;
        if runtime.sha256 != self.runtime_sha256
            || runtime.files != self.runtime_files
            || runtime.bytes != self.runtime_bytes
        {
            return Ok(false);
        }
        if !self.model.verify(MAX_NMT_MODEL_BYTES, stop)? {
            return Ok(false);
        }
        for vocab in &self.vocab_files {
            if !vocab.verify(MAX_NMT_AUX_FILE_BYTES, stop)? {
                return Ok(false);
            }
        }
        if let Some(shortlist) = &self.shortlist
            && !shortlist.verify(MAX_NMT_AUX_FILE_BYTES, stop)?
        {
            return Ok(false);
        }
        if let Some(qe) = &self.quality_estimator
            && !qe.verify(MAX_NMT_AUX_FILE_BYTES, stop)?
        {
            return Ok(false);
        }
        Ok(true)
    }
}

/// Hash a local Firefox Translations NMT bundle into an immutable X-to-English profile.
///
/// Checks the optional registry model hash against the locally computed SHA-256 and hashes
/// every runtime, model, vocabulary, shortlist, and optional QE file directly.
///
/// # Errors
/// Refuses missing/symlink/oversized files, mismatched registry hashes, or invalid bounds.
pub fn describe_nmt_profile(draft: &NmtProfileDraft<'_>) -> Result<NmtProfile> {
    let never = AtomicBool::new(false);
    let source_language = canonical_single_source(draft.source_language)?;
    if source_language == DEFAULT_TARGET {
        return Err(Error::InvalidInput("nmt source language cannot be en"));
    }
    if !(1..=2).contains(&draft.vocab_paths.len()) {
        return Err(Error::InvalidInput(
            "nmt profile requires 1 or 2 vocab files",
        ));
    }
    let runtime = runtime_manifest(draft.runtime_dir, draft.executable, &never)?;
    let (model_sha256, model_bytes) = hash_file(draft.model_path, MAX_NMT_MODEL_BYTES, &never)?;
    let registry_model_hash_verified = match draft.expected_registry_model_sha256 {
        Some(expected) => {
            let norm = expected.trim().to_ascii_lowercase();
            if !is_sha256(&norm) || norm != model_sha256 {
                return Err(Error::InvalidInput("nmt registry model hash mismatch"));
            }
            true
        }
        None => false,
    };
    let model = PinnedAssetFile {
        path: path_text(draft.model_path)?,
        sha256: model_sha256,
        bytes: model_bytes,
    };
    let mut vocab_files = Vec::with_capacity(draft.vocab_paths.len());
    for vpath in &draft.vocab_paths {
        let (sha, bytes) = hash_file(vpath, MAX_NMT_AUX_FILE_BYTES, &never)?;
        vocab_files.push(PinnedAssetFile {
            path: path_text(vpath)?,
            sha256: sha,
            bytes,
        });
    }
    let shortlist = match draft.shortlist_path {
        Some(spath) => {
            let (sha, bytes) = hash_file(spath, MAX_NMT_AUX_FILE_BYTES, &never)?;
            Some(PinnedAssetFile {
                path: path_text(spath)?,
                sha256: sha,
                bytes,
            })
        }
        None => None,
    };
    let quality_estimator = match draft.quality_estimator_path {
        Some(qpath) => {
            let (sha, bytes) = hash_file(qpath, MAX_NMT_AUX_FILE_BYTES, &never)?;
            Some(PinnedAssetFile {
                path: path_text(qpath)?,
                sha256: sha,
                bytes,
            })
        }
        None => None,
    };
    let mut profile = NmtProfile {
        id: draft.id.to_owned(),
        engine: FIREFOX_TRANSLATIONS_CLI.to_owned(),
        template: NMT_X_TO_EN_LINE_V1.to_owned(),
        source_language,
        target: DEFAULT_TARGET.to_owned(),
        runtime_dir: path_text(draft.runtime_dir)?,
        executable: draft.executable.to_owned(),
        runtime_sha256: runtime.sha256,
        runtime_files: runtime.files,
        runtime_bytes: runtime.bytes,
        model,
        registry_model_hash_verified,
        vocab_files,
        shortlist,
        quality_estimator,
        engine_commit: draft.engine_commit.map(str::to_owned),
        license_notice: draft.license_notice.to_owned(),
        threads: draft.threads,
        memory_bytes: draft.memory_bytes,
        cue_deadline_ms: draft.cue_deadline_ms,
        profile_sha256: String::new(),
    };
    profile.profile_sha256 = profile.identity()?;
    profile.validate()?;
    Ok(profile)
}

/// Optional quality-estimator output stored strictly as a labeled diagnostic, never as quality.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NmtQualityDiagnostic {
    pub ordinal: u32,
    pub score: f64,
    pub label: String,
    pub not_a_quality_claim: bool,
}

impl NmtQualityDiagnostic {
    /// Construct a validated diagnostic entry, refusing non-finite scores.
    ///
    /// # Errors
    /// Refuses NaN or infinite QE scores.
    pub fn new(ordinal: u32, score: f64) -> Result<Self> {
        if !score.is_finite() {
            return Err(Error::InvalidInput("nmt quality diagnostic score"));
        }
        Ok(Self {
            ordinal,
            score,
            label: NMT_QE_DIAGNOSTIC_LABEL.to_owned(),
            not_a_quality_claim: true,
        })
    }
}

/// One source cue submitted to the NMT X-to-English line-batch runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NmtCueInput {
    pub ordinal: u32,
    pub text: String,
}

/// Specification for one contained line-aligned NMT job (`max_processes = 1`).
#[derive(Debug, Clone)]
pub struct NmtBatchRequest {
    pub job_id: String,
    pub profile: NmtProfile,
    pub detected_source_language: Option<String>,
    pub target: String,
    pub args: Vec<String>,
    pub scratch_dir: PathBuf,
    pub env_overrides: Vec<(String, String)>,
    pub cues: Vec<NmtCueInput>,
    /// Optional scratch-relative filename where a worker may write one finite QE float per line.
    pub qe_sidecar_filename: Option<String>,
}

/// Receipt and outcome of one contained small-NMT batch job.
#[derive(Debug, Clone, PartialEq)]
pub struct NmtBatchResult {
    pub outcome: BatchTranslationOutcome,
    pub spawn_count: u32,
    pub drained_groups: u32,
    pub wall_ms: u64,
    pub peak_memory_bytes: Option<u64>,
    pub cpu_time_us: Option<u64>,
    pub mechanism: Option<String>,
    pub line_count_matched: bool,
    pub qe_diagnostics: Vec<NmtQualityDiagnostic>,
    pub unqualified_machine_translation: bool,
}

/// Collapse embedded line breaks inside one cue so stdin maintains a strict 1-cue-per-line frame.
#[must_use]
pub fn sanitize_line_cue(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = false;
    for ch in text.chars() {
        if matches!(ch, '\n' | '\r') {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out.trim().to_owned()
}

/// Run one contained line-aligned X-to-English NMT batch job (`max_processes = 1`).
///
/// Enforces X-to-English target, source-language gate, full-bundle asset re-hashing, strict
/// 1-line-per-cue framing with exact output line-count verification (refusing misaligned output
/// rather than shifting cues), bounded stdout reading, cancellation, and empty-group drain.
///
/// # Errors
/// Fails closed on invalid specs/profiles, unprovable process-group drain, or sandbox refusal.
#[allow(clippy::too_many_lines)]
pub async fn run_nmt_line_batch(
    req: &NmtBatchRequest,
    mut signal: watch::Receiver<bool>,
) -> Result<NmtBatchResult> {
    let start = Instant::now();
    req.profile.validate()?;
    validate_no_tcp_args(&req.args)?;
    if req.job_id.trim().is_empty()
        || req.job_id.chars().any(char::is_control)
        || req.cues.is_empty()
        || req.cues.len() > MAX_TRANSLATION_CUES
    {
        return Err(Error::InvalidInput("nmt batch request bounds"));
    }
    if req.target != DEFAULT_TARGET {
        return Err(Error::InvalidInput("nmt profile supports target en only"));
    }
    if let Some(name) = &req.qe_sidecar_filename
        && (name.is_empty()
            || name.len() > 64
            || name.contains('/')
            || name.contains('\\')
            || name.contains("..")
            || name.chars().any(char::is_control))
    {
        return Err(Error::InvalidInput("nmt qe sidecar filename"));
    }
    for (idx, cue) in req.cues.iter().enumerate() {
        if u32::try_from(idx).ok() != Some(cue.ordinal)
            || cue.text.is_empty()
            || cue.text.len() > MAX_LINE_BYTES
            || cue.text.contains('\0')
        {
            return Err(Error::InvalidInput("nmt cue ordinal or text"));
        }
    }

    // Source-language pre-gate (Decision 0041 parity: no process spawned when skipped).
    let skip_reason = match req.detected_source_language.as_deref() {
        Some(code) if code.eq_ignore_ascii_case(DEFAULT_TARGET) => Some("source-english"),
        Some(code) if !code.eq_ignore_ascii_case(&req.profile.source_language) => {
            Some("unsupported-language")
        }
        _ => None,
    };
    if let Some(reason) = skip_reason {
        let cues = req
            .cues
            .iter()
            .map(|c| untranslated(c.ordinal, reason))
            .collect();
        return Ok(NmtBatchResult {
            outcome: BatchTranslationOutcome::Succeeded(cues),
            spawn_count: 0,
            drained_groups: 0,
            wall_ms: elapsed_ms(start),
            peak_memory_bytes: None,
            cpu_time_us: None,
            mechanism: None,
            line_count_matched: true,
            qe_diagnostics: Vec::new(),
            unqualified_machine_translation: true,
        });
    }

    // Re-hash every pinned NMT bundle file off the async runtime before spawning.
    let stop = Arc::new(AtomicBool::new(false));
    let profile_check = req.profile.clone();
    let verified = blocking(&stop, &mut signal, move |stop| {
        profile_check.verify_assets(stop)
    })
    .await?;
    if stop.load(Ordering::Acquire) || stopped(&signal) {
        return Ok(NmtBatchResult {
            outcome: BatchTranslationOutcome::Cancelled,
            spawn_count: 0,
            drained_groups: 0,
            wall_ms: elapsed_ms(start),
            peak_memory_bytes: None,
            cpu_time_us: None,
            mechanism: None,
            line_count_matched: false,
            qe_diagnostics: Vec::new(),
            unqualified_machine_translation: true,
        });
    }
    if !matches!(verified, Ok(true)) {
        return Ok(NmtBatchResult {
            outcome: BatchTranslationOutcome::Failed("profile-unavailable"),
            spawn_count: 0,
            drained_groups: 0,
            wall_ms: elapsed_ms(start),
            peak_memory_bytes: None,
            cpu_time_us: None,
            mechanism: None,
            line_count_matched: false,
            qe_diagnostics: Vec::new(),
            unqualified_machine_translation: true,
        });
    }

    prepare_scratch(&req.scratch_dir)?;
    let res = execute_nmt_process(req, &mut signal, start).await;
    let _ = std::fs::remove_dir_all(&req.scratch_dir);
    res
}

#[allow(clippy::too_many_lines)]
async fn execute_nmt_process(
    req: &NmtBatchRequest,
    signal: &mut watch::Receiver<bool>,
    start: Instant,
) -> Result<NmtBatchResult> {
    let group = contained(
        &ProcessGroupOptions::default()
            .max_processes(1)
            .max_memory(req.profile.memory_bytes)
            .cpu_quota(f64::from(req.profile.threads)),
    )?;
    let exe_path = Path::new(&req.profile.runtime_dir).join(&req.profile.executable);
    let mut cmd = sandbox::command(
        &exe_path,
        &SandboxRole::Worker {
            scratch: req.scratch_dir.clone(),
            single_process: true,
        },
    )?;
    cmd.env_clear()
        .current_dir(&req.scratch_dir)
        .env("OMP_WAIT_POLICY", "PASSIVE")
        .args(&req.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SystemRoot") {
        cmd.env("SystemRoot", root);
    }
    for (k, v) in &req.env_overrides {
        cmd.env(k, v);
    }
    let mut wrapped = WrappedCommand(cmd);
    let Ok(mut child) = group.spawn(wrapped.take_std_or_self()) else {
        let snapshot = drain(&group).await?;
        return Ok(nmt_failed_result("translator-failed", start, snapshot));
    };
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = group.kill_all();
        let _ = child.wait().await;
        let snapshot = drain(&group).await?;
        return Ok(nmt_failed_result("translator-failed", start, snapshot));
    };

    let mut payload = String::new();
    for cue in &req.cues {
        let line = sanitize_line_cue(&cue.text);
        if line.is_empty() {
            payload.push(' ');
        } else {
            payload.push_str(&line);
        }
        payload.push('\n');
    }

    let max_bytes = u64::try_from(req.cues.len())
        .unwrap_or(MAX_TRANSLATION_CUES as u64)
        .saturating_mul(MAX_ENGLISH_BYTES as u64)
        .min(MAX_NMT_BATCH_OUTPUT_BYTES);
    let total_deadline_ms = req
        .profile
        .cue_deadline_ms
        .saturating_mul(u64::try_from(req.cues.len()).unwrap_or(1))
        .min(MAX_CUE_DEADLINE_MS);

    let io_task = async {
        stdin.write_all(payload.as_bytes()).await?;
        stdin.shutdown().await?;
        drop(stdin);
        let mut bytes = Vec::new();
        stdout
            .take(max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .await?;
        let status = child.wait().await?;
        Ok::<_, std::io::Error>((bytes, status))
    };

    let io_res = tokio::select! {
        timed = tokio::time::timeout(Duration::from_millis(total_deadline_ms), io_task) => Some(timed),
        _ = signal.changed() => None,
    };

    let _ = group.kill_all();
    let _ = child.wait().await;
    let snapshot = drain(&group).await?;

    let qe_diagnostics = req
        .qe_sidecar_filename
        .as_deref()
        .map_or_default(|name| read_qe_sidecar(&req.scratch_dir.join(name), req.cues.len()));

    let Some(timed) = io_res else {
        return Ok(NmtBatchResult {
            outcome: BatchTranslationOutcome::Cancelled,
            spawn_count: 1,
            drained_groups: 1,
            wall_ms: elapsed_ms(start),
            peak_memory_bytes: snapshot.peak_memory_bytes,
            cpu_time_us: snapshot.cpu_time_us,
            mechanism: Some(snapshot.mechanism.to_owned()),
            line_count_matched: false,
            qe_diagnostics: Vec::new(),
            unqualified_machine_translation: true,
        });
    };

    match timed {
        Err(_) => Ok(NmtBatchResult {
            outcome: BatchTranslationOutcome::Succeeded(
                req.cues
                    .iter()
                    .map(|c| untranslated(c.ordinal, "deadline"))
                    .collect(),
            ),
            spawn_count: 1,
            drained_groups: 1,
            wall_ms: elapsed_ms(start),
            peak_memory_bytes: snapshot.peak_memory_bytes,
            cpu_time_us: snapshot.cpu_time_us,
            mechanism: Some(snapshot.mechanism.to_owned()),
            line_count_matched: false,
            qe_diagnostics: Vec::new(),
            unqualified_machine_translation: true,
        }),
        Ok(Err(_)) => Ok(nmt_failed_result("translator-failed", start, snapshot)),
        Ok(Ok((bytes, status))) => {
            if bytes.len() as u64 > max_bytes {
                return Ok(NmtBatchResult {
                    outcome: BatchTranslationOutcome::Succeeded(
                        req.cues
                            .iter()
                            .map(|c| untranslated(c.ordinal, "output-limit"))
                            .collect(),
                    ),
                    spawn_count: 1,
                    drained_groups: 1,
                    wall_ms: elapsed_ms(start),
                    peak_memory_bytes: snapshot.peak_memory_bytes,
                    cpu_time_us: snapshot.cpu_time_us,
                    mechanism: Some(snapshot.mechanism.to_owned()),
                    line_count_matched: false,
                    qe_diagnostics: Vec::new(),
                    unqualified_machine_translation: true,
                });
            }
            if !status.success() {
                return Ok(nmt_failed_result("translator-failed", start, snapshot));
            }
            let Ok(text) = std::str::from_utf8(&bytes) else {
                return Ok(NmtBatchResult {
                    outcome: BatchTranslationOutcome::Succeeded(
                        req.cues
                            .iter()
                            .map(|c| untranslated(c.ordinal, "invalid-output"))
                            .collect(),
                    ),
                    spawn_count: 1,
                    drained_groups: 1,
                    wall_ms: elapsed_ms(start),
                    peak_memory_bytes: snapshot.peak_memory_bytes,
                    cpu_time_us: snapshot.cpu_time_us,
                    mechanism: Some(snapshot.mechanism.to_owned()),
                    line_count_matched: false,
                    qe_diagnostics: Vec::new(),
                    unqualified_machine_translation: true,
                });
            };
            let trimmed_trailing = text.strip_suffix('\n').unwrap_or(text);
            let lines: Vec<&str> = trimmed_trailing
                .split('\n')
                .map(|l| l.strip_suffix('\r').unwrap_or(l))
                .collect();
            if lines.len() != req.cues.len() {
                // Strict 1:1 cue mapping: never shift misaligned lines across cues.
                let refused = req
                    .cues
                    .iter()
                    .map(|c| untranslated(c.ordinal, "line-count-mismatch"))
                    .collect();
                return Ok(NmtBatchResult {
                    outcome: BatchTranslationOutcome::Succeeded(refused),
                    spawn_count: 1,
                    drained_groups: 1,
                    wall_ms: elapsed_ms(start),
                    peak_memory_bytes: snapshot.peak_memory_bytes,
                    cpu_time_us: snapshot.cpu_time_us,
                    mechanism: Some(snapshot.mechanism.to_owned()),
                    line_count_matched: false,
                    qe_diagnostics: Vec::new(),
                    unqualified_machine_translation: true,
                });
            }
            let mut out_cues = Vec::with_capacity(req.cues.len());
            for (cue, line) in req.cues.iter().zip(lines) {
                match completion_text(line.as_bytes()) {
                    Ok(english) => out_cues.push(TranslatedCue {
                        ordinal: cue.ordinal,
                        state: "translated".to_owned(),
                        english: Some(english),
                        reason: None,
                    }),
                    Err(reason) => out_cues.push(untranslated(cue.ordinal, reason)),
                }
            }
            Ok(NmtBatchResult {
                outcome: BatchTranslationOutcome::Succeeded(out_cues),
                spawn_count: 1,
                drained_groups: 1,
                wall_ms: elapsed_ms(start),
                peak_memory_bytes: snapshot.peak_memory_bytes,
                cpu_time_us: snapshot.cpu_time_us,
                mechanism: Some(snapshot.mechanism.to_owned()),
                line_count_matched: true,
                qe_diagnostics,
                unqualified_machine_translation: true,
            })
        }
    }
}

fn read_qe_sidecar(path: &Path, expected_len: usize) -> Vec<NmtQualityDiagnostic> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    if raw.len() > 32 * 1024 {
        return Vec::new();
    }
    let mut diagnostics = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        if idx >= expected_len {
            break;
        }
        if let Ok(score) = line.trim().parse::<f64>()
            && let Ok(ord) = u32::try_from(idx)
            && let Ok(diag) = NmtQualityDiagnostic::new(ord, score)
        {
            diagnostics.push(diag);
        }
    }
    diagnostics
}

fn nmt_failed_result(
    reason: &'static str,
    start: Instant,
    snapshot: GroupSnapshot,
) -> NmtBatchResult {
    NmtBatchResult {
        outcome: BatchTranslationOutcome::Failed(reason),
        spawn_count: 1,
        drained_groups: 1,
        wall_ms: elapsed_ms(start),
        peak_memory_bytes: snapshot.peak_memory_bytes,
        cpu_time_us: snapshot.cpu_time_us,
        mechanism: Some(snapshot.mechanism.to_owned()),
        line_count_matched: false,
        qe_diagnostics: Vec::new(),
        unqualified_machine_translation: true,
    }
}

fn canonical_single_source(raw: &str) -> Result<String> {
    let canon = canonical_languages(raw)?;
    if canon.contains(',') {
        return Err(Error::InvalidInput(
            "nmt profile declares one source language",
        ));
    }
    Ok(canon)
}

fn path_text(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or(Error::InvalidInput("profile path is not valid Unicode"))
}

fn valid_abs_path(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_PROFILE_PATH_BYTES
        && !value.chars().any(char::is_control)
        && Path::new(value).is_absolute()
}

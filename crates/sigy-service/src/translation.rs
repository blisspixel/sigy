//! Local target-aware translation of one exact transcript revision.
//! Each source cue maps to at most one translated cue with the same ordinal. No word
//! alignment is invented. A translation is model output, not support for its claims.

use serde::{Deserialize, Serialize};

use crate::{Error, Result, recognition::is_sha256, storage::validate_key};

pub const LLAMA_CPP_COMPLETION: &str = "llama-cpp-completion-v1";
pub const HY_MT2_PLAIN: &str = "hy-mt2-plain-v1";
pub const HY_MT2_DIRECTED: &str = "hy-mt2-directed-v1";
pub const DEFAULT_TARGET: &str = "en";
pub const MAX_TARGET_TAG_BYTES: usize = 35;
pub const MAX_DECLARED_TARGETS: usize = 32;
pub const MAX_TARGETS_BYTES: usize = 512;
pub const MAX_TRANSLATION_MODEL_BYTES: u64 = 16 * 1024 * 1024 * 1024;
pub const TRANSLATION_PAGE_ITEMS: usize = 16;
pub(crate) const MAX_CUE_DEADLINE_MS: u64 = 600_000;

fn default_target() -> String {
    DEFAULT_TARGET.to_owned()
}

/// One immutable local translator configuration. Paths locate files; hashes identify them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranslationProfile {
    pub id: String,
    pub engine: String,
    pub template: String,
    pub runtime_dir: String,
    pub executable: String,
    pub runtime_sha256: String,
    pub runtime_files: u32,
    pub runtime_bytes: u64,
    pub model_path: String,
    pub model_sha256: String,
    pub model_bytes: u64,
    /// Declared source languages as a sorted, comma-separated list of primary subtags.
    /// A declaration, not a measured capability.
    pub languages: String,
    /// Declared canonical BCP 47 target tags as a sorted, unique, comma-separated list.
    /// Absent in historical payloads means `en`. A declaration, not a measured capability.
    #[serde(default = "default_target")]
    pub targets: String,
    pub threads: u32,
    pub memory_bytes: u64,
    pub cue_deadline_ms: u64,
    pub profile_sha256: String,
}

impl TranslationProfile {
    /// The identity recorded on every translation produced with this profile.
    /// Historical `hy-mt2-plain-v1` profiles with `targets == "en"` keep their v1 digest.
    /// # Errors
    /// Fails only if serialization fails.
    pub fn identity(&self) -> Result<String> {
        if self.template == HY_MT2_PLAIN && self.targets == DEFAULT_TARGET {
            return Ok(crate::recognition::sha256_hex(&serde_json::to_vec(&(
                "sigy-translation-profile-v1",
                &self.engine,
                &self.template,
                &self.executable,
                &self.runtime_sha256,
                self.runtime_files,
                self.runtime_bytes,
                &self.model_sha256,
                self.model_bytes,
                &self.languages,
                self.threads,
                self.memory_bytes,
                self.cue_deadline_ms,
            ))?));
        }
        Ok(crate::recognition::sha256_hex(&serde_json::to_vec(&(
            "sigy-translation-profile-v2",
            &self.engine,
            &self.template,
            &self.executable,
            &self.runtime_sha256,
            self.runtime_files,
            self.runtime_bytes,
            &self.model_sha256,
            self.model_bytes,
            &self.languages,
            &self.targets,
            self.threads,
            self.memory_bytes,
            self.cue_deadline_ms,
        ))?))
    }

    /// Whether the profile declares this primary source language subtag.
    #[must_use]
    pub fn declares(&self, language: &str) -> bool {
        self.languages.split(',').any(|code| code == language)
    }

    /// Whether the profile declares this canonical target language tag.
    #[must_use]
    pub fn declares_target(&self, target: &str) -> bool {
        self.targets.split(',').any(|code| code == target)
    }

    /// Validate bounds and the derived identity. Files are checked by the worker.
    /// # Errors
    /// Refuses invalid names, paths, hashes, languages, targets, limits or a mismatched identity.
    pub fn validate(&self) -> Result<()> {
        validate_key(&self.id, "translation profile")?;
        let invalid = Error::InvalidInput("translation profile");
        let path = |value: &str| {
            !value.is_empty()
                && value.len() <= crate::recognition::MAX_PROFILE_PATH_BYTES
                && !value.chars().any(char::is_control)
                && std::path::Path::new(value).is_absolute()
        };
        let executable = !self.executable.is_empty()
            && self.executable.len() <= 128
            && !matches!(self.executable.as_str(), "." | "..")
            && !self
                .executable
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'));
        let template_ok = match self.template.as_str() {
            HY_MT2_PLAIN => self.targets == DEFAULT_TARGET,
            HY_MT2_DIRECTED => targets_valid(&self.targets),
            _ => false,
        };
        if self.engine != LLAMA_CPP_COMPLETION
            || !template_ok
            || !path(&self.runtime_dir)
            || !path(&self.model_path)
            || !executable
            || !is_sha256(&self.runtime_sha256)
            || !is_sha256(&self.model_sha256)
            || !(1..=256).contains(&self.runtime_files)
            || !(1..=1024 * 1024 * 1024).contains(&self.runtime_bytes)
            || !(1..=MAX_TRANSLATION_MODEL_BYTES).contains(&self.model_bytes)
            || !languages_valid(&self.languages)
            || !targets_valid(&self.targets)
            || !(1..=crate::recognition::MAX_WORKER_THREADS).contains(&self.threads)
            || !(crate::recognition::MIN_WORKER_MEMORY..=crate::recognition::MAX_WORKER_MEMORY)
                .contains(&self.memory_bytes)
            || !(crate::recognition::MIN_WORKER_DEADLINE_MS..=MAX_CUE_DEADLINE_MS)
                .contains(&self.cue_deadline_ms)
        {
            return Err(invalid);
        }
        if self.identity()? != self.profile_sha256 {
            return Err(invalid);
        }
        Ok(())
    }
}

/// Normalize one user-supplied BCP 47 translation target tag without claiming registry
/// alias rewrites. Preserves meaningful script and region distinctions such as `fr-CA`.
/// # Errors
/// Refuses malformed, special (`und`, `mul`, `zxx`), non-ASCII or overlong tags.
pub fn canonical_target(value: &str) -> Result<String> {
    if value.chars().any(char::is_control) {
        return Err(Error::InvalidInput("translation target"));
    }
    let trimmed = value.trim();
    if !(2..=MAX_TARGET_TAG_BYTES).contains(&trimmed.len())
        || !trimmed
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(Error::InvalidInput("translation target"));
    }
    let normalized = crate::languages::normalize_tag(trimmed)
        .map_err(|_| Error::InvalidInput("translation target"))?;
    if !(2..=MAX_TARGET_TAG_BYTES).contains(&normalized.len())
        || !normalized
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(Error::InvalidInput("translation target"));
    }
    Ok(normalized)
}

/// Whether `value` is already in canonical single target-tag form.
#[must_use]
pub fn target_valid(value: &str) -> bool {
    canonical_target(value).is_ok_and(|canonical| canonical == value)
}

/// Whether `value` is a canonical sorted, unique, comma-separated target-tag list.
#[must_use]
pub fn targets_valid(value: &str) -> bool {
    if value.len() > MAX_TARGETS_BYTES {
        return false;
    }
    let tags: Vec<&str> = value.split(',').collect();
    !tags.is_empty()
        && tags.len() <= MAX_DECLARED_TARGETS
        && tags.windows(2).all(|pair| pair[0] < pair[1])
        && tags.iter().all(|tag| target_valid(tag))
}

/// Normalize a comma-separated list of target language tags into canonical sorted unique form.
/// # Errors
/// Refuses an empty list, too many targets or any invalid tag.
pub fn canonical_targets(value: &str) -> Result<String> {
    let mut tags = Vec::new();
    for raw in value.split(',') {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        tags.push(canonical_target(trimmed)?);
    }
    tags.sort();
    tags.dedup();
    let joined = tags.join(",");
    if !targets_valid(&joined) {
        return Err(Error::InvalidInput("translation targets"));
    }
    Ok(joined)
}

/// Canonical form: sorted, unique, lowercase two or three letter subtags, comma separated.
#[must_use]
pub fn languages_valid(value: &str) -> bool {
    let codes: Vec<&str> = value.split(',').collect();
    !codes.is_empty()
        && codes.len() <= 64
        && codes.windows(2).all(|pair| pair[0] < pair[1])
        && codes.iter().all(|code| {
            (2..=3).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_lowercase())
        })
}

/// Normalize a user-supplied language list into the canonical form.
/// # Errors
/// Refuses an empty list or an invalid code.
pub fn canonical_languages(value: &str) -> Result<String> {
    let mut codes: Vec<String> = value
        .split(',')
        .map(|code| code.trim().to_ascii_lowercase())
        .filter(|code| !code.is_empty())
        .collect();
    codes.sort();
    codes.dedup();
    let joined = codes.join(",");
    if !languages_valid(&joined) {
        return Err(Error::InvalidInput("translation languages"));
    }
    Ok(joined)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranslationRequest {
    pub id: String,
    pub transcript_id: String,
    pub transcript_revision: i64,
    pub profile: String,
    pub profile_sha256: String,
    /// Canonical BCP 47 target language tag. Defaults to `en`.
    #[serde(default = "default_target")]
    pub target: String,
}

impl TranslationRequest {
    pub(crate) fn validate(&self) -> Result<()> {
        validate_key(&self.id, "translation job ID")?;
        validate_key(&self.transcript_id, "transcript ID")?;
        validate_key(&self.profile, "translation profile")?;
        if !(1..=64).contains(&self.transcript_revision)
            || !is_sha256(&self.profile_sha256)
            || !target_valid(&self.target)
        {
            return Err(Error::InvalidInput("translation request"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranslationJob {
    pub request: TranslationRequest,
    pub generation: u32,
    pub state: String,
    pub reason: Option<String>,
    pub amount_usd: String,
    pub created_ms: i64,
    pub finished_ms: Option<i64>,
    /// Starts of this job, including the current one. A restart can requeue a job.
    pub attempt: u32,
    /// When the current attempt started; absent while queued.
    pub started_ms: Option<i64>,
}

/// One source cue given to the worker. The worker receives text only, never media or a URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceCue {
    pub ordinal: u32,
    pub script: String,
}

/// Returned only by a committed claim of a queued job. Replays cannot obtain a work token.
/// `claim_owner` is the lease owner stored by that claim.
#[derive(Debug)]
pub struct TranslationWork {
    pub(crate) job: TranslationJob,
    pub(crate) cues: Vec<SourceCue>,
    /// The recognizer's block language label for the source transcript, when stored.
    pub(crate) language: Option<String>,
    pub(crate) claim_owner: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranslatedCue {
    pub ordinal: u32,
    /// `translated` or `untranslated`.
    pub state: String,
    pub english: Option<String>,
    /// Why the cue has no English text.
    pub reason: Option<String>,
}

/// A worker result, constructible only from an executor envelope with containment evidence.
#[derive(Debug)]
pub(crate) struct TranslationOutcome {
    job_id: String,
    generation: u32,
    result: TranslationResult,
}

impl TranslationOutcome {
    /// Accept an executor's envelope for exactly this job generation and spec. Only the
    /// execution module can construct an envelope, and only with containment evidence.
    /// # Errors
    /// Refuses an envelope for another task, generation or spec, or another task kind.
    pub(crate) fn from_envelope(
        job: &TranslationJob,
        envelope: crate::execution::ResultEnvelope,
        spec_sha256: Option<&str>,
    ) -> Result<Self> {
        let (result, _) = envelope.accept(&job.request.id, job.generation, spec_sha256)?;
        let crate::execution::TaskResult::Translation(result) = result else {
            return Err(Error::StorageIntegrity);
        };
        Ok(Self {
            job_id: job.request.id.clone(),
            generation: job.generation,
            result,
        })
    }

    #[cfg(test)]
    pub(crate) fn synthetic_fixture(job: &TranslationJob, result: TranslationResult) -> Self {
        Self {
            job_id: job.request.id.clone(),
            generation: job.generation,
            result,
        }
    }

    pub(crate) fn matches(&self, job: &TranslationJob) -> bool {
        self.job_id == job.request.id && self.generation == job.generation
    }

    pub(crate) fn result(&self) -> &TranslationResult {
        &self.result
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TranslationResult {
    Succeeded(Vec<TranslatedCue>),
    Failed(&'static str),
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranslationPairView {
    pub ordinal: u32,
    pub start_us: u64,
    pub end_us: u64,
    /// The original script, unchanged.
    pub original: String,
    pub state: String,
    pub english: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranslationPage {
    pub transcript_id: String,
    pub transcript_revision: i64,
    pub revision: i64,
    pub job_id: String,
    pub profile: String,
    pub profile_sha256: String,
    /// Canonical BCP 47 target language tag of this revision.
    #[serde(default = "default_target")]
    pub target: String,
    pub cue_count: u32,
    pub translated_count: u32,
    pub amount_usd: String,
    pub created_ms: i64,
    pub pairs: Vec<TranslationPairView>,
    pub next_after_ordinal: Option<u32>,
    /// A newer transcript revision exists. This translation stays readable.
    /// Absent means the translation follows the newest transcript revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale: Option<bool>,
}

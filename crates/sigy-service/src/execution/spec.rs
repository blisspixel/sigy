//! The serialized task specification and its canonical hash.

use serde::{Deserialize, Serialize};

use crate::{
    Error, Result,
    recognition::{
        CHUNK_US, MAX_CHUNKS, MAX_WORKER_DEADLINE_MS, MAX_WORKER_MEMORY, MAX_WORKER_THREADS,
        MIN_WORKER_DEADLINE_MS, MIN_WORKER_MEMORY, WHISPER_CPP_CLI, WHISPER_TEMPLATE,
        block_language_valid, is_sha256, sha256_hex,
    },
    storage::validate_key,
    translation::{
        DEFAULT_TARGET, HY_MT2_DIRECTED, HY_MT2_PLAIN, LLAMA_CPP_COMPLETION, MAX_CUE_DEADLINE_MS,
        languages_valid, target_valid, targets_valid,
    },
};

pub(crate) const SPEC_VERSION: &str = "sigy-task-spec-v1";
/// The decoder stage of a recognition task: one audio stream to 16 kHz mono PCM16.
pub(crate) const DECODER_TEMPLATE: &str = "ffmpeg-s16le-mono-16k-v1";
pub(crate) const RECOGNITION_OUTPUT_BYTES: u64 = 1024 * 1024;
pub(crate) const TRANSLATION_OUTPUT_BYTES: u64 = 64 * 1024;
pub(crate) const PLANNER_OUTPUT_BYTES: u64 = 16 * 1024;
pub(crate) const DECODER_MEMORY: u64 = 512 * 1024 * 1024;
pub(crate) const DECODER_DEADLINE_MS: u64 = 60_000;
const MAX_TOKEN_BYTES: usize = 256;
const MAX_INLINE_BYTES: u64 = 4096;
const MAX_PLANNER_INLINE_BYTES: u64 = 12 * 1024;
const MAX_INPUTS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TaskKind {
    Recognition,
    Translation,
    Planning,
}

/// Content named by hash. The media type is a Sigy token such as `audio-wav`, not a
/// MIME string, so it carries no separator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BlobRef {
    pub sha256: String,
    pub bytes: u64,
    pub media_type: String,
}

/// Short untrusted text carried inline, with its hash. The text is content: it is
/// never interpreted as a location or an instruction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct InlineText {
    pub ordinal: u32,
    pub sha256: String,
    pub bytes: u64,
    pub text: String,
}

impl InlineText {
    pub(crate) fn new(ordinal: u32, text: &str) -> Self {
        Self {
            ordinal,
            sha256: sha256_hex(text.as_bytes()),
            bytes: text.len() as u64,
            text: text.to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum TaskInput {
    Blob(BlobRef),
    Text(InlineText),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum AssetRole {
    Runtime,
    Model,
    SpeechActivity,
}

/// A pinned executable runtime or model. A runtime's hash is its directory manifest
/// hash and `entry` names the executable inside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AssetRef {
    pub role: AssetRole,
    pub sha256: String,
    pub bytes: u64,
    pub files: u32,
    pub entry: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecognitionParams {
    /// The pinned interval on the media clock.
    pub interval_ordinal: u32,
    pub start_us: u64,
    pub end_us: u64,
    pub sample_rate: u32,
    pub decoder: String,
    pub threads: u32,
    /// Offset into the segment, in microseconds. Absent when the slice starts at the segment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_offset_us: Option<u64>,
    /// Decoded length. Absent when the chunk is the whole segment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_us: Option<u64>,
    /// Chunk ordinal. Absent for the first chunk so an untrimmed spec stays canonical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunk_ordinal: Option<u32>,
    /// Segment end on the media clock when this window ends before the segment.
    /// Absent when the window finishes the segment, so a whole-segment spec stays canonical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment_end_us: Option<u64>,
}

impl RecognitionParams {
    pub(crate) fn offset_us(&self) -> u64 {
        self.file_offset_us.unwrap_or(0)
    }

    pub(crate) fn ordinal(&self) -> u32 {
        self.chunk_ordinal.unwrap_or(0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TranslationParams {
    /// The recognizer's block label for the source transcript, as a primary subtag.
    pub source_language: Option<String>,
    /// The profile's declared source languages, canonical and comma separated.
    pub declared_languages: String,
    /// The profile's declared target languages for directed templates.
    /// Absent for legacy `hy-mt2-plain-v1` English-only specs so their canonical hash stays intact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_targets: Option<String>,
    pub target: String,
    pub threads: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlanningParams {
    pub skill_id: String,
    pub skill_sha256: String,
    pub threads: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "task", rename_all = "snake_case")]
pub(crate) enum TaskParams {
    Recognition(RecognitionParams),
    Translation(TranslationParams),
    Planning(PlanningParams),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DecoderLimits {
    pub memory_bytes: u64,
    pub wall_ms: u64,
}

/// Bounds for every native process group the task starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TaskLimits {
    pub processes: u32,
    pub memory_bytes: u64,
    /// Requested CPU rate in whole processors; platform conversion can round it.
    pub cpu_rate: u32,
    /// Wall deadline of one recognizer run, or of one translated cue.
    pub wall_ms: u64,
    pub output_bytes: u64,
    pub decoder: Option<DecoderLimits>,
}

/// Everything an executor needs to run one task generation, by hash and value only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TaskSpec {
    pub version: String,
    pub task_id: String,
    pub generation: u32,
    pub kind: TaskKind,
    pub engine: String,
    pub template: String,
    pub profile_sha256: String,
    pub inputs: Vec<TaskInput>,
    pub assets: Vec<AssetRef>,
    pub params: TaskParams,
    pub limits: TaskLimits,
    pub spec_sha256: String,
}

/// The hashed form: every field except the hash, in declaration order, as compact JSON.
#[derive(Serialize)]
struct Canonical<'a> {
    version: &'a str,
    task_id: &'a str,
    generation: u32,
    kind: TaskKind,
    engine: &'a str,
    template: &'a str,
    profile_sha256: &'a str,
    inputs: &'a [TaskInput],
    assets: &'a [AssetRef],
    params: &'a TaskParams,
    limits: &'a TaskLimits,
}

impl TaskSpec {
    /// Compute the canonical hash and validate the result.
    /// # Errors
    /// Refuses a spec that names a location, has malformed hashes or inconsistent parts.
    pub(crate) fn seal(mut self) -> Result<Self> {
        self.spec_sha256 = self.digest()?;
        self.validate()?;
        Ok(self)
    }

    pub(crate) fn digest(&self) -> Result<String> {
        let canonical = Canonical {
            version: &self.version,
            task_id: &self.task_id,
            generation: self.generation,
            kind: self.kind,
            engine: &self.engine,
            template: &self.template,
            profile_sha256: &self.profile_sha256,
            inputs: &self.inputs,
            assets: &self.assets,
            params: &self.params,
            limits: &self.limits,
        };
        Ok(sha256_hex(&serde_json::to_vec(&canonical)?))
    }

    /// Structural checks an executor repeats before it runs anything.
    /// # Errors
    /// Refuses a mismatched hash, a location-like token or inconsistent parts.
    pub(crate) fn validate(&self) -> Result<()> {
        let invalid = || Error::InvalidInput("task spec");
        validate_key(&self.task_id, "task ID").map_err(|_| invalid())?;
        let kind_matches = matches!(
            (self.kind, &self.params),
            (TaskKind::Recognition, TaskParams::Recognition(_))
                | (TaskKind::Translation, TaskParams::Translation(_))
                | (TaskKind::Planning, TaskParams::Planning(_))
        );
        let max_inline = if self.kind == TaskKind::Planning {
            MAX_PLANNER_INLINE_BYTES
        } else {
            MAX_INLINE_BYTES
        };
        if self.version != SPEC_VERSION
            || !(1..=64).contains(&self.generation)
            || !kind_matches
            || !token(&self.engine)
            || !token(&self.template)
            || !is_sha256(&self.profile_sha256)
            || self.inputs.is_empty()
            || self.inputs.len() > MAX_INPUTS
            || !self
                .inputs
                .iter()
                .all(|input| input_valid(input, max_inline))
            || !self.assets.iter().all(asset_valid)
            || !params_valid(&self.params)
            || !execution_valid(self)
            || self.digest()? != self.spec_sha256
        {
            return Err(invalid());
        }
        Ok(())
    }

    pub(crate) fn asset(&self, role: AssetRole) -> Option<&AssetRef> {
        self.assets.iter().find(|asset| asset.role == role)
    }

    pub(crate) fn blob(&self) -> Option<&BlobRef> {
        self.inputs.iter().find_map(|input| match input {
            TaskInput::Blob(blob) => Some(blob),
            TaskInput::Text(_) => None,
        })
    }

    pub(crate) fn texts(&self) -> impl Iterator<Item = &InlineText> {
        self.inputs.iter().filter_map(|input| match input {
            TaskInput::Text(text) => Some(text),
            TaskInput::Blob(_) => None,
        })
    }
}

/// A name or template value: bounded, printable, and never a location.
pub(crate) fn token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_TOKEN_BYTES
        && !value.contains("://")
        && !value
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
}

fn input_valid(input: &TaskInput, max_inline_bytes: u64) -> bool {
    match input {
        TaskInput::Blob(blob) => {
            is_sha256(&blob.sha256) && blob.bytes > 0 && token(&blob.media_type)
        }
        TaskInput::Text(text) => {
            text.bytes == text.text.len() as u64
                && text.bytes <= max_inline_bytes
                && text.sha256 == sha256_hex(text.text.as_bytes())
        }
    }
}

fn recognition_params_valid(params: &RecognitionParams) -> bool {
    let duration = params.end_us.saturating_sub(params.start_us);
    let slice_matches = match params.slice_us {
        None => params.file_offset_us.is_none(),
        Some(slice) => slice > 0 && slice == duration,
    };
    params.start_us < params.end_us
        && duration <= CHUNK_US
        && params.sample_rate == crate::recognizer::SAMPLE_RATE
        && params.decoder == DECODER_TEMPLATE
        && (1..=MAX_WORKER_THREADS).contains(&params.threads)
        && slice_matches
        && params.file_offset_us.is_none_or(|offset| {
            offset > 0 && offset <= params.start_us && offset.checked_add(duration).is_some()
        })
        && params.chunk_ordinal.is_none_or(|ordinal| {
            ordinal > 0 && usize::try_from(ordinal).is_ok_and(|value| value < MAX_CHUNKS)
        })
        && params.segment_end_us.is_none_or(|end| end > params.end_us)
}

fn asset_valid(asset: &AssetRef) -> bool {
    is_sha256(&asset.sha256)
        && asset.bytes > 0
        && asset.files > 0
        && asset.entry.as_deref().is_none_or(token)
        && (asset.role == AssetRole::Runtime) == asset.entry.is_some()
}

fn params_valid(params: &TaskParams) -> bool {
    match params {
        TaskParams::Recognition(params) => recognition_params_valid(params),
        TaskParams::Translation(params) => {
            params
                .source_language
                .as_deref()
                .is_none_or(block_language_valid)
                && languages_valid(&params.declared_languages)
                && target_valid(&params.target)
                && params.declared_targets.as_deref().is_none_or(|targets| {
                    targets_valid(targets) && targets.split(',').any(|tag| tag == params.target)
                })
                && (1..=MAX_WORKER_THREADS).contains(&params.threads)
        }
        TaskParams::Planning(params) => {
            params.skill_id == crate::task::planner::MONITOR_OBSERVATION_SKILL_ID
                && params.skill_sha256 == crate::task::planner::monitor_observation_skill_sha256()
                && (1..=crate::task::planner::MAX_PLAN_THREADS).contains(&params.threads)
        }
    }
}

/// Only implemented templates can interpret a spec. Native threads and CPU quota
/// carry the same profile bound; decoder work has its fixed one-processor template.
fn execution_valid(spec: &TaskSpec) -> bool {
    let limits = spec.limits;
    if limits.processes != 1
        || !(MIN_WORKER_MEMORY..=MAX_WORKER_MEMORY).contains(&limits.memory_bytes)
    {
        return false;
    }
    let (threads, deadline, output) = match &spec.params {
        TaskParams::Recognition(params) => {
            if spec.engine != WHISPER_CPP_CLI
                || spec.template != WHISPER_TEMPLATE
                || !limits.decoder.is_some_and(|decoder| {
                    (1..=DECODER_MEMORY).contains(&decoder.memory_bytes)
                        && (1..=DECODER_DEADLINE_MS).contains(&decoder.wall_ms)
                })
            {
                return false;
            }
            (
                params.threads,
                MAX_WORKER_DEADLINE_MS,
                RECOGNITION_OUTPUT_BYTES,
            )
        }
        TaskParams::Translation(params) => {
            let template_ok = match spec.template.as_str() {
                HY_MT2_PLAIN => {
                    params.target == DEFAULT_TARGET
                        && params
                            .declared_targets
                            .as_deref()
                            .is_none_or(|targets| targets == DEFAULT_TARGET)
                }
                HY_MT2_DIRECTED => params.declared_targets.as_deref().is_some_and(|targets| {
                    targets_valid(targets) && targets.split(',').any(|tag| tag == params.target)
                }),
                _ => false,
            };
            if spec.engine != LLAMA_CPP_COMPLETION || !template_ok || limits.decoder.is_some() {
                return false;
            }
            (
                params.threads,
                MAX_CUE_DEADLINE_MS,
                TRANSLATION_OUTPUT_BYTES,
            )
        }
        TaskParams::Planning(params) => {
            if spec.engine != crate::task::planner::PLANNER_ENGINE
                || spec.template != crate::task::planner::MONITOR_OBSERVATION_SKILL_ID
                || limits.decoder.is_some()
            {
                return false;
            }
            (
                params.threads,
                crate::task::planner::MAX_PLAN_WALL_MS,
                PLANNER_OUTPUT_BYTES,
            )
        }
    };
    limits.cpu_rate == threads
        && (MIN_WORKER_DEADLINE_MS..=deadline).contains(&limits.wall_ms)
        && (1..=output).contains(&limits.output_bytes)
}

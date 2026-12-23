//! Bounded per-job contained translation runner contract over stdin/stdout JSON pipes (#86 Lever 1).
//!
//! Spawns AT MOST ONE contained child process per translation job (`max_processes = 1`),
//! speaks line-delimited JSON over private stdin/stdout pipes (zero listening TCP sockets on
//! every OS), enforces per-cue wall deadlines and output caps, and drains the process group
//! cleanly before returning any result.

use std::{path::PathBuf, process::Stdio, time::Duration};

use processkit::ProcessGroupOptions;
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::watch,
};

use super::{
    TRANSLATION_OUTPUT_BYTES,
    local::{contained, drain, prepare_scratch, stopped},
    sandbox::{self, SandboxRole},
};
use crate::{Error, Result, translation::TranslatedCue};

#[cfg(test)]
mod tests;

const MAX_TRANSLATION_CUES: usize = 256;
const MAX_LINE_BYTES: usize = 16 * 1024;
const MAX_ENGLISH_BYTES: usize = 4_096;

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
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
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
    /// Rejects empty cues, over-limit deadlines/bytes, or any TCP port/bind arguments.
    pub fn validate(&self) -> Result<()> {
        if self.job_id.trim().is_empty()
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
        for arg in &self.args {
            let lower = arg.to_ascii_lowercase();
            if lower == "--port" || lower.starts_with("--port=") || lower.contains("://") {
                return Err(Error::InvalidInput(
                    "per-job translator forbids listening TCP ports or URLs",
                ));
            }
        }
        for (idx, cue) in self.cues.iter().enumerate() {
            if u32::try_from(idx).ok() != Some(cue.ordinal)
                || cue.prompt.is_empty()
                || cue.prompt.len() > MAX_LINE_BYTES
            {
                return Err(Error::InvalidInput("per-job cue ordinal or prompt"));
            }
        }
        Ok(())
    }
}

/// Run one contained per-job batch translation process over a stdin/stdout JSON pipe and
/// prove the process group is empty before returning.
///
/// # Errors
/// Fails closed on invalid spec bounds, unprovable process-group drain, or sandbox refusal.
pub async fn run_per_job_contained_translation(
    spec: &PerJobTranslationSpec,
    mut signal: watch::Receiver<bool>,
) -> Result<BatchTranslationOutcome> {
    spec.validate()?;
    prepare_scratch(&spec.scratch_dir)?;
    let outcome = execute_batch_pipe(spec, &mut signal).await;
    let _ = std::fs::remove_dir_all(&spec.scratch_dir);
    outcome
}

async fn execute_batch_pipe(
    spec: &PerJobTranslationSpec,
    signal: &mut watch::Receiver<bool>,
) -> Result<BatchTranslationOutcome> {
    let group = contained(
        &ProcessGroupOptions::default()
            .max_processes(1)
            .max_memory(spec.memory_bytes)
            .cpu_quota(f64::from(spec.cpu_rate)),
    )?;
    let mut command = build_batch_command(spec)?;
    let Ok(mut child) = group.spawn(command.take_std_or_self()) else {
        let _snapshot = drain(&group).await?;
        return Ok(BatchTranslationOutcome::Failed("translator-failed"));
    };
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = group.kill_all();
        let _ = child.wait().await;
        let _snapshot = drain(&group).await?;
        return Ok(BatchTranslationOutcome::Failed("translator-failed"));
    };

    let mut reader = BufReader::new(stdout);
    let mut out_cues = Vec::with_capacity(spec.cues.len());
    let mut cancelled = false;
    let mut aborted_reason: Option<&'static str> = None;

    for cue in &spec.cues {
        if stopped(signal) {
            cancelled = true;
            break;
        }
        if let Some(reason) = aborted_reason {
            out_cues.push(untranslated(cue.ordinal, reason));
            continue;
        }
        match step_cue(&mut stdin, &mut reader, cue, spec, signal).await {
            StepOutcome::Translated(translated) => out_cues.push(translated),
            StepOutcome::FailedAndBreak(translated, fallback_reason) => {
                out_cues.push(translated);
                aborted_reason = Some(fallback_reason);
            }
            StepOutcome::Cancelled => {
                cancelled = true;
                break;
            }
        }
    }

    drop(stdin);
    let _ = group.kill_all();
    let _ = child.wait().await;
    let _snapshot = drain(&group).await?;

    if cancelled {
        return Ok(BatchTranslationOutcome::Cancelled);
    }
    Ok(BatchTranslationOutcome::Succeeded(out_cues))
}

enum StepOutcome {
    Translated(TranslatedCue),
    FailedAndBreak(TranslatedCue, &'static str),
    Cancelled,
}

async fn step_cue(
    stdin: &mut tokio::process::ChildStdin,
    reader: &mut BufReader<tokio::process::ChildStdout>,
    cue: &BatchCueRequest,
    spec: &PerJobTranslationSpec,
    signal: &mut watch::Receiver<bool>,
) -> StepOutcome {
    let Ok(mut req_line) = serde_json::to_string(cue) else {
        return StepOutcome::FailedAndBreak(
            untranslated(cue.ordinal, "translator-failed"),
            "translator-failed",
        );
    };
    req_line.push('\n');

    let deadline = Duration::from_millis(spec.cue_deadline_ms);
    let exchange = async {
        stdin.write_all(req_line.as_bytes()).await?;
        stdin.flush().await?;
        let mut raw = Vec::new();
        let read = reader.read_until(b'\n', &mut raw).await?;
        Ok::<_, std::io::Error>((read, raw))
    };

    let res = tokio::select! {
        timed = tokio::time::timeout(deadline, exchange) => Some(timed),
        _ = signal.changed() => None,
    };

    match res {
        None => StepOutcome::Cancelled,
        Some(Err(_)) => {
            StepOutcome::FailedAndBreak(untranslated(cue.ordinal, "deadline"), "translator-failed")
        }
        Some(Ok(Err(_))) => StepOutcome::FailedAndBreak(
            untranslated(cue.ordinal, "translator-failed"),
            "translator-failed",
        ),
        Some(Ok(Ok((read, raw)))) => {
            if read == 0 {
                return StepOutcome::FailedAndBreak(
                    untranslated(cue.ordinal, "translator-failed"),
                    "translator-failed",
                );
            }
            if raw.len() as u64 > spec.output_bytes {
                return StepOutcome::FailedAndBreak(
                    untranslated(cue.ordinal, "output-limit"),
                    "translator-failed",
                );
            }
            match parse_cue_reply(&raw, cue.ordinal) {
                Ok(translated) => StepOutcome::Translated(translated),
                Err(reason) => StepOutcome::FailedAndBreak(
                    untranslated(cue.ordinal, reason),
                    "translator-failed",
                ),
            }
        }
    }
}

fn parse_cue_reply(
    raw: &[u8],
    expected_ordinal: u32,
) -> std::result::Result<TranslatedCue, &'static str> {
    let text = std::str::from_utf8(raw).map_err(|_| "invalid-output")?;
    let parsed: BatchCueResponse =
        serde_json::from_str(text.trim()).map_err(|_| "invalid-output")?;
    if parsed.ordinal != expected_ordinal {
        return Err("invalid-output");
    }
    if parsed.error.is_some() {
        return Err("translator-failed");
    }
    let Some(body) = parsed.text else {
        return Err("empty-output");
    };
    let clean = body.trim();
    if clean.is_empty() {
        return Err("empty-output");
    }
    if clean.len() > MAX_ENGLISH_BYTES || clean.contains('\0') {
        return Err("output-limit");
    }
    Ok(TranslatedCue {
        ordinal: expected_ordinal,
        state: "translated".to_owned(),
        english: Some(clean.to_owned()),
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

struct WrappedCommand(tokio::process::Command);

impl WrappedCommand {
    fn take_std_or_self(&mut self) -> tokio::process::Command {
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

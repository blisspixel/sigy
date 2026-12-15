//! Contained local task planner execution (S-08).
//!
//! Runs one bounded `llama-cpp-completion` worker call inside `processkit`, verifies
//! runtime manifest and model SHA-256 on the blocking pool before spawn, clears environment
//! variables (`OMP_WAIT_POLICY=PASSIVE`), enforces offline CPU-only flags (`--offline`,
//! `-dev none`, `-ngl 0`), and caps stdout at `max_output_bytes`.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use processkit::ProcessGroupOptions;
use tokio::{io::AsyncReadExt, sync::watch};

use super::{
    AssetRole, Drained, ResultEnvelope, TaskParams, TaskResult, TaskSpec,
    files::{hash_file, runtime_manifest},
    local::{blocking, contained, drain, prepare_scratch, runtime_environment, stopped},
    spec::PlanningParams,
    stage::LocalStage,
};
use crate::{Result, task::planner::MAX_PLAN_MODEL_BYTES};

/// Typed output of one local planner worker invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PlanningResult {
    Output(String),
    Cancelled,
    Failed(&'static str),
}

struct PlanRun<'a> {
    spec: &'a TaskSpec,
    params: &'a PlanningParams,
    prompt: &'a str,
    runtime: PathBuf,
    executable: &'a str,
    model: PathBuf,
}

fn prepare_plan<'a>(spec: &'a TaskSpec, stage: &'a LocalStage) -> Option<PlanRun<'a>> {
    let TaskParams::Planning(params) = &spec.params else {
        return None;
    };
    let runtime = spec.asset(AssetRole::Runtime)?;
    let model = spec.asset(AssetRole::Model)?;
    let prompt = spec.texts().next()?.text.as_str();
    Some(PlanRun {
        spec,
        params,
        prompt,
        runtime: stage.asset_path(runtime)?.to_path_buf(),
        executable: runtime.entry.as_deref()?,
        model: stage.asset_path(model)?.to_path_buf(),
    })
}

/// Run one bounded local planner invocation. An error means process cleanup could not be proven.
pub(super) async fn run(
    spec: TaskSpec,
    stage: LocalStage,
    mut signal: watch::Receiver<bool>,
) -> Result<ResultEnvelope> {
    let failed = PlanningResult::Failed("planner-failed");
    if spec.validate().is_err() {
        return Ok(ResultEnvelope::new(
            &spec,
            TaskResult::Planning(failed),
            Drained::none(),
        ));
    }
    let Some(plan) = prepare_plan(&spec, &stage) else {
        return Ok(ResultEnvelope::new(
            &spec,
            TaskResult::Planning(failed),
            Drained::none(),
        ));
    };
    let scratch = stage.scratch(&spec);
    let result = match prepare_scratch(&scratch) {
        Ok(()) => attempt(&plan, &scratch, &mut signal).await?,
        Err(_) => failed,
    };
    let _ = std::fs::remove_dir_all(&scratch);
    Ok(ResultEnvelope::new(
        &spec,
        TaskResult::Planning(result),
        Drained::none(),
    ))
}

async fn attempt(
    plan: &PlanRun<'_>,
    scratch: &Path,
    signal: &mut watch::Receiver<bool>,
) -> Result<PlanningResult> {
    let stop = Arc::new(AtomicBool::new(false));
    let check = AssetCheck::new(plan);
    let assets = blocking(&stop, signal, move |stop| check.check(stop)).await?;
    if stop.load(Ordering::Acquire) || stopped(signal) {
        return Ok(PlanningResult::Cancelled);
    }
    if !matches!(assets, Ok(true)) {
        return Ok(PlanningResult::Failed("profile-unavailable"));
    }
    invoke_worker(plan, scratch, signal).await
}

struct AssetCheck {
    runtime: PathBuf,
    executable: String,
    expected_runtime: (String, u32, u64),
    model: PathBuf,
    expected_model: (String, u64),
}

impl AssetCheck {
    fn new(plan: &PlanRun<'_>) -> Self {
        let asset = |role| {
            plan.spec
                .asset(role)
                .map_or_default(|asset| (asset.sha256.clone(), asset.files, asset.bytes))
        };
        let runtime = asset(AssetRole::Runtime);
        let (model_sha256, _, model_bytes) = asset(AssetRole::Model);
        Self {
            runtime: plan.runtime.clone(),
            executable: plan.executable.to_owned(),
            expected_runtime: runtime,
            model: plan.model.clone(),
            expected_model: (model_sha256, model_bytes),
        }
    }

    fn check(&self, stop: &AtomicBool) -> Result<bool> {
        let manifest = runtime_manifest(&self.runtime, &self.executable, stop)?;
        let (sha256, files, bytes) = &self.expected_runtime;
        if manifest.sha256 != *sha256 || manifest.files != *files || manifest.bytes != *bytes {
            return Ok(false);
        }
        let (model_sha256, model_bytes) = hash_file(&self.model, MAX_PLAN_MODEL_BYTES, stop)?;
        Ok(model_sha256 == self.expected_model.0 && model_bytes == self.expected_model.1)
    }
}

async fn invoke_worker(
    plan: &PlanRun<'_>,
    scratch: &Path,
    signal: &mut watch::Receiver<bool>,
) -> Result<PlanningResult> {
    let prompt_file = scratch.join("plan-prompt.txt");
    std::fs::write(&prompt_file, plan.prompt)?;
    let mut command = super::sandbox::command(
        plan.runtime.join(plan.executable),
        &super::sandbox::SandboxRole::Worker {
            scratch: scratch.to_path_buf(),
            single_process: plan.spec.limits.processes <= 1,
        },
    )?;
    command
        .env_clear()
        .current_dir(scratch)
        .arg("-m")
        .arg(&plan.model)
        .arg("-f")
        .arg(&prompt_file)
        .arg("-n")
        .arg("512")
        .arg("-t")
        .arg(plan.params.threads.to_string())
        .arg("--offline")
        .arg("-dev")
        .arg("none")
        .arg("-ngl")
        .arg("0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    runtime_environment(&mut command, &plan.runtime);
    let options = ProcessGroupOptions::default()
        .max_processes(plan.spec.limits.processes)
        .max_memory(plan.spec.limits.memory_bytes)
        .cpu_quota(f64::from(plan.spec.limits.cpu_rate));
    let group = contained(&options)?;
    let Ok(mut child) = group.spawn(command) else {
        let _ = drain(&group).await?;
        return Ok(PlanningResult::Failed("planner-spawn-failed"));
    };
    let cap = usize::try_from(plan.spec.limits.output_bytes).unwrap_or(16 * 1024);
    let stdout = child.stdout.take();
    let reader = tokio::spawn(async move {
        let mut bytes = Vec::new();
        if let Some(pipe) = stdout {
            let mut limited = pipe.take((cap as u64).saturating_add(1));
            let _ = limited.read_to_end(&mut bytes).await;
        }
        bytes
    });
    let deadline = tokio::time::sleep(Duration::from_millis(plan.spec.limits.wall_ms));
    tokio::pin!(deadline);
    let outcome = tokio::select! {
        status = child.wait() => PlanRunOutcome::Exited(status.is_ok_and(|s| s.success())),
        () = &mut deadline => PlanRunOutcome::TimedOut,
        _ = signal.changed() => PlanRunOutcome::Cancelled,
    };
    let _ = group.kill_all();
    let _ = child.wait().await;
    let _ = drain(&group).await?;
    let output = reader.await.unwrap_or_default();
    let _ = std::fs::remove_file(&prompt_file);
    match outcome {
        PlanRunOutcome::Cancelled => Ok(PlanningResult::Cancelled),
        PlanRunOutcome::TimedOut => Ok(PlanningResult::Failed("planner-timeout")),
        PlanRunOutcome::Exited(false) => Ok(PlanningResult::Failed("planner-nonzero-exit")),
        PlanRunOutcome::Exited(true) => {
            if output.len() > cap {
                return Ok(PlanningResult::Failed("planner-output-exceeded"));
            }
            match String::from_utf8(output) {
                Ok(text) => Ok(PlanningResult::Output(text)),
                Err(_) => Ok(PlanningResult::Failed("planner-non-utf8")),
            }
        }
    }
}

enum PlanRunOutcome {
    Exited(bool),
    TimedOut,
    Cancelled,
}

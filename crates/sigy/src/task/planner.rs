//! CLI commands and rendering for bounded local task planning (S-08).

use std::{
    io::{self, Write},
    path::PathBuf,
};

use clap::Subcommand;
use sigy_service::{
    control::TaskOperation,
    task::planner::{
        MAX_PLAN_OUTPUT_BYTES, MIN_PLAN_OUTPUT_BYTES, MONITOR_OBSERVATION_SKILL_ID, PlanSpec,
        PlannerProfileDraft, PlannerProfileView, TaskPlanView, describe_planner_profile,
    },
};

use crate::explorer::text::sanitize;

const DEFAULT_PLANNER_EXECUTABLE: &str = if cfg!(windows) {
    "llama-completion.exe"
} else {
    "llama-completion"
};

#[derive(Debug, Subcommand)]
pub enum PlannerProfileCommand {
    /// Hash a local llama.cpp runtime and GGUF model into a bounded planner profile.
    Add {
        id: String,
        /// Directory holding llama-completion and its shared libraries.
        #[arg(long)]
        runtime_dir: PathBuf,
        /// Executable file name inside the runtime directory.
        #[arg(long, default_value = DEFAULT_PLANNER_EXECUTABLE)]
        executable: String,
        /// Local GGUF model file.
        #[arg(long)]
        model: PathBuf,
        /// Planner worker threads. Defaults to half the available processors, at most four.
        #[arg(long)]
        threads: Option<u32>,
        /// Committed-memory ceiling for one planner process, in MiB.
        #[arg(long, default_value_t = 3072)]
        memory_mib: u64,
        /// Wall-clock deadline per planner step, in seconds (1 to 60).
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..=60))]
        wall_seconds: u64,
        /// Maximum output bytes accepted per planner step (256 to 16384).
        #[arg(
            long,
            default_value_t = 4096,
            value_parser = clap::value_parser!(u64).range(MIN_PLAN_OUTPUT_BYTES..=MAX_PLAN_OUTPUT_BYTES)
        )]
        max_output_bytes: u64,
    },
    /// List registered local planner profiles.
    List,
}

fn default_threads() -> u32 {
    let available = std::thread::available_parallelism().map_or(2, std::num::NonZero::get);
    u32::try_from((available / 2).clamp(1, 4)).unwrap_or(1)
}

impl PlannerProfileCommand {
    /// # Errors
    /// Fails when local runtime/model files cannot be hashed or limits are out of range.
    pub fn operation(&self) -> Result<TaskOperation, Box<dyn std::error::Error>> {
        match self {
            Self::Add {
                id,
                runtime_dir,
                executable,
                model,
                threads,
                memory_mib,
                wall_seconds,
                max_output_bytes,
            } => {
                let runtime_abs = std::path::absolute(runtime_dir)?;
                let model_abs = std::path::absolute(model)?;
                let profile = describe_planner_profile(&PlannerProfileDraft {
                    id,
                    runtime_dir: &runtime_abs,
                    executable,
                    model: &model_abs,
                    threads: threads.unwrap_or_else(default_threads),
                    memory_bytes: memory_mib
                        .checked_mul(1024 * 1024)
                        .ok_or("memory limit is too large")?,
                    wall_ms: wall_seconds
                        .checked_mul(1_000)
                        .ok_or("wall deadline is too large")?,
                    max_output_bytes: *max_output_bytes,
                })?;
                Ok(TaskOperation::AddPlannerProfile {
                    profile: Box::new(profile),
                })
            }
            Self::List => Ok(TaskOperation::ListPlannerProfiles {}),
        }
    }
}

pub fn plan_operation(
    id: &str,
    task: &str,
    request_id: &str,
    profile: &str,
    max_steps: u32,
    max_calls: u32,
    max_no_progress: u32,
) -> Result<TaskOperation, Box<dyn std::error::Error>> {
    let spec = PlanSpec {
        planner_profile_id: profile.to_owned(),
        skill_id: MONITOR_OBSERVATION_SKILL_ID.to_owned(),
        max_steps,
        max_calls,
        max_no_progress,
    };
    spec.validate()?;
    Ok(TaskOperation::Plan {
        id: id.to_owned(),
        task_id: task.to_owned(),
        request_id: request_id.to_owned(),
        spec: Box::new(spec),
    })
}

pub fn render_profile(
    writer: &mut impl Write,
    profile: &PlannerProfileView,
    created: Option<bool>,
) -> io::Result<()> {
    writeln!(
        writer,
        "Planner profile {} | engine {} | skill {} v{} | sha256 {}",
        sanitize(&profile.id, 64),
        sanitize(&profile.engine, 64),
        sanitize(&profile.skill_id, 64),
        sanitize(&profile.skill_version, 16),
        sanitize(&profile.profile_sha256, 64),
    )?;
    if let Some(created) = created {
        writeln!(
            writer,
            "Admission: {}",
            if created { "stored" } else { "unchanged" }
        )?;
    }
    writeln!(
        writer,
        "Limits: {} thread(s), {} bytes memory, {} ms wall, {} bytes output.",
        profile.threads, profile.memory_bytes, profile.wall_ms, profile.max_output_bytes,
    )
}

pub fn render_profiles(writer: &mut impl Write, profiles: &[PlannerProfileView]) -> io::Result<()> {
    if profiles.is_empty() {
        return writeln!(writer, "No local planner profiles registered.");
    }
    for profile in profiles {
        render_profile(writer, profile, None)?;
    }
    Ok(())
}

pub fn render_plan(writer: &mut impl Write, plan: &TaskPlanView) -> io::Result<()> {
    writeln!(
        writer,
        "Plan {} for task {} | state {} | gen {} | paid {} USD",
        sanitize(&plan.id, 64),
        sanitize(&plan.task_id, 64),
        sanitize(&plan.state, 32),
        plan.generation,
        sanitize(&plan.paid_allowance_usd, 32),
    )?;
    writeln!(
        writer,
        "Profile {} | skill {} | bounds: steps {}, calls {}, no_progress {} (streak {})",
        sanitize(&plan.planner_profile_id, 64),
        sanitize(&plan.skill_id, 64),
        plan.max_steps,
        plan.max_calls,
        plan.max_no_progress,
        plan.no_progress_streak,
    )?;
    if let Some(summary) = &plan.summary {
        writeln!(writer, "Summary: {}", sanitize(summary, 512))?;
    }
    if let Some(failure) = &plan.failure {
        writeln!(writer, "Failure: {}", sanitize(failure, 256))?;
    }
    if plan.steps.is_empty() {
        writeln!(writer, "No plan steps recorded yet.")?;
    }
    for step in &plan.steps {
        let mut line = format!(
            "  step {} [{}] {} -> {}",
            step.ordinal,
            sanitize(&step.proposal_kind, 64),
            sanitize(&step.validation_outcome, 32),
            step.dispatched_operation.as_deref().map_or("none", |op| op),
        );
        if let Some(effect) = &step.effect_id {
            line.push_str(" effect=");
            line.push_str(&sanitize(effect, 64));
        }
        if let Some(reason) = &step.refusal_reason {
            line.push_str(" reason=");
            line.push_str(&sanitize(reason, 256));
        }
        writeln!(writer, "{line}")?;
    }
    Ok(())
}

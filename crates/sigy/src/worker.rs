use std::io::{self, Write};

use clap::Subcommand;
use sigy_service::{
    control::{Operation, WorkerOperation},
    worker_lease::{
        ContainerJobSpecInput, ExecutorClass, WorkerSnapshot, WorkerState, render_k8s_job_spec,
        render_rootless_container_spec,
    },
};

use crate::explorer::text::sanitize;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Subcommand)]
pub enum WorkerCommand {
    /// Inspect worker registrations, lease counts, and bounded memo occupancy.
    Status,
    /// List registered local and remote execution workers.
    List,
    /// Register an execution worker class and concurrency limit.
    Register {
        id: String,
        #[arg(long, value_parser = ["local_process", "remote_mtls", "rootless_container", "k8s_job"])]
        class: String,
        #[arg(long)]
        device: String,
        #[arg(long = "profile")]
        profiles: Vec<String>,
        #[arg(long, default_value_t = 1)]
        max_leases: u32,
    },
    /// Transition a worker between active, draining, and revoked states.
    SetState {
        id: String,
        #[arg(value_parser = ["active", "draining", "revoked"])]
        state: String,
    },
    /// Reap expired worker leases into orphaned state without re-running paid attempts.
    ReapExpired,
    /// Show bounded exact translation memo statistics.
    MemoStats,
    /// Clear all cached exact translation memo entries cleanly.
    MemoClear,
    /// Render a network-disabled rootless container argv or Kubernetes Job manifest offline.
    RenderContainer {
        #[arg(long)]
        image: String,
        #[arg(long)]
        task: String,
        #[arg(long, default_value_t = 1)]
        generation: u32,
        #[arg(long)]
        spec_sha256: String,
        #[arg(long, default_value_t = 1_024)]
        memory_mib: u32,
        #[arg(long, default_value_t = 2)]
        cpus: u32,
        #[arg(long, default_value_t = 300)]
        wall_seconds: u32,
        #[arg(long)]
        workspace: String,
        /// Emit a hardened batch/v1 Kubernetes Job YAML manifest instead of Podman argv.
        #[arg(long)]
        k8s: bool,
    },
}

impl WorkerCommand {
    /// Convert an online `sigy worker` command into its typed IPC [`Operation`].
    ///
    /// # Errors
    /// Rejects invalid worker classes/states or offline `render-container`.
    pub fn operation(&self) -> Result<Operation> {
        let command = match self {
            Self::Status => WorkerOperation::Status {},
            Self::List => WorkerOperation::List {},
            Self::Register {
                id,
                class,
                device,
                profiles,
                max_leases,
            } => WorkerOperation::Register {
                id: id.clone(),
                executor_class: ExecutorClass::parse(class)?,
                device_label: device.clone(),
                declared_profiles: profiles.clone(),
                max_concurrent_leases: *max_leases,
            },
            Self::SetState { id, state } => WorkerOperation::SetState {
                id: id.clone(),
                state: WorkerState::parse(state)?,
            },
            Self::ReapExpired => WorkerOperation::ReapExpired {},
            Self::MemoStats => WorkerOperation::MemoStats {},
            Self::MemoClear => WorkerOperation::MemoClear {},
            Self::RenderContainer { .. } => {
                return Err("worker render-container runs strictly offline".into());
            }
        };
        Ok(Operation::Worker { command })
    }
}

/// Handle offline `sigy worker` template rendering without touching any library or socket.
///
/// # Errors
/// Returns template validation or output serialization errors.
pub fn execute_offline(command: &WorkerCommand, json: bool) -> Result<bool> {
    let WorkerCommand::RenderContainer {
        image,
        task,
        generation,
        spec_sha256,
        memory_mib,
        cpus,
        wall_seconds,
        workspace,
        k8s,
    } = command
    else {
        return Ok(false);
    };
    let input = ContainerJobSpecInput {
        image_ref: image.clone(),
        task_id: task.clone(),
        generation: *generation,
        spec_sha256: spec_sha256.clone(),
        memory_mib: *memory_mib,
        cpu_cores: *cpus,
        wall_seconds: *wall_seconds,
        workspace_dir: workspace.clone(),
    };
    let mut stdout = io::stdout().lock();
    if *k8s {
        let yaml = render_k8s_job_spec(&input)?;
        if json {
            serde_json::to_writer(
                &mut stdout,
                &serde_json::json!({"kind": "k8s_job", "manifest": yaml}),
            )?;
            writeln!(stdout)?;
        } else {
            write!(stdout, "{yaml}")?;
        }
    } else {
        let argv = render_rootless_container_spec(&input)?;
        if json {
            serde_json::to_writer(
                &mut stdout,
                &serde_json::json!({"kind": "rootless_container", "argv": argv}),
            )?;
            writeln!(stdout)?;
        } else {
            writeln!(stdout, "{}", argv.join(" "))?;
        }
    }
    Ok(true)
}

/// Render human-readable worker registrations, lease counts, and bounded memo summary.
///
/// # Errors
/// Propagates underlying output write errors.
pub fn render(stdout: &mut impl Write, snapshot: &WorkerSnapshot) -> io::Result<()> {
    writeln!(
        stdout,
        "Workers: {} registered, {} active lease(s), {} paid orphaned lease(s); translation memo {}/{} ({} hit(s)).",
        snapshot.workers.len(),
        snapshot.active_lease_count,
        snapshot.orphaned_paid_count,
        snapshot.memo.entry_count,
        snapshot.memo.capacity,
        snapshot.memo.total_hits
    )?;
    for worker in &snapshot.workers {
        writeln!(
            stdout,
            "  {} ({}, {}, state {}, max leases {}): profiles [{}]",
            sanitize(&worker.id, 64),
            worker.executor_class.as_str(),
            sanitize(&worker.device_label, 64),
            worker.state.as_str(),
            worker.max_concurrent_leases,
            worker
                .declared_profiles
                .iter()
                .map(|p| sanitize(p, 48))
                .collect::<Vec<_>>()
                .join(", ")
        )?;
    }
    Ok(())
}

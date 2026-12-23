use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

mod child;
use child::ServiceChild;

use clap::Subcommand;
use sigy_service::{
    control::{self, Operation, Snapshot},
    library::Library,
    lifecycle::{HostDeploymentProfile, ServicePlatform, ServiceUnitSpec, render_unit},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Subcommand)]
pub enum ServiceCommand {
    /// Run in the foreground until stopped through the CLI or by a signal.
    Run {
        #[arg(long, hide = true)]
        background: bool,
        /// Opt-in TCP bind address for PQ-hybrid mTLS remote control (`X25519MLKEM768` + TLS 1.3).
        #[arg(long, requires_all = ["tls_cert", "tls_key", "tls_client_ca"])]
        remote_bind: Option<std::net::SocketAddr>,
        /// PEM or DER server certificate chain for `--remote-bind`.
        #[arg(long, requires = "remote_bind")]
        tls_cert: Option<PathBuf>,
        /// PEM or DER server private key for `--remote-bind`.
        #[arg(long, requires = "remote_bind")]
        tls_key: Option<PathBuf>,
        /// PEM or DER client CA trust anchors for mandatory mTLS authentication.
        #[arg(long, requires = "remote_bind")]
        tls_client_ca: Option<PathBuf>,
        /// Allow classical X25519 fallback when a peer lacks RFC 10024 `X25519MLKEM768`.
        #[arg(long, requires = "remote_bind")]
        allow_classical_tls: bool,
    },
    /// Start a detached per-user process and wait for a successful connection.
    Start,
    /// Inspect a running service. Does not create or start one.
    Status,
    /// Request orderly shutdown; admitted changes finish before exit.
    Stop,
    /// Render a read-only OS user service definition (systemd, launchd, or Windows Task Scheduler).
    Unit {
        /// Target platform (`linux`, `macos`, or `windows`). Defaults to the current OS.
        #[arg(long, value_parser = ["linux", "macos", "windows"])]
        platform: Option<String>,
        /// Explicit sigy executable path to embed. Defaults to the current binary path.
        #[arg(long)]
        executable: Option<PathBuf>,
        /// Optional single-host capacity profile (`desktop_local`, `small_server_arm64`, `dedicated_storage_host`).
        #[arg(long, value_parser = ["desktop_local", "small_server_arm64", "dedicated_storage_host"])]
        host_profile: Option<String>,
        /// Explicit non-default local/external media volume root to annotate in the unit environment.
        #[arg(long)]
        media_store_root: Option<PathBuf>,
        /// Explicit bounded scratch directory to annotate in the unit environment.
        #[arg(long)]
        scratch_dir: Option<PathBuf>,
        /// Service cgroup / advisory memory ceiling in MiB (256..=65536).
        #[arg(long)]
        memory_max_mib: Option<u32>,
    },
}

/// Optional host profile and volume overrides for [`execute_unit`].
#[derive(Debug, Default)]
pub struct UnitProfileOptions<'a> {
    pub host_profile: Option<&'a str>,
    pub media_store_root: Option<&'a Path>,
    pub scratch_dir: Option<&'a Path>,
    pub memory_max_mib: Option<u32>,
}

/// Render a read-only OS service definition without contacting any running service or modifying OS state.
pub fn execute_unit(
    directory: &Path,
    platform: Option<&str>,
    executable: Option<&Path>,
    options: &UnitProfileOptions<'_>,
    json: bool,
) -> Result<()> {
    let target = match platform {
        Some(raw) => ServicePlatform::parse(raw)?,
        None => ServicePlatform::host(),
    };
    let exe_path = match executable {
        Some(path) => path.to_path_buf(),
        None => std::env::current_exe()?,
    };
    let host_profile = options
        .host_profile
        .map(HostDeploymentProfile::parse)
        .transpose()?;
    let spec = ServiceUnitSpec {
        platform: target,
        executable: exe_path.display().to_string(),
        data_dir: directory.display().to_string(),
        host_profile,
        media_store_root: options.media_store_root.map(|p| p.display().to_string()),
        scratch_dir: options.scratch_dir.map(|p| p.display().to_string()),
        memory_max_mib: options.memory_max_mib,
    };
    let rendered = render_unit(&spec)?;
    let mut stdout = io::stdout().lock();
    if json {
        serde_json::to_writer_pretty(&mut stdout, &rendered)?;
        writeln!(stdout)?;
    } else {
        write!(stdout, "{}", rendered.content)?;
    }
    Ok(())
}

#[cfg(unix)]
pub fn detach_if_requested(command: &super::Command) -> Result<()> {
    if matches!(
        command,
        super::Command::Service {
            command: ServiceCommand::Run {
                background: true,
                ..
            }
        }
    ) {
        rustix::process::setsid()?;
    }
    Ok(())
}

pub async fn execute(directory: &Path, command: &ServiceCommand) -> Result<Option<Snapshot>> {
    match command {
        ServiceCommand::Run {
            background: _,
            remote_bind,
            tls_cert,
            tls_key,
            tls_client_ca,
            allow_classical_tls,
        } => {
            let library = Library::open(directory, false)?;
            if let Some(addr) = remote_bind {
                let (Some(cert), Some(key), Some(ca)) =
                    (tls_cert.clone(), tls_key.clone(), tls_client_ca.clone())
                else {
                    return Err(
                        "mTLS remote listener requires --tls-cert, --tls-key, and --tls-client-ca"
                            .into(),
                    );
                };
                let tls = sigy_service::remote_tls::RemoteTlsServerConfig {
                    cert_chain_path: cert,
                    private_key_path: key,
                    client_ca_path: ca,
                    require_pq_hybrid: !*allow_classical_tls,
                };
                control::run_with_remote(library, *addr, tls, None, shutdown_signal()).await?;
            } else {
                control::run(library, shutdown_signal()).await?;
            }
            Ok(None)
        }
        ServiceCommand::Start => start(directory).await.map(Some),
        ServiceCommand::Status => Ok(Some(
            control::request(directory, Operation::Status {}).await?,
        )),
        ServiceCommand::Stop => Ok(Some(control::request(directory, Operation::Stop {}).await?)),
        ServiceCommand::Unit { .. } => Ok(None),
    }
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        if let Ok(mut terminate) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => (),
                _ = terminate.recv() => (),
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

async fn start(directory: &Path) -> Result<Snapshot> {
    // Start is idempotent only after successfully verifying the current endpoint.
    if let Ok(snapshot) = control::request(directory, Operation::Status {}).await {
        return Ok(snapshot);
    }
    // Validate before spawning. The child acquires ownership again, closing the
    // race with another simultaneous starter without permitting two writers.
    drop(Library::open(directory, false)?);
    let directory = directory.canonicalize()?;
    #[cfg(target_os = "linux")]
    if crate::delegation::available() {
        return crate::delegation::start(&directory).await;
    }
    let mut child = StartingChild(Some(ServiceChild::spawn(&directory)?));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        if let Some(process) = child.0.as_mut()
            && let Some(status) = process.exited()?
        {
            return Err(format!(
                "service exited during startup ({status}); run `service run` to inspect the error"
            )
            .into());
        }
        if let Ok(Ok(snapshot)) =
            tokio::time::timeout_at(deadline, control::request(&directory, Operation::Status {}))
                .await
        {
            // Ownership has transferred to the running service. Dropping Child
            // releases the parent handle without terminating that process.
            if snapshot.service.as_ref().map(|service| service.process_id)
                == child.0.as_ref().map(ServiceChild::id)
            {
                child.0.take();
            }
            return Ok(snapshot);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("service did not become ready; run `service run` to inspect the error".into())
}

/// A failed starter must not leave behind a child whose readiness is unknown.
struct StartingChild(Option<ServiceChild>);

impl Drop for StartingChild {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            child.terminate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_unit_renders_all_platforms_in_text_and_json() -> Result<()> {
        let dir = Path::new("/tmp/sigy-unit-test");
        let exe = Path::new("/usr/local/bin/sigy");
        let defaults = UnitProfileOptions::default();
        for platform in ["linux", "macos", "windows"] {
            execute_unit(dir, Some(platform), Some(exe), &defaults, false)?;
            execute_unit(dir, Some(platform), Some(exe), &defaults, true)?;
        }
        let profiled = UnitProfileOptions {
            host_profile: Some("small_server_arm64"),
            media_store_root: Some(Path::new("/mnt/media")),
            scratch_dir: Some(Path::new("/var/tmp/sigy")),
            memory_max_mib: Some(1_024),
        };
        execute_unit(dir, Some("linux"), Some(exe), &profiled, false)?;
        assert!(execute_unit(dir, Some("unknown-os"), Some(exe), &defaults, false).is_err());
        Ok(())
    }
}

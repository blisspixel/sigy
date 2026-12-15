//! Cross-platform OS-level worker network sandboxing seam (Decision 0137).
//!
//! Wraps local worker, decoder, and audio helper processes in kernel network isolation
//! whenever the host platform supports it:
//! - macOS: Darwin Seatbelt (`/usr/bin/sandbox-exec`) unconditionally enforces
//!   `(deny network*)` and restricted `(deny file-write*)`.
//! - Linux: unprivileged user+network namespace (`unshare --user --net`) when host
//!   kernel/AppArmor policy allows it.
//! - Windows: Job Objects enforce memory, CPU, and process limits without a kernel
//!   network sandbox; reported truthfully as unavailable unless strict mode
//!   (`SIGY_REQUIRE_NETWORK_SANDBOX=1`) requests fail-closed refusal.

use std::{ffi::OsStr, path::PathBuf};

use crate::{Error, Result};

/// Set to `1` to require kernel network sandboxing and fail closed on hosts where it
/// is unavailable (for example Windows or Linux hosts blocking unprivileged userns).
pub const REQUIRE_NETWORK_SANDBOX_ENV: &str = "SIGY_REQUIRE_NETWORK_SANDBOX";

/// Measured host capability for OS-level worker network sandboxing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkIsolation {
    /// Host kernel actively denies outbound/inbound worker sockets.
    KernelDenied {
        mechanism: &'static str,
        detail: &'static str,
    },
    /// Host does not currently enforce kernel network isolation for unprivileged workers.
    Unavailable { reason: &'static str },
}

/// Execution role selecting the sandbox policy for one spawned child process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxRole {
    /// Local ASR, translation, or planning worker writing only inside `scratch`.
    Worker {
        scratch: PathBuf,
        single_process: bool,
    },
    /// Local media decoder (`FFmpeg`) consuming local files or byte pipes only.
    Decoder,
    /// Child-local bounded audio output helper (`--internal-audio-output-v1`).
    AudioOutput,
}

/// Inspect whether this host can enforce kernel-level worker network isolation.
#[must_use]
pub fn probe_network_isolation() -> NetworkIsolation {
    #[cfg(target_os = "macos")]
    {
        match crate::native_macos::preflight() {
            Ok(()) => NetworkIsolation::KernelDenied {
                mechanism: "macos_seatbelt",
                detail: "Darwin Seatbelt (/usr/bin/sandbox-exec) enforces kernel (deny network*) and restricted file writes for workers, decoders, and audio helpers.",
            },
            Err(_) => NetworkIsolation::Unavailable {
                reason: "macOS /usr/bin/sandbox-exec preflight failed on this host.",
            },
        }
    }
    #[cfg(target_os = "linux")]
    {
        if linux_unshare_flag().is_some() {
            NetworkIsolation::KernelDenied {
                mechanism: "linux_user_netns",
                detail: "Linux unprivileged network namespace (unshare --user --net) isolates workers from host and external networks.",
            }
        } else {
            NetworkIsolation::Unavailable {
                reason: "Linux unprivileged user/network namespaces are blocked by host policy (for example AppArmor restrict_unprivileged_userns). Resource bounds still apply via cgroup v2, not network isolation.",
            }
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        NetworkIsolation::Unavailable {
            reason: "Windows Job Objects bound memory, CPU, and process count without an OS network sandbox. Offline worker flags and protocol whitelists remain active.",
        }
    }
}

/// Whether `SIGY_REQUIRE_NETWORK_SANDBOX=1` requests strict fail-closed refusal when
/// kernel network sandboxing is unavailable.
#[must_use]
pub fn require_network_sandbox() -> bool {
    std::env::var(REQUIRE_NETWORK_SANDBOX_ENV).as_deref() == Ok("1")
}

/// Create a zero-shell `tokio::process::Command` for `program`, wrapped in the host's
/// kernel network sandbox when supported.
///
/// # Errors
/// Fails closed if macOS Seatbelt fails, if the scratch policy path is invalid, or if
/// `SIGY_REQUIRE_NETWORK_SANDBOX=1` is set on a host without kernel network isolation.
pub fn command(program: impl AsRef<OsStr>, role: &SandboxRole) -> Result<tokio::process::Command> {
    let program = program.as_ref();
    #[cfg(target_os = "macos")]
    {
        let policy = match role {
            SandboxRole::Worker {
                scratch,
                single_process,
            } => crate::native_macos::SeatbeltPolicy::worker(scratch, *single_process),
            SandboxRole::Decoder => crate::native_macos::SeatbeltPolicy::decoder(),
            SandboxRole::AudioOutput => crate::native_macos::SeatbeltPolicy::audio_output(),
        };
        crate::native_macos::command(program, &policy)
            .map_err(|_| Error::Acquisition("macOS Seatbelt sandbox unavailable"))
    }
    #[cfg(target_os = "linux")]
    {
        let _ = role;
        if let Some(map_flag) = linux_unshare_flag() {
            let mut cmd = tokio::process::Command::new("/usr/bin/unshare");
            cmd.args(["--user", "--net", map_flag, "--"]).arg(program);
            return Ok(cmd);
        }
        if require_network_sandbox() {
            return Err(Error::Acquisition(
                "OS network sandbox required (SIGY_REQUIRE_NETWORK_SANDBOX=1) but unavailable on this Linux host",
            ));
        }
        Ok(tokio::process::Command::new(program))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = role;
        if require_network_sandbox() {
            return Err(Error::Acquisition(
                "OS network sandbox required (SIGY_REQUIRE_NETWORK_SANDBOX=1) but unavailable on this platform",
            ));
        }
        Ok(tokio::process::Command::new(program))
    }
}

#[cfg(target_os = "linux")]
fn linux_unshare_flag() -> Option<&'static str> {
    static FLAG: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *FLAG.get_or_init(|| {
        if !std::path::Path::new("/usr/bin/unshare").is_file() {
            return None;
        }
        for flag in ["--map-current-user", "--map-root-user"] {
            let ok = std::process::Command::new("/usr/bin/unshare")
                .args(["--user", "--net", flag, "--", "/bin/true"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if ok {
                return Some(flag);
            }
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use std::{
        io,
        net::{TcpListener, TcpStream},
        process::Stdio,
        time::Duration,
    };

    use super::*;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;
    const EGRESS_ENV: &str = "SIGY_TEST_SANDBOX_EGRESS_ADDR";

    #[test]
    fn sandbox_egress_probe_child() {
        let Ok(addr) = std::env::var(EGRESS_ENV) else {
            return;
        };
        let Ok(socket_addr) = addr.parse() else {
            std::process::exit(99);
        };
        match TcpStream::connect_timeout(&socket_addr, Duration::from_secs(2)) {
            Ok(_) => std::process::exit(0),
            Err(_) => std::process::exit(42),
        }
    }

    #[tokio::test]
    async fn network_sandbox_blocks_live_loopback_egress_when_kernel_isolation_is_active()
    -> TestResult {
        let isolation = probe_network_isolation();
        match isolation {
            NetworkIsolation::KernelDenied { mechanism, .. } => {
                let listener = TcpListener::bind("127.0.0.1:0")?;
                listener.set_nonblocking(true)?;
                let addr = listener.local_addr()?.to_string();

                let mut cmd = command(std::env::current_exe()?, &SandboxRole::Decoder)?;
                let status = cmd
                    .args([
                        "--exact",
                        "execution::sandbox::tests::sandbox_egress_probe_child",
                        "--nocapture",
                    ])
                    .env(EGRESS_ENV, &addr)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .await?;
                assert_eq!(
                    status.code(),
                    Some(42),
                    "{mechanism} failed to block outbound TCP connect"
                );
                assert!(matches!(
                    listener.accept(),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock
                ));
            }
            NetworkIsolation::Unavailable { reason } => {
                assert_ne!(reason, "");
                if cfg!(target_os = "macos") {
                    return Err("macOS Seatbelt network isolation unexpectedly unavailable".into());
                }
            }
        }
        Ok(())
    }

    #[test]
    fn strict_network_sandbox_env_fails_closed_when_unavailable() -> TestResult {
        if matches!(
            probe_network_isolation(),
            NetworkIsolation::Unavailable { .. }
        ) {
            let output = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "execution::sandbox::tests::strict_sandbox_child",
                    "--nocapture",
                ])
                .env(REQUIRE_NETWORK_SANDBOX_ENV, "1")
                .env("SIGY_TEST_STRICT_SANDBOX_CHILD", "1")
                .stdin(Stdio::null())
                .output()?;
            assert!(
                output.status.success(),
                "strict sandbox child failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        Ok(())
    }

    #[test]
    fn strict_sandbox_child() {
        if std::env::var("SIGY_TEST_STRICT_SANDBOX_CHILD").as_deref() != Ok("1") {
            return;
        }
        assert!(require_network_sandbox());
        assert!(command("sigy-unused-probe", &SandboxRole::Decoder).is_err());
    }
}

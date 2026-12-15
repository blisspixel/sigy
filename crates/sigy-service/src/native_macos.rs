//! macOS native Seatbelt containment and SBPL policy construction (Decision 0137).
//!
//! Combines Darwin Seatbelt (`/usr/bin/sandbox-exec`) kernel enforcement of
//! `(deny network*)`, restricted `(deny file-write*)`, and optional `(deny process-fork)`
//! with `processkit` process-group (`killpg` + Darwin `proc_pidinfo` start-time anchor)
//! teardown. Whole-tree kernel RSS and CPU accounting remain Windows Job Object and
//! delegated Linux cgroup v2 capabilities; macOS reports `process_group` honestly without
//! claiming whole-tree RSS/CPU measurement.

use std::{
    fmt::Write as _,
    io,
    path::{Path, PathBuf},
};

/// System path to the Darwin Seatbelt sandbox launcher (zero shell).
pub const SANDBOX_EXEC_PATH: &str = "/usr/bin/sandbox-exec";

/// Declarative Seatbelt profile applied to one macOS child process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatbeltPolicy {
    writable_dir: Option<PathBuf>,
    deny_fork: bool,
}

impl SeatbeltPolicy {
    /// Policy for an analysis worker (`whisper.cpp` / `llama.cpp`) allowed to write only
    /// inside its isolated task scratch directory and `/dev/null`, with all network denied.
    #[must_use]
    pub fn worker(scratch: &Path, single_process: bool) -> Self {
        Self {
            writable_dir: Some(scratch.to_path_buf()),
            deny_fork: single_process,
        }
    }

    /// Policy for a local media decoder (`FFmpeg`) receiving local files or pipes only.
    #[must_use]
    pub const fn decoder() -> Self {
        Self {
            writable_dir: None,
            deny_fork: false,
        }
    }

    /// Policy for the child-local `CoreAudio` output helper (`--internal-audio-output-v1`).
    #[must_use]
    pub const fn audio_output() -> Self {
        Self {
            writable_dir: None,
            deny_fork: false,
        }
    }
}

/// Build a strict Darwin Seatbelt Profile Language (SBPL) policy string.
///
/// Every generated profile unconditionally denies all kernel network operations
/// (`(deny network*)`) and denies all filesystem writes except `/dev/null` and any
/// explicitly validated absolute scratch directory.
///
/// # Errors
/// Refuses relative, non-UTF-8, or control-character-bearing scratch paths.
pub fn build_sbpl(policy: &SeatbeltPolicy) -> io::Result<String> {
    let mut sbpl = String::from(
        "(version 1)\n(allow default)\n(deny network*)\n(deny file-write*)\n(allow file-write* (literal \"/dev/null\"))\n",
    );
    if policy.deny_fork {
        sbpl.push_str("(deny process-fork)\n");
    }
    if let Some(dir) = &policy.writable_dir {
        let mut allowed = Vec::new();
        let canonical = resolve_writable_dir(dir)?;
        allowed.push(canonical.clone());
        if dir != &canonical {
            allowed.push(dir.clone());
        }
        for path in allowed {
            let escaped = escape_sbpl_path(&path)?;
            let _ = writeln!(sbpl, "(allow file-write* (subpath \"{escaped}\"))");
        }
    }
    Ok(sbpl)
}

fn resolve_writable_dir(dir: &Path) -> io::Result<PathBuf> {
    if !dir.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Seatbelt writable scratch path must be absolute",
        ));
    }
    if dir.exists() {
        return dir.canonicalize();
    }
    if let (Some(parent), Some(name)) = (dir.parent(), dir.file_name())
        && parent.exists()
    {
        return Ok(parent.canonicalize()?.join(name));
    }
    #[cfg(target_os = "macos")]
    {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Seatbelt writable scratch directory does not exist",
        ))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(dir.to_path_buf())
    }
}

fn escape_sbpl_path(path: &Path) -> io::Result<String> {
    let text = path.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Seatbelt path is not valid UTF-8",
        )
    })?;
    if text.is_empty() || text.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Seatbelt path contains control characters",
        ));
    }
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            other => escaped.push(other),
        }
    }
    Ok(escaped)
}

/// Probe once whether macOS `/usr/bin/sandbox-exec` can enforce `(deny network*)`.
///
/// # Errors
/// Fails closed if `/usr/bin/sandbox-exec` is absent or refuses the probe profile.
#[cfg(target_os = "macos")]
pub fn preflight() -> io::Result<()> {
    static STATUS: std::sync::OnceLock<std::result::Result<(), String>> =
        std::sync::OnceLock::new();
    STATUS
        .get_or_init(probe_seatbelt)
        .clone()
        .map_err(io::Error::other)
}

#[cfg(target_os = "macos")]
fn probe_seatbelt() -> std::result::Result<(), String> {
    if !Path::new(SANDBOX_EXEC_PATH).is_file() {
        return Err("macOS /usr/bin/sandbox-exec is unavailable".into());
    }
    let status = std::process::Command::new(SANDBOX_EXEC_PATH)
        .args([
            "-p",
            "(version 1)(allow default)(deny network*)(deny file-write*)",
            "--",
            "/usr/bin/true",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|error| format!("macOS Seatbelt preflight failed: {error}"))?;
    if !status.success() {
        return Err("macOS Seatbelt preflight profile was rejected by the kernel".into());
    }
    Ok(())
}

/// Build a zero-shell `tokio::process::Command` wrapped in `/usr/bin/sandbox-exec`.
///
/// # Errors
/// Fails closed if Seatbelt preflight fails or the policy path is invalid.
#[cfg(target_os = "macos")]
pub fn command(
    program: &std::ffi::OsStr,
    policy: &SeatbeltPolicy,
) -> io::Result<tokio::process::Command> {
    preflight()?;
    let sbpl = build_sbpl(policy)?;
    let mut cmd = tokio::process::Command::new(SANDBOX_EXEC_PATH);
    cmd.arg("-p").arg(sbpl).arg("--").arg(program);
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn sbpl_profiles_always_deny_network_and_restrict_writes() -> TestResult {
        let decoder = build_sbpl(&SeatbeltPolicy::decoder())?;
        assert!(decoder.contains("(version 1)"));
        assert!(decoder.contains("(deny network*)"));
        assert!(decoder.contains("(deny file-write*)"));
        assert!(decoder.contains("(allow file-write* (literal \"/dev/null\"))"));
        assert!(!decoder.contains("(deny process-fork)"));

        let scratch_dir = tempfile::tempdir()?;
        let worker = build_sbpl(&SeatbeltPolicy::worker(scratch_dir.path(), true))?;
        assert!(worker.contains("(deny network*)"));
        assert!(worker.contains("(deny process-fork)"));
        assert!(worker.contains("(allow file-write* (subpath \""));

        // Relative paths and control characters are refused.
        assert!(
            build_sbpl(&SeatbeltPolicy::worker(
                Path::new("relative/scratch"),
                false
            ))
            .is_err()
        );
        let bad_root = if cfg!(windows) {
            PathBuf::from("C:\\bad\npath")
        } else {
            PathBuf::from("/tmp/bad\npath")
        };
        assert!(build_sbpl(&SeatbeltPolicy::worker(&bad_root, false)).is_err());
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_seatbelt_enforces_file_write_boundaries_and_preflight() -> TestResult {
        preflight()?;
        let allowed = tempfile::tempdir()?;
        let denied = tempfile::tempdir()?;
        let ok_file = allowed.path().join("inside.txt");
        let blocked_file = denied.path().join("outside.txt");

        let mut ok_cmd = command(
            std::ffi::OsStr::new("/usr/bin/touch"),
            &SeatbeltPolicy::worker(allowed.path(), true),
        )?;
        let ok_status = ok_cmd
            .arg(&ok_file)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await?;
        assert!(ok_status.success(), "touch inside scratch failed");
        assert!(ok_file.is_file());

        let mut blocked_cmd = command(
            std::ffi::OsStr::new("/usr/bin/touch"),
            &SeatbeltPolicy::worker(allowed.path(), true),
        )?;
        let blocked_status = blocked_cmd
            .arg(&blocked_file)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await?;
        assert!(
            !blocked_status.success(),
            "Seatbelt failed to block write outside scratch"
        );
        assert!(!blocked_file.exists());
        Ok(())
    }
}

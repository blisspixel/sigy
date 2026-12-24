//! Delegated `systemd --user` runner for Linux workspace tests.
//!
//! `sigy-service` unit tests that exercise real Linux native containment require the
//! test process itself to be `MainPID` inside a `sigy-*.service/sigy-control` cgroup
//! leaf. When `cargo verify` or `cargo verify-media` runs on a Linux host with a
//! delegated user manager, Cargo invokes this subcommand via
//! `CARGO_TARGET_<TRIPLE>_RUNNER` so each test binary runs in its own transient unit.

use std::{ffi::OsString, process::ExitCode};

#[cfg(target_os = "linux")]
use std::{
    env,
    path::Path,
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

#[cfg(target_os = "linux")]
const SYSTEMD_RUN: &str = "/usr/bin/systemd-run";

/// Return `(env_key, env_value)` for `CARGO_TARGET_<TRIPLE>_RUNNER` when this host
/// supports delegated `systemd --user` transient units.
pub(crate) fn cargo_runner_env() -> Option<(String, OsString)> {
    #[cfg(target_os = "linux")]
    {
        if env::var_os("SIGY_XTASK_NO_DELEGATED_RUNNER").is_some() {
            return None;
        }
        if !Path::new(SYSTEMD_RUN).is_file() {
            return None;
        }
        let exe = env::current_exe().ok()?;
        let exe_text = exe.to_str()?;
        if exe_text.is_empty() || exe_text.chars().any(char::is_whitespace) {
            return None;
        }
        let triple = host_target_triple()?;
        if !probe_delegation() {
            return None;
        }
        Some((
            runner_env_key(&triple),
            OsString::from(format!("{exe_text} linux-test-runner")),
        ))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Execute one test binary inside a delegated transient `sigy-*.service` user unit.
pub(crate) fn exec_in_unit(mut args: impl Iterator<Item = String>) -> ExitCode {
    #[cfg(target_os = "linux")]
    {
        let Some(program) = args.next() else {
            eprintln!("sigy-xtask: linux-test-runner requires a target executable");
            return ExitCode::FAILURE;
        };
        let rest: Vec<String> = args.collect();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let unit = format!("sigy-xtask-{}-{nanos}.service", std::process::id());
        let mut command = Command::new(SYSTEMD_RUN);
        command.args([
            "--user",
            "--quiet",
            "--wait",
            "--pipe",
            "--collect",
            "--service-type=exec",
            "--expand-environment=no",
            "--unit",
            &unit,
            "--property=Delegate=cpu memory pids",
            "--property=DelegateSubgroup=sigy-control",
            "--property=KillMode=control-group",
            "--property=SendSIGKILL=yes",
            "--property=TimeoutStopSec=5s",
        ]);
        if let Ok(cwd) = env::current_dir()
            && let Some(cwd_str) = cwd.to_str()
        {
            command.arg(format!("--working-directory={cwd_str}"));
        }
        if let Some(bus) = dbus_address() {
            command.env("DBUS_SESSION_BUS_ADDRESS", &bus);
        }
        for (key, value) in env::vars() {
            if should_forward_env(&key, &value) {
                command.arg(format!("--setenv={key}={value}"));
            }
        }
        command.arg("--").arg(&program).args(&rest);
        match command.status() {
            Ok(status) => exit_code_from_status(status.code()),
            Err(error) => {
                eprintln!("sigy-xtask: failed to launch delegated test unit: {error}");
                ExitCode::FAILURE
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = args.next();
        eprintln!("sigy-xtask: linux-test-runner is only supported on Linux");
        ExitCode::FAILURE
    }
}

#[cfg(any(target_os = "linux", test))]
fn runner_env_key(triple: &str) -> String {
    format!(
        "CARGO_TARGET_{}_RUNNER",
        triple.to_ascii_uppercase().replace('-', "_")
    )
}

#[cfg(any(target_os = "linux", test))]
fn exit_code_from_status(code: Option<i32>) -> ExitCode {
    match code {
        Some(0) => ExitCode::SUCCESS,
        Some(value) => u8::try_from(value).map_or(ExitCode::FAILURE, ExitCode::from),
        None => ExitCode::FAILURE,
    }
}

#[cfg(any(target_os = "linux", test))]
fn should_forward_env(key: &str, value: &str) -> bool {
    let mut bytes = key.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    let valid_key = (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    let max_len = if key == "PATH" { 32_768 } else { 4096 };
    valid_key
        && key.len() <= 256
        && value.len() <= max_len
        && !value.chars().any(|ch| matches!(ch, '\0' | '\n' | '\r'))
}

#[cfg(target_os = "linux")]
fn dbus_address() -> Option<String> {
    if let Ok(existing) = env::var("DBUS_SESSION_BUS_ADDRESS")
        && !existing.is_empty()
    {
        return Some(existing);
    }
    if let Ok(runtime) = env::var("XDG_RUNTIME_DIR") {
        let candidate = Path::new(&runtime).join("bus");
        if candidate.exists() {
            return Some(format!("unix:path={}", candidate.display()));
        }
    }
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let uid = status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|rest| rest.split_whitespace().nth(1))?;
    let candidate = Path::new("/run/user").join(uid).join("bus");
    candidate
        .exists()
        .then(|| format!("unix:path={}", candidate.display()))
}

#[cfg(target_os = "linux")]
fn host_target_triple() -> Option<String> {
    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let output = Command::new(rustc)
        .arg("-vV")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix("host: "))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

#[cfg(target_os = "linux")]
fn probe_delegation() -> bool {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let unit = format!("sigy-xtask-probe-{}-{nanos}.service", std::process::id());
    let mut command = Command::new(SYSTEMD_RUN);
    command
        .args([
            "--user",
            "--quiet",
            "--wait",
            "--collect",
            "--service-type=exec",
            "--expand-environment=no",
            "--unit",
            &unit,
            "--property=Delegate=cpu memory pids",
            "--property=DelegateSubgroup=sigy-control",
            "--property=KillMode=control-group",
            "--property=SendSIGKILL=yes",
            "--property=TimeoutStopSec=5s",
            "--",
            "/bin/true",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(bus) = dbus_address() {
        command.env("DBUS_SESSION_BUS_ADDRESS", bus);
    }
    command.status().is_ok_and(|status| status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runner_env_key_formats_target_triples() {
        assert_eq!(
            runner_env_key("aarch64-unknown-linux-gnu"),
            "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUNNER"
        );
        assert_eq!(
            runner_env_key("x86_64-unknown-linux-gnu"),
            "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER"
        );
    }

    #[test]
    fn env_filter_accepts_normal_vars_and_rejects_malformed_or_oversized() {
        assert!(should_forward_env("CARGO_PKG_NAME", "sigy-service"));
        assert!(!should_forward_env("", "value"));
        assert!(!should_forward_env("BAD=KEY", "value"));
        assert!(!should_forward_env(
            "CARGO_BIN_EXE_sigy-desktop",
            "/bin/sigy-desktop"
        ));
        assert!(!should_forward_env("1BAD", "value"));
        assert!(!should_forward_env("KEY", "line1\nline2"));
        assert!(!should_forward_env("KEY", &"x".repeat(4097)));
    }

    #[test]
    fn exit_code_conversion_maps_zero_and_nonzero_safely() {
        assert_eq!(exit_code_from_status(Some(0)), ExitCode::SUCCESS);
        assert_eq!(exit_code_from_status(Some(101)), ExitCode::from(101));
        assert_eq!(exit_code_from_status(Some(300)), ExitCode::FAILURE);
        assert_eq!(exit_code_from_status(None), ExitCode::FAILURE);
    }
}

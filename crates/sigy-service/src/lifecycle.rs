//! Cross-platform OS service lifecycle templates and validators (`systemd --user`,
//! macOS `launchd`, and Windows Task Scheduler).
//!
//! All functions in this module are pure, read-only, and deterministic: they render
//! inspectable user-level service definitions with explicit `--data-dir` and zero shell
//! interpolation without modifying any OS service manager automatically.

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

const MAX_PATH_BYTES: usize = 4_096;

/// Target OS user-level service manager supported by Sigy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServicePlatform {
    LinuxSystemdUser,
    MacosLaunchd,
    WindowsTaskScheduler,
}

impl ServicePlatform {
    /// Current compile-time host platform default.
    #[must_use]
    pub const fn host() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::MacosLaunchd
        }
        #[cfg(target_os = "windows")]
        {
            Self::WindowsTaskScheduler
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Self::LinuxSystemdUser
        }
    }

    /// Parse a short CLI platform token (`linux`, `macos`, `windows`).
    ///
    /// # Errors
    /// Refuses unknown platform names.
    pub fn parse(token: &str) -> Result<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "linux" | "systemd" | "linux_systemd_user" => Ok(Self::LinuxSystemdUser),
            "macos" | "darwin" | "launchd" | "macos_launchd" => Ok(Self::MacosLaunchd),
            "windows" | "win" | "windows_task_scheduler" => Ok(Self::WindowsTaskScheduler),
            _ => Err(Error::InvalidInput("service lifecycle platform")),
        }
    }

    /// Concise display label for CLI and desktop UI.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::LinuxSystemdUser => "Linux (systemd --user)",
            Self::MacosLaunchd => "macOS (launchd LaunchAgent)",
            Self::WindowsTaskScheduler => "Windows (Task Scheduler)",
        }
    }

    /// Canonical filename for the generated service definition.
    #[must_use]
    pub const fn unit_name(self) -> &'static str {
        match self {
            Self::LinuxSystemdUser => "sigy-service.service",
            Self::MacosLaunchd => "com.sigy.service.plist",
            Self::WindowsTaskScheduler => "SigyService.xml",
        }
    }
}

/// Validated inputs used to render an OS service definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceUnitSpec {
    pub platform: ServicePlatform,
    pub executable: String,
    pub data_dir: String,
}

impl ServiceUnitSpec {
    /// Validate executable and library paths against control characters and empty values.
    ///
    /// # Errors
    /// Refuses empty, overlong, or control-bearing paths.
    pub fn validate(&self) -> Result<()> {
        validate_service_path(&self.executable, "service executable path")?;
        validate_service_path(&self.data_dir, "service data directory path")?;
        Ok(())
    }
}

/// Deterministic, inspectable user-level OS service definition and operator instructions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenderedServiceUnit {
    pub platform: ServicePlatform,
    pub platform_label: String,
    pub unit_name: String,
    pub install_hint_path: String,
    pub content: String,
    pub activation_commands: Vec<String>,
    pub notes: Vec<String>,
}

/// Render a deterministic user-level OS service unit for `spec` with zero shell interpolation.
///
/// # Errors
/// Fails closed if either path is empty, overlong, or contains control characters.
pub fn render_unit(spec: &ServiceUnitSpec) -> Result<RenderedServiceUnit> {
    spec.validate()?;
    match spec.platform {
        ServicePlatform::LinuxSystemdUser => Ok(render_linux_systemd(spec)),
        ServicePlatform::MacosLaunchd => Ok(render_macos_launchd(spec)),
        ServicePlatform::WindowsTaskScheduler => Ok(render_windows_task(spec)),
    }
}

fn validate_service_path(value: &str, field: &'static str) -> Result<()> {
    if value.trim().is_empty()
        || value.len() > MAX_PATH_BYTES
        || value.chars().any(char::is_control)
    {
        return Err(Error::InvalidInput(field));
    }
    Ok(())
}

fn render_linux_systemd(spec: &ServiceUnitSpec) -> RenderedServiceUnit {
    let exe = escape_systemd_arg(&spec.executable);
    let dir = escape_systemd_arg(&spec.data_dir);
    let content = format!(
        "[Unit]\n\
         Description=Sigy local-first signals service\n\
         After=default.target\n\
         \n\
         [Service]\n\
         Type=exec\n\
         ExecStart=\"{exe}\" --data-dir \"{dir}\" service run\n\
         Restart=on-failure\n\
         RestartSec=3s\n\
         Delegate=cpu memory pids\n\
         DelegateSubgroup=sigy-control\n\
         KillMode=control-group\n\
         SendSIGKILL=yes\n\
         TimeoutStopSec=5s\n\
         UMask=0077\n\
         Environment=SIGY_DELEGATED_LAUNCH=1\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    );
    RenderedServiceUnit {
        platform: ServicePlatform::LinuxSystemdUser,
        platform_label: ServicePlatform::LinuxSystemdUser.label().to_owned(),
        unit_name: ServicePlatform::LinuxSystemdUser.unit_name().to_owned(),
        install_hint_path: "~/.config/systemd/user/sigy-service.service".to_owned(),
        content,
        activation_commands: vec![
            "mkdir -p ~/.config/systemd/user".to_owned(),
            "sigy --data-dir <path> service unit --platform linux > ~/.config/systemd/user/sigy-service.service".to_owned(),
            "systemctl --user daemon-reload".to_owned(),
            "systemctl --user enable --now sigy-service.service".to_owned(),
        ],
        notes: vec![
            "Delegates cpu, memory, and pids controllers so native workers run in bounded sub-cgroups.".to_owned(),
            "UMask=0077 keeps catalog, IPC endpoint, and diagnostics strictly owner-private.".to_owned(),
            "Never modifies systemd automatically; write and enable explicitly as the local user.".to_owned(),
        ],
    }
}

fn render_macos_launchd(spec: &ServiceUnitSpec) -> RenderedServiceUnit {
    let exe = escape_xml(&spec.executable);
    let dir = escape_xml(&spec.data_dir);
    let content = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
           <key>Label</key>\n\
           <string>com.sigy.service</string>\n\
           <key>ProgramArguments</key>\n\
           <array>\n\
             <string>{exe}</string>\n\
             <string>--data-dir</string>\n\
             <string>{dir}</string>\n\
             <string>service</string>\n\
             <string>run</string>\n\
           </array>\n\
           <key>RunAtLoad</key>\n\
           <true/>\n\
           <key>KeepAlive</key>\n\
           <dict>\n\
             <key>SuccessfulExit</key>\n\
             <false/>\n\
           </dict>\n\
           <key>ProcessType</key>\n\
           <string>Background</string>\n\
           <key>Umask</key>\n\
           <integer>63</integer>\n\
         </dict>\n\
         </plist>\n"
    );
    RenderedServiceUnit {
        platform: ServicePlatform::MacosLaunchd,
        platform_label: ServicePlatform::MacosLaunchd.label().to_owned(),
        unit_name: ServicePlatform::MacosLaunchd.unit_name().to_owned(),
        install_hint_path: "~/Library/LaunchAgents/com.sigy.service.plist".to_owned(),
        content,
        activation_commands: vec![
            "mkdir -p ~/Library/LaunchAgents".to_owned(),
            "sigy --data-dir <path> service unit --platform macos > ~/Library/LaunchAgents/com.sigy.service.plist".to_owned(),
            "launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.sigy.service.plist".to_owned(),
            "launchctl kickstart -k gui/$(id -u)/com.sigy.service".to_owned(),
        ],
        notes: vec![
            "Passes explicit ProgramArguments directly to launchd with zero shell evaluation.".to_owned(),
            "Umask 63 (octal 0077) keeps local library files and IPC sockets owner-private.".to_owned(),
            "Worker containment uses Seatbelt (/usr/bin/sandbox-exec) and process groups; RSS cgroup caps do not exist on macOS.".to_owned(),
        ],
    }
}

fn render_windows_task(spec: &ServiceUnitSpec) -> RenderedServiceUnit {
    let exe = escape_xml(&spec.executable);
    let quoted_dir = format!("\"{}\"", spec.data_dir.replace('"', "\"\""));
    let args = escape_xml(&format!("--data-dir {quoted_dir} service run"));
    let content = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n\
         <Task version=\"1.4\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\n\
           <RegistrationInfo>\n\
             <Description>Sigy local-first signals service (current user)</Description>\n\
             <URI>\\Sigy\\SigyService</URI>\n\
           </RegistrationInfo>\n\
           <Triggers>\n\
             <LogonTrigger>\n\
               <Enabled>true</Enabled>\n\
             </LogonTrigger>\n\
           </Triggers>\n\
           <Principals>\n\
             <Principal id=\"Author\">\n\
               <LogonType>InteractiveToken</LogonType>\n\
               <RunLevel>LeastPrivilege</RunLevel>\n\
             </Principal>\n\
           </Principals>\n\
           <Settings>\n\
             <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\n\
             <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\n\
             <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\n\
             <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\n\
             <RestartOnFailure>\n\
               <Interval>PT1M</Interval>\n\
               <Count>3</Count>\n\
             </RestartOnFailure>\n\
           </Settings>\n\
           <Actions Context=\"Author\">\n\
             <Exec>\n\
               <Command>{exe}</Command>\n\
               <Arguments>{args}</Arguments>\n\
             </Exec>\n\
           </Actions>\n\
         </Task>\n"
    );
    RenderedServiceUnit {
        platform: ServicePlatform::WindowsTaskScheduler,
        platform_label: ServicePlatform::WindowsTaskScheduler.label().to_owned(),
        unit_name: ServicePlatform::WindowsTaskScheduler.unit_name().to_owned(),
        install_hint_path: "%LOCALAPPDATA%\\sigy\\SigyService.xml".to_owned(),
        content,
        activation_commands: vec![
            "sigy --data-dir <path> service unit --platform windows | Out-File -Encoding unicode $env:LOCALAPPDATA\\sigy\\SigyService.xml".to_owned(),
            "schtasks /Create /TN \"\\Sigy\\SigyService\" /XML \"$env:LOCALAPPDATA\\sigy\\SigyService.xml\" /F".to_owned(),
            "schtasks /Run /TN \"\\Sigy\\SigyService\"".to_owned(),
        ],
        notes: vec![
            "Runs with RunLevel=LeastPrivilege under the interactive user token; no administrator privilege required.".to_owned(),
            "MultipleInstancesPolicy=IgnoreNew cooperates with Sigy's single-writer library lock.".to_owned(),
            "Native worker containment uses Windows Job Objects for process-tree and memory caps.".to_owned(),
        ],
    }
}

fn escape_systemd_arg(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '$' => out.push_str("$$"),
            '%' => out.push_str("%%"),
            other => out.push(other),
        }
    }
    out
}

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_all_three_platforms_deterministically() -> Result<()> {
        for (platform, exe, dir, expected_fragment) in [
            (
                ServicePlatform::LinuxSystemdUser,
                "/usr/local/bin/sigy",
                "/home/user/.local/share/sigy",
                "Delegate=cpu memory pids",
            ),
            (
                ServicePlatform::MacosLaunchd,
                "/usr/local/bin/sigy",
                "/Users/user/Library/Application Support/sigy",
                "<string>com.sigy.service</string>",
            ),
            (
                ServicePlatform::WindowsTaskScheduler,
                "C:\\Program Files\\Sigy\\sigy.exe",
                "C:\\Users\\user\\AppData\\Local\\sigy",
                "<RunLevel>LeastPrivilege</RunLevel>",
            ),
        ] {
            let spec = ServiceUnitSpec {
                platform,
                executable: exe.to_owned(),
                data_dir: dir.to_owned(),
            };
            let rendered = render_unit(&spec)?;
            assert_eq!(rendered.platform, platform);
            assert_eq!(rendered.unit_name, platform.unit_name());
            assert!(rendered.content.contains(expected_fragment));
            assert!(rendered.content.contains("service"));
            assert!(rendered.content.contains("run"));
            assert_ne!(rendered.activation_commands.len(), 0);
            assert_ne!(rendered.notes.len(), 0);
            assert_eq!(render_unit(&spec)?, rendered);
        }
        Ok(())
    }

    #[test]
    fn escapes_hostile_xml_and_systemd_metacharacters_and_rejects_control_chars() -> Result<()> {
        let xml_spec = ServiceUnitSpec {
            platform: ServicePlatform::MacosLaunchd,
            executable: "/opt/sigy&<tool>\"'".to_owned(),
            data_dir: "/tmp/dir<1>&2".to_owned(),
        };
        let mac = render_unit(&xml_spec)?;
        assert!(mac.content.contains("&amp;&lt;tool&gt;&quot;&apos;"));
        assert!(!mac.content.contains("<tool>"));

        let systemd_spec = ServiceUnitSpec {
            platform: ServicePlatform::LinuxSystemdUser,
            executable: "/opt/$HOME/%n/\"sigy\"".to_owned(),
            data_dir: "/var/data\\1".to_owned(),
        };
        let linux = render_unit(&systemd_spec)?;
        assert!(linux.content.contains("$$HOME/%%n/\\\"sigy\\\""));
        assert!(linux.content.contains("/var/data\\\\1"));

        for bad in ["", "   ", "/bad\npath", "/bad\0path", "/bad\x1bpath"] {
            let spec = ServiceUnitSpec {
                platform: ServicePlatform::LinuxSystemdUser,
                executable: bad.to_owned(),
                data_dir: "/tmp/ok".to_owned(),
            };
            assert!(render_unit(&spec).is_err(), "expected error for {bad:?}");
        }
        Ok(())
    }

    #[test]
    fn parses_platform_aliases_and_rejects_unknown() -> Result<()> {
        assert_eq!(
            ServicePlatform::parse("linux")?,
            ServicePlatform::LinuxSystemdUser
        );
        assert_eq!(
            ServicePlatform::parse("MACOS")?,
            ServicePlatform::MacosLaunchd
        );
        assert_eq!(
            ServicePlatform::parse("windows")?,
            ServicePlatform::WindowsTaskScheduler
        );
        assert!(ServicePlatform::parse("plan9").is_err());
        let _ = ServicePlatform::host();
        Ok(())
    }
}

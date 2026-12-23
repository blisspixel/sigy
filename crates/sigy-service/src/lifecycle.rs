//! Cross-platform OS service lifecycle templates and validators (`systemd --user`,
//! macOS `launchd`, and Windows Task Scheduler).
//!
//! All functions in this module are pure, read-only, and deterministic: they render
//! inspectable user-level service definitions with explicit `--data-dir` and zero shell
//! interpolation without modifying any OS service manager automatically.

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

const MAX_PATH_BYTES: usize = 4_096;
const MIN_MEMORY_MAX_MIB: u32 = 256;
const MAX_MEMORY_MAX_MIB: u32 = 65_536;

/// Single-host deployment profile identifying pinned capacity targets without auto-measuring hardware (ST-05).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostDeploymentProfile {
    DesktopLocal,
    SmallServerArm64,
    DedicatedStorageHost,
}

impl HostDeploymentProfile {
    /// Canonical CLI and environment token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DesktopLocal => "desktop_local",
            Self::SmallServerArm64 => "small_server_arm64",
            Self::DedicatedStorageHost => "dedicated_storage_host",
        }
    }

    /// Parse a profile token (`desktop_local`, `small_server_arm64`, `dedicated_storage_host`).
    ///
    /// # Errors
    /// Refuses unknown host profile names.
    pub fn parse(token: &str) -> Result<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "desktop" | "desktop_local" => Ok(Self::DesktopLocal),
            "arm64" | "small_server" | "small_server_arm64" => Ok(Self::SmallServerArm64),
            "storage" | "dedicated_storage" | "dedicated_storage_host" => {
                Ok(Self::DedicatedStorageHost)
            }
            _ => Err(Error::InvalidInput("host deployment profile")),
        }
    }

    /// Human-readable label for generated service unit notes and descriptions.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::DesktopLocal => "Desktop Local Workstation",
            Self::SmallServerArm64 => "Small Server ARM64 Node",
            Self::DedicatedStorageHost => "Dedicated Storage Host",
        }
    }

    /// Conservative default service memory cap in MiB for systemd cgroup rendering.
    #[must_use]
    pub const fn default_memory_max_mib(self) -> u32 {
        match self {
            Self::DesktopLocal => 2_048,
            Self::SmallServerArm64 => 1_024,
            Self::DedicatedStorageHost => 4_096,
        }
    }

    /// Honest qualification disclaimer stating profile limits do not measure physical endurance.
    #[must_use]
    pub const fn unmeasured_profile_note(self) -> &'static str {
        match self {
            Self::DesktopLocal => {
                "Profile limits are unmeasured workstation defaults; thermal, battery, and disk endurance require host qualification."
            }
            Self::SmallServerArm64 => {
                "Profile limits are unmeasured ARM64 server defaults; flash endurance, thermal throttling, and CPU speed remain unmeasured until qualified."
            }
            Self::DedicatedStorageHost => {
                "Profile limits are unmeasured storage-host defaults; local authority stays out of network mounts and storage endurance remains unmeasured."
            }
        }
    }
}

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_profile: Option<HostDeploymentProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_store_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scratch_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_max_mib: Option<u32>,
}

impl ServiceUnitSpec {
    /// Validate executable, library, volume paths, and optional memory caps.
    ///
    /// # Errors
    /// Refuses empty, overlong, or control-bearing paths, or out-of-range memory caps.
    pub fn validate(&self) -> Result<()> {
        validate_service_path(&self.executable, "service executable path")?;
        validate_service_path(&self.data_dir, "service data directory path")?;
        if let Some(root) = &self.media_store_root {
            validate_service_path(root, "service media store root path")?;
        }
        if let Some(scratch) = &self.scratch_dir {
            validate_service_path(scratch, "service scratch directory path")?;
        }
        if let Some(mem) = self.memory_max_mib
            && !(MIN_MEMORY_MAX_MIB..=MAX_MEMORY_MAX_MIB).contains(&mem)
        {
            return Err(Error::InvalidInput("service memory_max_mib out of bounds"));
        }
        if self.platform == ServicePlatform::WindowsTaskScheduler
            && [
                self.executable.as_str(),
                self.data_dir.as_str(),
                self.media_store_root.as_deref().unwrap_or(""),
                self.scratch_dir.as_deref().unwrap_or(""),
            ]
            .into_iter()
            .any(|v| v.contains('"'))
        {
            return Err(Error::InvalidInput(
                "Windows task path cannot contain double quotes",
            ));
        }
        Ok(())
    }

    fn effective_memory_max_mib(&self) -> Option<u32> {
        self.memory_max_mib.or_else(|| {
            self.host_profile
                .map(HostDeploymentProfile::default_memory_max_mib)
        })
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
    use std::fmt::Write as _;

    let exe = escape_systemd_arg(&spec.executable);
    let dir = escape_systemd_arg(&spec.data_dir);
    let mut extras = String::new();
    let mut notes = vec![
        "Delegates cpu, memory, and pids controllers so native workers run in bounded sub-cgroups."
            .to_owned(),
        "UMask=0077 keeps catalog, IPC endpoint, and diagnostics strictly owner-private."
            .to_owned(),
        "Never modifies systemd automatically; write and enable explicitly as the local user."
            .to_owned(),
    ];
    if let Some(mem) = spec.effective_memory_max_mib() {
        let _ = writeln!(extras, "MemoryMax={mem}M");
    }
    if let Some(profile) = spec.host_profile {
        let _ = writeln!(extras, "Environment=SIGY_HOST_PROFILE={}", profile.as_str());
        notes.push(profile.unmeasured_profile_note().to_owned());
    }
    if let Some(root) = &spec.media_store_root {
        let escaped = escape_systemd_arg(root);
        let _ = writeln!(extras, "Environment=\"SIGY_MEDIA_STORE_ROOT={escaped}\"");
    }
    if let Some(scratch) = &spec.scratch_dir {
        let escaped = escape_systemd_arg(scratch);
        let _ = writeln!(extras, "Environment=\"SIGY_SCRATCH_DIR={escaped}\"");
    }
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
         {extras}\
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
        notes,
    }
}

fn render_macos_launchd(spec: &ServiceUnitSpec) -> RenderedServiceUnit {
    use std::fmt::Write as _;

    let exe = escape_xml(&spec.executable);
    let dir = escape_xml(&spec.data_dir);
    let mut env_entries = String::new();
    let mut notes = vec![
        "Passes explicit ProgramArguments directly to launchd with zero shell evaluation.".to_owned(),
        "Umask 63 (octal 0077) keeps local library files and IPC sockets owner-private.".to_owned(),
        "Worker containment uses Seatbelt (/usr/bin/sandbox-exec) and process groups; RSS cgroup caps do not exist on macOS.".to_owned(),
    ];
    if let Some(profile) = spec.host_profile {
        let _ = write!(
            env_entries,
            "    <key>SIGY_HOST_PROFILE</key>\n    <string>{}</string>\n",
            escape_xml(profile.as_str())
        );
        notes.push(profile.unmeasured_profile_note().to_owned());
    }
    if let Some(root) = &spec.media_store_root {
        let _ = write!(
            env_entries,
            "    <key>SIGY_MEDIA_STORE_ROOT</key>\n    <string>{}</string>\n",
            escape_xml(root)
        );
    }
    if let Some(scratch) = &spec.scratch_dir {
        let _ = write!(
            env_entries,
            "    <key>SIGY_SCRATCH_DIR</key>\n    <string>{}</string>\n",
            escape_xml(scratch)
        );
    }
    if let Some(mem) = spec.effective_memory_max_mib() {
        let _ = write!(
            env_entries,
            "    <key>SIGY_MEMORY_MAX_MIB</key>\n    <string>{mem}</string>\n"
        );
        notes.push(format!(
            "Advisory target {mem} MiB recorded; macOS launchd has no cgroup MemoryMax enforcement."
        ));
    }
    let env_block = if env_entries.is_empty() {
        String::new()
    } else {
        format!("  <key>EnvironmentVariables</key>\n  <dict>\n{env_entries}  </dict>\n")
    };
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
         {env_block}\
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
        notes,
    }
}

fn quote_windows_argv(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0_usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..=(backslashes * 2) {
                out.push('\\');
            }
            backslashes = 0;
            out.push('"');
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            backslashes = 0;
            out.push(ch);
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

fn render_windows_task(spec: &ServiceUnitSpec) -> RenderedServiceUnit {
    use std::fmt::Write as _;

    let exe = escape_xml(&spec.executable);
    let quoted_dir = quote_windows_argv(&spec.data_dir);
    let args = escape_xml(&format!("--data-dir {quoted_dir} service run"));
    let mut description = "Sigy local-first signals service (current user)".to_owned();
    let mut notes = vec![
        "Runs with RunLevel=LeastPrivilege under the interactive user token; no administrator privilege required.".to_owned(),
        "MultipleInstancesPolicy=IgnoreNew cooperates with Sigy's single-writer library lock.".to_owned(),
        "Native worker containment uses Windows Job Objects for process-tree and memory caps.".to_owned(),
    ];
    if let Some(profile) = spec.host_profile {
        let _ = write!(description, " | profile={}", profile.as_str());
        notes.push(profile.unmeasured_profile_note().to_owned());
    }
    if let Some(mem) = spec.effective_memory_max_mib() {
        let _ = write!(description, " | memory_max_mib={mem}");
    }
    if let Some(root) = &spec.media_store_root {
        let _ = write!(description, " | media_store_root={root}");
    }
    if let Some(scratch) = &spec.scratch_dir {
        let _ = write!(description, " | scratch_dir={scratch}");
    }
    let escaped_desc = escape_xml(&description);
    let content = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n\
         <Task version=\"1.4\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\n\
           <RegistrationInfo>\n\
             <Description>{escaped_desc}</Description>\n\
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
        notes,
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
                host_profile: None,
                media_store_root: None,
                scratch_dir: None,
                memory_max_mib: None,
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
            host_profile: None,
            media_store_root: None,
            scratch_dir: None,
            memory_max_mib: None,
        };
        let mac = render_unit(&xml_spec)?;
        assert!(mac.content.contains("&amp;&lt;tool&gt;&quot;&apos;"));
        assert!(!mac.content.contains("<tool>"));

        let systemd_spec = ServiceUnitSpec {
            platform: ServicePlatform::LinuxSystemdUser,
            executable: "/opt/$HOME/%n/\"sigy\"".to_owned(),
            data_dir: "/var/data\\1".to_owned(),
            host_profile: None,
            media_store_root: None,
            scratch_dir: None,
            memory_max_mib: None,
        };
        let linux = render_unit(&systemd_spec)?;
        assert!(linux.content.contains("$$HOME/%%n/\\\"sigy\\\""));
        assert!(linux.content.contains("/var/data\\\\1"));

        for bad in ["", "   ", "/bad\npath", "/bad\0path", "/bad\x1bpath"] {
            let spec = ServiceUnitSpec {
                platform: ServicePlatform::LinuxSystemdUser,
                executable: bad.to_owned(),
                data_dir: "/tmp/ok".to_owned(),
                host_profile: None,
                media_store_root: None,
                scratch_dir: None,
                memory_max_mib: None,
            };
            assert!(render_unit(&spec).is_err(), "expected error for {bad:?}");
        }
        Ok(())
    }

    #[test]
    fn host_deployment_profiles_render_bounded_volumes_and_validate_inputs() -> Result<()> {
        for (profile, expected_mem) in [
            (HostDeploymentProfile::DesktopLocal, 2_048_u32),
            (HostDeploymentProfile::SmallServerArm64, 1_024_u32),
            (HostDeploymentProfile::DedicatedStorageHost, 4_096_u32),
        ] {
            let spec = ServiceUnitSpec {
                platform: ServicePlatform::LinuxSystemdUser,
                executable: "/usr/local/bin/sigy".to_owned(),
                data_dir: "/var/lib/sigy".to_owned(),
                host_profile: Some(profile),
                media_store_root: Some("/mnt/media-vol".to_owned()),
                scratch_dir: Some("/var/tmp/sigy-scratch".to_owned()),
                memory_max_mib: None,
            };
            let rendered = render_unit(&spec)?;
            assert!(
                rendered
                    .content
                    .contains(&format!("MemoryMax={expected_mem}M"))
            );
            assert!(
                rendered
                    .content
                    .contains(&format!("SIGY_HOST_PROFILE={}", profile.as_str()))
            );
            assert!(
                rendered
                    .content
                    .contains("SIGY_MEDIA_STORE_ROOT=/mnt/media-vol")
            );
            assert!(
                rendered
                    .content
                    .contains("SIGY_SCRATCH_DIR=/var/tmp/sigy-scratch")
            );
            assert!(rendered.notes.iter().any(|n| n.contains("unmeasured")));
            let _ = profile.label();
        }

        let mac_profiled = render_unit(&ServiceUnitSpec {
            platform: ServicePlatform::MacosLaunchd,
            executable: "/usr/local/bin/sigy".to_owned(),
            data_dir: "/Users/sigy/lib".to_owned(),
            host_profile: Some(HostDeploymentProfile::SmallServerArm64),
            media_store_root: Some("/Volumes/Sigy<Media>".to_owned()),
            scratch_dir: None,
            memory_max_mib: Some(1_536),
        })?;
        assert!(mac_profiled.content.contains("EnvironmentVariables"));
        assert!(mac_profiled.content.contains("Sigy&lt;Media&gt;"));
        assert!(mac_profiled.notes.iter().any(|n| n.contains("1536 MiB")));

        let win_profiled = render_unit(&ServiceUnitSpec {
            platform: ServicePlatform::WindowsTaskScheduler,
            executable: "C:\\Program Files\\Sigy\\sigy.exe".to_owned(),
            data_dir: "D:\\sigy".to_owned(),
            host_profile: Some(HostDeploymentProfile::DedicatedStorageHost),
            media_store_root: Some("E:\\media&store".to_owned()),
            scratch_dir: Some("C:\\temp\\sigy".to_owned()),
            memory_max_mib: Some(8_192),
        })?;
        assert!(win_profiled.content.contains("dedicated_storage_host"));
        assert!(win_profiled.content.contains("E:\\media&amp;store"));

        for bad_mem in [255_u32, 65_537_u32] {
            assert!(
                render_unit(&ServiceUnitSpec {
                    platform: ServicePlatform::LinuxSystemdUser,
                    executable: "/usr/local/bin/sigy".to_owned(),
                    data_dir: "/var/lib/sigy".to_owned(),
                    host_profile: None,
                    media_store_root: None,
                    scratch_dir: None,
                    memory_max_mib: Some(bad_mem),
                })
                .is_err()
            );
        }
        assert!(HostDeploymentProfile::parse("small_server_arm64").is_ok());
        assert!(HostDeploymentProfile::parse("unknown").is_err());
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

    #[test]
    fn windows_task_quotes_trailing_backslash_and_refuses_embedded_quotes() -> Result<()> {
        let trailing = render_unit(&ServiceUnitSpec {
            platform: ServicePlatform::WindowsTaskScheduler,
            executable: "C:\\Program Files\\Sigy\\sigy.exe".to_owned(),
            data_dir: "C:\\sigy\\".to_owned(),
            host_profile: None,
            media_store_root: None,
            scratch_dir: None,
            memory_max_mib: None,
        })?;
        assert!(
            trailing
                .content
                .contains("<Arguments>--data-dir &quot;C:\\sigy\\\\&quot; service run</Arguments>")
        );

        let injected = render_unit(&ServiceUnitSpec {
            platform: ServicePlatform::WindowsTaskScheduler,
            executable: "C:\\Program Files\\Sigy\\sigy.exe".to_owned(),
            data_dir: "C:\\dir\\\" --remote-bind 0.0.0.0:9999 x".to_owned(),
            host_profile: None,
            media_store_root: None,
            scratch_dir: None,
            memory_max_mib: None,
        });
        assert!(injected.is_err());
        Ok(())
    }
}

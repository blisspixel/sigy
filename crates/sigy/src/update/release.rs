//! Verified GitHub Releases inspection and checksum-gated update foundation (Issue #61,
//! Decision 0136).
//!
//! Strictly user-initiated with zero telemetry and direct-connection-only HTTP through
//! `sigy-service::sources::http::HttpAcquirer` (Decision 0135). Source-only development
//! checkpoints (`v0.1.0-dev.*`) never download or fabricate release binaries.

use std::{
    cmp::Ordering,
    collections::BTreeMap,
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, Read, Write},
    path::Path,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sigy_service::sources::{
    HttpSource, NetworkScope, RedirectPolicy,
    http::{AcquisitionLimits, HttpAcquirer},
};

pub(crate) mod archive;
pub(crate) mod signature;

use signature::{
    MAX_SIGNATURE_BYTES, ReleaseTrustPolicy, SIGNATURE_ASSET_NAME, verify_manifest_signatures,
};

pub(crate) const RELEASES_LATEST_URL: &str =
    "https://api.github.com/repos/blisspixel/sigy/releases/latest";
pub(crate) const INSTALLED_VERSION: &str = env!("CARGO_PKG_VERSION");

const MAX_RELEASE_JSON_BYTES: u64 = 512 * 1024;
const MAX_CHECKSUMS_BYTES: u64 = 64 * 1024;
const MAX_ASSET_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ASSETS: usize = 64;
const METADATA_DEADLINE: Duration = Duration::from_secs(15);
const ASSET_DEADLINE: Duration = Duration::from_secs(60);

const JSON_TYPES: &[&str] = &["application/json", "application/vnd.github+json"];
const SIGNATURE_TYPES: &[&str] = &["application/json", "text/plain", "application/octet-stream"];
const CHECKSUM_TYPES: &[&str] = &["text/plain", "application/octet-stream"];
const ASSET_TYPES: &[&str] = &[
    "application/octet-stream",
    "application/gzip",
    "application/x-gzip",
    "application/zip",
    "application/x-zip-compressed",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum InstallMode {
    SourceCheckout,
    PackagedBinary,
    PackageManager,
}

impl InstallMode {
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::SourceCheckout => "source_checkout",
            Self::PackagedBinary => "packaged_binary",
            Self::PackageManager => "package_manager",
        }
    }
}

/// Detect how this `sigy` executable was installed from its path and build provenance.
#[must_use]
pub(crate) fn detect_install_mode(
    executable: &Path,
    built_from_commit: Option<&str>,
    cargo_home: Option<&Path>,
    recorded_commit_exists: bool,
) -> InstallMode {
    if is_package_manager_path(executable) {
        return InstallMode::PackageManager;
    }
    if built_from_commit.is_some_and(super::is_commit) {
        return InstallMode::SourceCheckout;
    }
    if is_cargo_target_checkout(executable) {
        return InstallMode::SourceCheckout;
    }
    if recorded_commit_exists
        && cargo_home.is_some_and(|home| executable.starts_with(home.join("bin")))
    {
        return InstallMode::SourceCheckout;
    }
    InstallMode::PackagedBinary
}

fn is_package_manager_path(path: &Path) -> bool {
    let normalized = path.to_string_lossy().to_ascii_lowercase();
    let components: Vec<&str> = normalized
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .collect();
    if components.iter().any(|part| {
        matches!(
            *part,
            "cellar" | "homebrew" | "winget" | "scoop" | "chocolatey"
        )
    }) {
        return true;
    }
    let pairs = components.windows(2).any(|window| {
        matches!(
            (window[0], window[1]),
            ("usr", "bin" | "sbin") | ("nix", "store") | ("snap", "bin")
        )
    });
    pairs || (components.first().copied() == Some("snap") && components.len() >= 2)
}

fn is_cargo_target_checkout(executable: &Path) -> bool {
    let mut current = executable.parent();
    let mut saw_target = false;
    while let Some(dir) = current {
        if let Some(name) = dir.file_name().and_then(|value| value.to_str())
            && name.eq_ignore_ascii_case("target")
        {
            saw_target = true;
        }
        if saw_target && dir.join("Cargo.toml").is_file() && dir.join(".git").exists() {
            return true;
        }
        current = dir.parent();
    }
    false
}

/// Current release target triple for qualified platform archives.
#[must_use]
pub(crate) const fn current_target_triple() -> &'static str {
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "x86_64-pc-windows-msvc"
    } else if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
        "aarch64-pc-windows-msvc"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "x86_64-unknown-linux-gnu"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "aarch64-unknown-linux-gnu"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "x86_64-apple-darwin"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "aarch64-apple-darwin"
    } else {
        "unsupported-target"
    }
}

#[must_use]
pub(crate) fn expected_asset_name(version: &ReleaseVersion, target_triple: &str) -> String {
    let ext = if target_triple.contains("windows") {
        "zip"
    } else {
        "tar.gz"
    };
    format!("sigy-{version}-{target_triple}.{ext}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReleaseVersion {
    pub(crate) major: u64,
    pub(crate) minor: u64,
    pub(crate) patch: u64,
    pub(crate) prerelease: Option<String>,
}

impl ReleaseVersion {
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > 64 || !trimmed.is_ascii() {
            return Err("release version tag is invalid".into());
        }
        let body = trimmed.strip_prefix('v').unwrap_or(trimmed);
        if body.contains('+') {
            return Err("release version build metadata is unsupported".into());
        }
        let (core, prerelease) = match body.split_once('-') {
            Some((core, pre)) => {
                if pre.is_empty()
                    || pre.split('.').any(|ident| {
                        ident.is_empty()
                            || !ident
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    })
                {
                    return Err("release prerelease identifier is invalid".into());
                }
                (core, Some(pre.to_owned()))
            }
            None => (body, None),
        };
        let mut parts = core.split('.');
        let major = parse_numeric_part(parts.next())?;
        let minor = parse_numeric_part(parts.next())?;
        let patch = parse_numeric_part(parts.next())?;
        if parts.next().is_some() {
            return Err("release version must have three numeric components".into());
        }
        Ok(Self {
            major,
            minor,
            patch,
            prerelease,
        })
    }

    #[must_use]
    pub(crate) fn is_source_only_dev_checkpoint(&self) -> bool {
        self.prerelease
            .as_deref()
            .is_some_and(|pre| pre == "dev" || pre.starts_with("dev."))
    }
}

fn parse_numeric_part(part: Option<&str>) -> Result<u64, String> {
    let value = part.ok_or_else(|| "release version is incomplete".to_owned())?;
    if value.is_empty()
        || !value.bytes().all(|b| b.is_ascii_digit())
        || (value.len() > 1 && value.starts_with('0'))
    {
        return Err("release version numeric component is invalid".into());
    }
    value
        .parse::<u64>()
        .map_err(|_| "release version numeric component overflow".to_owned())
}

impl fmt::Display for ReleaseVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(pre) = &self.prerelease {
            write!(formatter, "-{pre}")?;
        }
        Ok(())
    }
}

impl Ord for ReleaseVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.prerelease, &other.prerelease) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(left), Some(right)) => compare_prerelease(left, right),
            })
    }
}

impl PartialOrd for ReleaseVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_prerelease(left: &str, right: &str) -> Ordering {
    let mut l_iter = left.split('.');
    let mut r_iter = right.split('.');
    loop {
        match (l_iter.next(), r_iter.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(l), Some(r)) => {
                let ord = match (l.parse::<u64>(), r.parse::<u64>()) {
                    (Ok(ln), Ok(rn)) => ln.cmp(&rn),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => l.cmp(r),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct GithubAsset {
    pub(crate) name: String,
    pub(crate) browser_download_url: String,
    #[serde(default)]
    pub(crate) size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct GithubRelease {
    pub(crate) tag_name: String,
    pub(crate) html_url: String,
    #[serde(default)]
    pub(crate) draft: bool,
    #[serde(default)]
    pub(crate) prerelease: bool,
    #[serde(default)]
    pub(crate) assets: Vec<GithubAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReleaseClassification {
    QualifiedBinary {
        asset: GithubAsset,
        checksums: GithubAsset,
        signature: GithubAsset,
    },
    SourceOnlyCheckpoint,
}

pub(crate) fn parse_github_release(
    bytes: &[u8],
    allow_http: bool,
) -> Result<(GithubRelease, ReleaseVersion), String> {
    if bytes.is_empty() || bytes.len() as u64 > MAX_RELEASE_JSON_BYTES {
        return Err("release metadata document size is invalid".into());
    }
    let release: GithubRelease =
        serde_json::from_slice(bytes).map_err(|_| "release metadata JSON is malformed")?;
    if release.draft {
        return Err("draft releases cannot be installed".into());
    }
    if release.assets.len() > MAX_ASSETS {
        return Err("release metadata lists too many assets".into());
    }
    validate_url(&release.html_url, allow_http, "release notes URL")?;
    let version = ReleaseVersion::parse(&release.tag_name)?;
    for asset in &release.assets {
        validate_asset_name(&asset.name)?;
        validate_url(&asset.browser_download_url, allow_http, "asset URL")?;
    }
    Ok((release, version))
}

fn validate_url(url: &str, allow_http: bool, label: &str) -> Result<(), String> {
    if url.is_empty() || url.len() > 2048 || url.chars().any(char::is_control) {
        return Err(format!("{label} is invalid"));
    }
    if url.starts_with("https://") || (allow_http && url.starts_with("http://")) {
        Ok(())
    } else {
        Err(format!("{label} must use https"))
    }
}

fn validate_asset_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 128
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.chars().any(char::is_control)
    {
        return Err("release asset filename is invalid".into());
    }
    Ok(())
}

#[must_use]
pub(crate) fn classify_release(
    release: &GithubRelease,
    version: &ReleaseVersion,
    target_triple: &str,
) -> ReleaseClassification {
    if version.is_source_only_dev_checkpoint() {
        return ReleaseClassification::SourceOnlyCheckpoint;
    }
    let expected = expected_asset_name(version, target_triple);
    let checksums = release
        .assets
        .iter()
        .find(|asset| asset.name == "SHA256SUMS");
    let signature = release
        .assets
        .iter()
        .find(|asset| asset.name == SIGNATURE_ASSET_NAME);
    let asset = release.assets.iter().find(|asset| asset.name == expected);
    match (asset, checksums, signature) {
        (Some(asset), Some(checksums), Some(signature)) => ReleaseClassification::QualifiedBinary {
            asset: asset.clone(),
            checksums: checksums.clone(),
            signature: signature.clone(),
        },
        _ => ReleaseClassification::SourceOnlyCheckpoint,
    }
}

/// Strictly parse a standard `SHA256SUMS` file (`<64-hex>  <filename>` or `<64-hex> *<filename>`).
pub(crate) fn parse_sha256sums(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut entries = BTreeMap::new();
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        if line.len() < 67 {
            return Err("SHA256SUMS line is malformed".into());
        }
        let (digest, rest) = line.split_at(64);
        if !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("SHA256SUMS digest is not 64 hex characters".into());
        }
        let filename = rest
            .strip_prefix("  ")
            .or_else(|| rest.strip_prefix(" *"))
            .ok_or_else(|| "SHA256SUMS separator is invalid".to_owned())?;
        validate_asset_name(filename)?;
        let normalized = digest.to_ascii_lowercase();
        if let Some(previous) = entries.insert(filename.to_owned(), normalized.clone())
            && previous != normalized
        {
            return Err("SHA256SUMS contains conflicting digests for one filename".into());
        }
    }
    if entries.is_empty() {
        return Err("SHA256SUMS manifest is empty".into());
    }
    Ok(entries)
}

#[must_use]
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

pub(crate) fn verify_asset_sha256(bytes: &[u8], expected_hex: &str) -> Result<String, String> {
    if expected_hex.len() != 64 || !expected_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("expected SHA-256 digest is invalid".into());
    }
    let actual = sha256_hex(bytes);
    if actual != expected_hex.to_ascii_lowercase() {
        return Err(format!(
            "release asset SHA-256 mismatch (expected {expected_hex}, got {actual}); install left untouched"
        ));
    }
    Ok(actual)
}

#[derive(Debug, Clone)]
pub(crate) struct ReleaseEndpoint {
    pub(crate) releases_url: String,
    pub(crate) network: NetworkScope,
    pub(crate) redirects: RedirectPolicy,
}

impl ReleaseEndpoint {
    #[must_use]
    pub(crate) fn production() -> Self {
        Self {
            releases_url: RELEASES_LATEST_URL.to_owned(),
            network: NetworkScope::PublicInternet {},
            redirects: RedirectPolicy::Public,
        }
    }

    const fn allow_http(&self) -> bool {
        matches!(self.network, NetworkScope::PinnedAddress { .. })
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct ReleaseReport {
    pub(crate) channel: &'static str,
    pub(crate) install_mode: InstallMode,
    pub(crate) installed_version: String,
    pub(crate) latest_tag: String,
    pub(crate) latest_version: String,
    pub(crate) classification: &'static str,
    pub(crate) status: &'static str,
    pub(crate) release_notes_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) asset_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) verified_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) verified_signatures: Vec<String>,
    pub(crate) changed: bool,
    pub(crate) guidance: String,
}

#[derive(Debug)]
pub(crate) struct ReleaseRunOptions<'a> {
    pub(crate) endpoint: &'a ReleaseEndpoint,
    pub(crate) trust_policy: &'a ReleaseTrustPolicy,
    pub(crate) installed_version: &'a str,
    pub(crate) install_mode: InstallMode,
    pub(crate) target_triple: &'a str,
    pub(crate) check_only: bool,
    pub(crate) assume_yes: bool,
    pub(crate) json: bool,
    pub(crate) install_target: Option<&'a Path>,
}

pub(crate) fn run_cli(
    check_only: bool,
    assume_yes: bool,
    json: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let _lock = if check_only {
        None
    } else {
        let home = sigy_service::layout::home_dir().map_err(str::to_owned)?;
        let metadata = sigy_service::layout::process_places(&home).state_dir;
        fs::create_dir_all(&metadata)?;
        Some(super::lock::acquire(&metadata.join("install.lock"))?)
    };
    let executable = std::env::current_exe().map_err(|_| "cannot resolve running executable")?;
    let cargo_home = super::windows::cargo_home().ok();
    let recorded_exists = super::record_path().is_ok_and(|path| path.is_file());
    let install_mode = detect_install_mode(
        &executable,
        super::BUILT_FROM,
        cargo_home.as_deref(),
        recorded_exists,
    );
    let endpoint = ReleaseEndpoint::production();
    let trust_policy = ReleaseTrustPolicy::production();
    let options = ReleaseRunOptions {
        endpoint: &endpoint,
        trust_policy: &trust_policy,
        installed_version: INSTALLED_VERSION,
        install_mode,
        target_triple: current_target_triple(),
        check_only,
        assume_yes,
        json,
        install_target: Some(&executable),
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut stdout = io::stdout().lock();
    let _report = runtime.block_on(execute(&options, &mut reader, &mut stdout))?;
    Ok(())
}

pub(crate) async fn execute<R: BufRead, W: Write>(
    options: &ReleaseRunOptions<'_>,
    input: &mut R,
    output: &mut W,
) -> Result<ReleaseReport, Box<dyn std::error::Error>> {
    let installed = ReleaseVersion::parse(options.installed_version)?;
    let acquirer = HttpAcquirer::default();
    let metadata_source = HttpSource::new(
        "Sigy GitHub Releases",
        &options.endpoint.releases_url,
        options.endpoint.network,
    )?
    .with_redirects(options.endpoint.redirects)?;
    let metadata_bytes = acquirer
        .fetch_bounded(
            &metadata_source,
            "application/vnd.github+json, application/json",
            JSON_TYPES,
            AcquisitionLimits::new(MAX_RELEASE_JSON_BYTES, METADATA_DEADLINE)?,
        )
        .await?;
    let (release, latest) = parse_github_release(&metadata_bytes, options.endpoint.allow_http())?;
    let classification = classify_release(&release, &latest, options.target_triple);

    if options.install_mode == InstallMode::PackageManager {
        return handle_package_manager(
            options,
            &installed,
            &release,
            &latest,
            &classification,
            output,
        );
    }

    match classification {
        ReleaseClassification::SourceOnlyCheckpoint => {
            handle_source_only(options, &installed, &release, &latest, output)
        }
        ReleaseClassification::QualifiedBinary {
            asset,
            checksums,
            signature,
        } => {
            if latest <= installed {
                let report = ReleaseReport {
                    channel: "release",
                    install_mode: options.install_mode,
                    installed_version: installed.to_string(),
                    latest_tag: release.tag_name,
                    latest_version: latest.to_string(),
                    classification: "qualified_binary",
                    status: "current",
                    release_notes_url: release.html_url,
                    asset_name: Some(asset.name),
                    verified_sha256: None,
                    verified_signatures: Vec::new(),
                    changed: false,
                    guidance: "Installed version is already current.".into(),
                };
                write_report(output, options.json, &report)?;
                return Ok(report);
            }
            if options.check_only {
                let report = ReleaseReport {
                    channel: "release",
                    install_mode: options.install_mode,
                    installed_version: installed.to_string(),
                    latest_tag: release.tag_name,
                    latest_version: latest.to_string(),
                    classification: "qualified_binary",
                    status: "update_available",
                    release_notes_url: release.html_url,
                    asset_name: Some(asset.name),
                    verified_sha256: None,
                    verified_signatures: Vec::new(),
                    changed: false,
                    guidance: "Run `sigy update --release` to verify and install this release."
                        .into(),
                };
                write_report(output, options.json, &report)?;
                return Err("a newer qualified sigy release is available".into());
            }
            let ctx = InstallContext {
                options,
                acquirer: &acquirer,
                installed: &installed,
                release: &release,
                latest: &latest,
                asset: &asset,
                checksums: &checksums,
                signature: &signature,
            };
            install_qualified_release(&ctx, input, output).await
        }
    }
}

fn handle_package_manager<W: Write>(
    options: &ReleaseRunOptions<'_>,
    installed: &ReleaseVersion,
    release: &GithubRelease,
    latest: &ReleaseVersion,
    classification: &ReleaseClassification,
    output: &mut W,
) -> Result<ReleaseReport, Box<dyn std::error::Error>> {
    let class_name = match classification {
        ReleaseClassification::QualifiedBinary { .. } => "qualified_binary",
        ReleaseClassification::SourceOnlyCheckpoint => "source_only_checkpoint",
    };
    let report = ReleaseReport {
        channel: "release",
        install_mode: options.install_mode,
        installed_version: installed.to_string(),
        latest_tag: release.tag_name.clone(),
        latest_version: latest.to_string(),
        classification: class_name,
        status: "package_manager_managed",
        release_notes_url: release.html_url.clone(),
        asset_name: match classification {
            ReleaseClassification::QualifiedBinary { asset, .. } => Some(asset.name.clone()),
            ReleaseClassification::SourceOnlyCheckpoint => None,
        },
        verified_sha256: None,
        verified_signatures: Vec::new(),
        changed: false,
        guidance:
            "This binary is managed by a package manager; upgrade through your package manager instead of replacing it in place."
                .into(),
    };
    write_report(output, options.json, &report)?;
    if options.check_only && *latest <= *installed {
        Ok(report)
    } else {
        Err("installation is managed by a package manager; refusing in-place replacement".into())
    }
}

fn handle_source_only<W: Write>(
    options: &ReleaseRunOptions<'_>,
    installed: &ReleaseVersion,
    release: &GithubRelease,
    latest: &ReleaseVersion,
    output: &mut W,
) -> Result<ReleaseReport, Box<dyn std::error::Error>> {
    let report = ReleaseReport {
        channel: "release",
        install_mode: options.install_mode,
        installed_version: installed.to_string(),
        latest_tag: release.tag_name.clone(),
        latest_version: latest.to_string(),
        classification: "source_only_checkpoint",
        status: "source_only_checkpoint",
        release_notes_url: release.html_url.clone(),
        asset_name: None,
        verified_sha256: None,
        verified_signatures: Vec::new(),
        changed: false,
        guidance:
            "Latest tag is a source-only development checkpoint with no qualified binary assets. Use `sigy update` for source builds."
                .into(),
    };
    write_report(output, options.json, &report)?;
    if options.check_only {
        Ok(report)
    } else {
        Err("no qualified binary release is available for this source-only checkpoint".into())
    }
}

struct InstallContext<'a> {
    options: &'a ReleaseRunOptions<'a>,
    acquirer: &'a HttpAcquirer,
    installed: &'a ReleaseVersion,
    release: &'a GithubRelease,
    latest: &'a ReleaseVersion,
    asset: &'a GithubAsset,
    checksums: &'a GithubAsset,
    signature: &'a GithubAsset,
}

async fn fetch_and_verify_manifest(
    ctx: &InstallContext<'_>,
) -> Result<(String, Vec<String>), Box<dyn std::error::Error>> {
    let checksums_source = HttpSource::new(
        "Sigy Release SHA256SUMS",
        &ctx.checksums.browser_download_url,
        ctx.options.endpoint.network,
    )?
    .with_redirects(ctx.options.endpoint.redirects)?;
    let checksums_bytes = ctx
        .acquirer
        .fetch_bounded(
            &checksums_source,
            "text/plain, application/octet-stream",
            CHECKSUM_TYPES,
            AcquisitionLimits::new(MAX_CHECKSUMS_BYTES, METADATA_DEADLINE)?,
        )
        .await?;
    let signature_source = HttpSource::new(
        "Sigy Release Signature",
        &ctx.signature.browser_download_url,
        ctx.options.endpoint.network,
    )?
    .with_redirects(ctx.options.endpoint.redirects)?;
    let signature_bytes = ctx
        .acquirer
        .fetch_bounded(
            &signature_source,
            "application/json, text/plain, application/octet-stream",
            SIGNATURE_TYPES,
            AcquisitionLimits::new(MAX_SIGNATURE_BYTES, METADATA_DEADLINE)?,
        )
        .await?;
    let verified_sigs = verify_manifest_signatures(
        ctx.options.trust_policy,
        &ctx.release.tag_name,
        &checksums_bytes,
        &signature_bytes,
    )?;
    let checksums_text =
        std::str::from_utf8(&checksums_bytes).map_err(|_| "SHA256SUMS is not valid UTF-8")?;
    let manifest = parse_sha256sums(checksums_text)?;
    let expected_sha = manifest
        .get(&ctx.asset.name)
        .ok_or("SHA256SUMS does not list the target release asset")?
        .clone();
    Ok((expected_sha, verified_sigs.verified_algorithms))
}

async fn install_qualified_release<R: BufRead, W: Write>(
    ctx: &InstallContext<'_>,
    input: &mut R,
    output: &mut W,
) -> Result<ReleaseReport, Box<dyn std::error::Error>> {
    let (expected_sha, verified_algorithms) = fetch_and_verify_manifest(ctx).await?;

    if !ctx.options.assume_yes {
        if ctx.options.json {
            return Err("pass --yes to confirm non-interactive --json release installation".into());
        }
        let confirmed = prompt_confirm(input, output, ctx, &expected_sha, &verified_algorithms)?;
        if !confirmed {
            let report = ReleaseReport {
                channel: "release",
                install_mode: ctx.options.install_mode,
                installed_version: ctx.installed.to_string(),
                latest_tag: ctx.release.tag_name.clone(),
                latest_version: ctx.latest.to_string(),
                classification: "qualified_binary",
                status: "cancelled",
                release_notes_url: ctx.release.html_url.clone(),
                asset_name: Some(ctx.asset.name.clone()),
                verified_sha256: None,
                verified_signatures: verified_algorithms,
                changed: false,
                guidance: "Update cancelled by user; existing installation was left untouched."
                    .into(),
            };
            write_report(output, ctx.options.json, &report)?;
            return Err("release update cancelled by user".into());
        }
    }

    let asset_source = HttpSource::new(
        "Sigy Release Asset",
        &ctx.asset.browser_download_url,
        ctx.options.endpoint.network,
    )?
    .with_redirects(ctx.options.endpoint.redirects)?;
    let asset_bytes = ctx
        .acquirer
        .fetch_bounded(
            &asset_source,
            "application/octet-stream",
            ASSET_TYPES,
            AcquisitionLimits::new(MAX_ASSET_BYTES, ASSET_DEADLINE)?,
        )
        .await?;
    let verified = verify_asset_sha256(&asset_bytes, &expected_sha)?;
    let binary_bytes =
        archive::extract_release_binary(&ctx.asset.name, &asset_bytes, ctx.options.target_triple)?;
    let binary_sha = sha256_hex(&binary_bytes);
    let target = ctx
        .options
        .install_target
        .ok_or("release install target path is unavailable")?;
    publish_verified_artifact(target, &binary_bytes, &binary_sha)?;

    let report = ReleaseReport {
        channel: "release",
        install_mode: ctx.options.install_mode,
        installed_version: ctx.installed.to_string(),
        latest_tag: ctx.release.tag_name.clone(),
        latest_version: ctx.latest.to_string(),
        classification: "qualified_binary",
        status: "installed",
        release_notes_url: ctx.release.html_url.clone(),
        asset_name: Some(ctx.asset.name.clone()),
        verified_sha256: Some(verified),
        verified_signatures: verified_algorithms,
        changed: true,
        guidance: "Verified release binary extracted and published.".into(),
    };
    write_report(output, ctx.options.json, &report)?;
    Ok(report)
}

fn prompt_confirm<R: BufRead, W: Write>(
    input: &mut R,
    output: &mut W,
    ctx: &InstallContext<'_>,
    expected_sha: &str,
    verified_algorithms: &[String],
) -> io::Result<bool> {
    if !ctx.options.json {
        writeln!(
            output,
            "Release update ready: {} -> {} ({})",
            ctx.installed, ctx.release.tag_name, ctx.asset.name
        )?;
        writeln!(
            output,
            "Release notes: {}",
            crate::explorer::text::sanitize(&ctx.release.html_url, 2048)
        )?;
        writeln!(
            output,
            "Verified signatures: {}",
            verified_algorithms.join(", ")
        )?;
        writeln!(output, "Expected SHA-256: {expected_sha}")?;
        write!(output, "Install this verified release? [y/N]: ")?;
        output.flush()?;
    }
    let mut line = String::new();
    let read = input.read_line(&mut line)?;
    if read == 0 {
        return Ok(false);
    }
    let answer = line.trim().to_ascii_lowercase();
    Ok(answer == "y" || answer == "yes")
}

fn publish_verified_artifact(
    target: &Path,
    verified_bytes: &[u8],
    expected_sha: &str,
) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| "install target has no parent directory".to_owned())?;
    let name = target
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| "install target filename is invalid".to_owned())?;
    if let Ok(current) = std::env::current_exe()
        && cfg!(windows)
        && current == target
    {
        return Err(
            "Windows cannot replace the running executable in place; stop sigy and install from a verified release archive"
                .into(),
        );
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "system clock unavailable")?
        .as_nanos();
    let staged = parent.join(format!(
        ".{name}.release-{}-{stamp}.tmp",
        std::process::id()
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o755);
    }
    let write_outcome = (|| -> io::Result<()> {
        let mut file = options.open(&staged)?;
        file.write_all(verified_bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_outcome {
        let _ = fs::remove_file(&staged);
        return Err(format!("cannot stage verified release artifact: {error}"));
    }
    let mut staged_bytes = Vec::new();
    let read_ok = File::open(&staged)
        .and_then(|mut file| file.read_to_end(&mut staged_bytes))
        .is_ok();
    if !read_ok || verify_asset_sha256(&staged_bytes, expected_sha).is_err() {
        let _ = fs::remove_file(&staged);
        return Err("staged release artifact failed post-write SHA-256 verification".into());
    }
    replace_file(&staged, target, parent)
}

fn replace_file(staged: &Path, target: &Path, parent: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        fs::rename(staged, target).map_err(|error| {
            let _ = fs::remove_file(staged);
            format!("cannot publish verified release artifact: {error}")
        })?;
        File::open(parent)
            .and_then(|dir| dir.sync_all())
            .map_err(|error| format!("cannot sync release install directory: {error}"))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = parent;
        if target.exists() {
            let backup = staged.with_extension("bak");
            fs::rename(target, &backup).map_err(|error| {
                let _ = fs::remove_file(staged);
                format!("cannot stage existing target backup: {error}")
            })?;
            if let Err(error) = fs::rename(staged, target) {
                let _ = fs::rename(&backup, target);
                let _ = fs::remove_file(staged);
                return Err(format!("cannot publish verified release artifact: {error}"));
            }
            let _ = fs::remove_file(&backup);
        } else {
            fs::rename(staged, target).map_err(|error| {
                let _ = fs::remove_file(staged);
                format!("cannot publish verified release artifact: {error}")
            })?;
        }
        Ok(())
    }
}

fn write_report<W: Write>(output: &mut W, json: bool, report: &ReleaseReport) -> io::Result<()> {
    if json {
        serde_json::to_writer(&mut *output, report)
            .map_err(|error| io::Error::other(error.to_string()))?;
        writeln!(output)?;
        return Ok(());
    }
    writeln!(
        output,
        "Install mode: {} | Installed: {} | Latest: {} ({})",
        report.install_mode.as_str(),
        report.installed_version,
        report.latest_tag,
        report.status
    )?;
    writeln!(
        output,
        "Release notes: {}",
        crate::explorer::text::sanitize(&report.release_notes_url, 2048)
    )?;
    if let Some(asset) = &report.asset_name {
        writeln!(output, "Asset: {asset}")?;
    }
    if let Some(sha) = &report.verified_sha256 {
        writeln!(output, "Verified SHA-256: {sha}")?;
    }
    if !report.verified_signatures.is_empty() {
        writeln!(
            output,
            "Verified signatures: {}",
            report.verified_signatures.join(", ")
        )?;
    }
    writeln!(output, "{}", report.guidance)?;
    Ok(())
}

#[cfg(test)]
mod tests;

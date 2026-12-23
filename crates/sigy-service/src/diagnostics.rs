//! Finite, private local diagnostics ring and redacted support export (Operation 47).
//!
//! Diagnostic records live outside `catalog.sqlite3` and outside `media/` DVR quota in a
//! private `<library>/diagnostics/` directory (`0700` on Unix, links refused) capped at
//! two rotated JSONL files of 512 KiB each (1 MiB hard ceiling). Every field is strictly
//! allow-listed: no URLs, headers, prompts, transcripts, translations, credentials, raw
//! filesystem paths, or raw OS error strings may enter. All runtime writes are best-effort
//! and fault-isolated so disk pressure, permissions, or tamper never impede capture,
//! retention, or ledger accounting.

use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    Error, Result,
    control::DoctorReport,
    storage::{Store, dvr::hex, resources::HostResourceSummary},
};

#[cfg(test)]
mod tests;

pub const DIAGNOSTICS_DIR: &str = "diagnostics";
pub const CURRENT_FILE: &str = "current.jsonl";
pub const PREVIOUS_FILE: &str = "previous.jsonl";
pub const MAX_RING_FILES: usize = 2;
pub const MAX_FILE_BYTES: u64 = 512 * 1024;
pub const MAX_TOTAL_BYTES: u64 = MAX_FILE_BYTES * (MAX_RING_FILES as u64);
pub const MAX_TAIL_EVENTS: usize = 64;
pub const MAX_EVENT_LINE_BYTES: usize = 1_024;
pub const SUPPORT_BUNDLE_FORMAT: &str = "sigy-support-bundle-v1";
const MAX_ENTITY_ID_BYTES: usize = 128;
const MAX_TOKEN_BYTES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticComponent {
    Control,
    Capture,
    Dvr,
    Discovery,
    Playback,
    Retained,
    Analysis,
    Recognition,
    Translation,
    Planner,
    Schedule,
    Recovery,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticEvent {
    pub ts_ms: i64,
    pub seq: u64,
    pub component: DiagnosticComponent,
    pub stage: String,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticsStatus {
    pub files: u32,
    pub bytes: u64,
    pub max_bytes: u64,
    pub events_readable: u64,
    pub corrupt_lines: u64,
    pub dropped_events: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticsTail {
    pub status: DiagnosticsStatus,
    pub events: Vec<DiagnosticEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupportBundleFile {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupportBundleManifest {
    pub format: String,
    pub schema_version: u32,
    pub created_ms: i64,
    pub redacted: bool,
    pub network_egress: bool,
    pub note: String,
    pub files: Vec<SupportBundleFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupportPayload {
    pub format: String,
    pub created_ms: i64,
    pub schema_version: u32,
    pub sqlite_version: String,
    pub os: String,
    pub arch: String,
    pub doctor: DoctorReport,
    pub host_resources: HostResourceSummary,
    pub diagnostics: DiagnosticsStatus,
    pub recent_events: Vec<DiagnosticEvent>,
}

/// Maps every service error to a closed static diagnostic class without exposing raw OS paths,
/// URLs, query strings, credentials, prompts, or SQLite messages.
#[must_use]
pub const fn classify_error(error: &Error) -> &'static str {
    match error {
        Error::Io(_) => "io",
        Error::LibraryBusy => "library_busy",
        Error::Protocol(_) => "protocol",
        Error::Json(_) => "json",
        Error::Timeout => "timeout",
        Error::ServiceStopped => "service_stopped",
        Error::Remote { .. } => "remote",
        Error::Database(_) => "database",
        Error::Budget(_) => "budget",
        Error::Money(_) => "money",
        Error::Pricing(_) => "pricing",
        Error::ProviderRefused(_) => "provider_refused",
        Error::InvalidInput(_) => "invalid_input",
        Error::FutureSchema { .. } => "future_schema",
        Error::ForeignCatalog => "foreign_catalog",
        Error::CatalogIntegrity => "catalog_integrity",
        Error::NotFound => "not_found",
        Error::IdempotencyConflict => "idempotency_conflict",
        Error::RequestState => "request_state",
        Error::LedgerIntegrity => "ledger_integrity",
        Error::CaptureIntegrity => "capture_integrity",
        Error::SourceIntegrity => "source_integrity",
        Error::SourceCapacity => "source_capacity",
        Error::PodcastIntegrity => "podcast_integrity",
        Error::PodcastCapacity => "podcast_capacity",
        Error::StorageQuota => "storage_quota",
        Error::StorageIntegrity => "storage_integrity",
        Error::MissingMediaStore { .. } => "missing_media_store",
        Error::MissingMediaObject { .. } => "missing_media_object",
        Error::ServiceRequired => "service_required",
        Error::DestinationDenied => "destination_denied",
        Error::Acquisition(_) => "acquisition",
        Error::NativeContainment(_) => "native_containment",
        Error::DirectoryRefresh(_) => "directory_refresh",
        Error::DirectoryRefreshRate => "directory_refresh_rate",
        Error::Analysis(_) => "analysis",
        Error::StaleCapture => "stale_capture",
        Error::CaptureCapacity => "capture_capacity",
        Error::CaptureTransition(_) => "capture_transition",
        Error::Clock(_) => "clock",
        Error::CursorExpired => "cursor_expired",
        Error::CursorOtherEpoch => "cursor_other_epoch",
    }
}

/// Keeps only strictly bounded ASCII identifier tokens so paths, URLs, query parameters,
/// control characters, or free-form user text can never enter the diagnostic ring.
#[must_use]
pub fn sanitize_entity_id(value: &str) -> Option<String> {
    if value.is_empty()
        || value.len() > MAX_ENTITY_ID_BYTES
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':' | b'.'))
    {
        return None;
    }
    Some(value.to_owned())
}

fn valid_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_TOKEN_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

/// Input payload for recording one closed allow-listed diagnostic event.
#[derive(Debug, Clone, Copy)]
pub struct DiagnosticRecord<'a> {
    pub component: DiagnosticComponent,
    pub stage: &'static str,
    pub outcome: &'static str,
    pub error: Option<&'a Error>,
    pub entity_id: Option<&'a str>,
    pub duration_ms: Option<u64>,
    pub count: Option<u64>,
}

/// Fault-isolated local diagnostic ring writer owned by the service actor.
#[derive(Debug)]
pub struct DiagnosticSink {
    library_dir: PathBuf,
    next_seq: u64,
    dropped_events: u64,
    last_write_fault: Option<&'static str>,
}

impl DiagnosticSink {
    #[must_use]
    pub fn new(library_dir: PathBuf) -> Self {
        Self {
            library_dir,
            next_seq: 1,
            dropped_events: 0,
            last_write_fault: None,
        }
    }

    #[must_use]
    pub const fn dropped_events(&self) -> u64 {
        self.dropped_events
    }

    #[must_use]
    pub const fn last_write_fault(&self) -> Option<&'static str> {
        self.last_write_fault
    }

    /// Best-effort append of one closed allow-listed event. Never fails or blocks callers.
    pub fn record(&mut self, record: DiagnosticRecord<'_>) {
        if !valid_token(record.stage) || !valid_token(record.outcome) {
            self.dropped_events = self.dropped_events.saturating_add(1);
            self.last_write_fault = Some("invalid_token");
            return;
        }
        let ts_ms = crate::storage::now_ms().unwrap_or(0);
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let event = DiagnosticEvent {
            ts_ms,
            seq,
            component: record.component,
            stage: record.stage.to_owned(),
            outcome: record.outcome.to_owned(),
            error_class: record.error.map(|err| classify_error(err).to_owned()),
            entity_id: record.entity_id.and_then(sanitize_entity_id),
            duration_ms: record.duration_ms,
            count: record.count,
        };
        if let Err(fault) = self.append(&event) {
            self.dropped_events = self.dropped_events.saturating_add(1);
            self.last_write_fault = Some(fault);
        }
    }

    fn append(&self, event: &DiagnosticEvent) -> std::result::Result<(), &'static str> {
        let mut line = serde_json::to_vec(event).map_err(|_| "encode")?;
        line.push(b'\n');
        if line.len() > MAX_EVENT_LINE_BYTES {
            return Err("event_too_large");
        }
        let dir = ensure_private_dir(&self.library_dir)?;
        let current = dir.join(CURRENT_FILE);
        reject_regular_link(&current)?;
        let existing_len = match fs::symlink_metadata(&current) {
            Ok(meta) if meta.is_file() => meta.len(),
            Ok(_) => return Err("unexpected_file_type"),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => 0,
            Err(_) => return Err("metadata"),
        };
        let add = u64::try_from(line.len()).unwrap_or(u64::MAX);
        if existing_len.saturating_add(add) > MAX_FILE_BYTES {
            let previous = dir.join(PREVIOUS_FILE);
            reject_regular_link(&previous)?;
            let _ = fs::remove_file(&previous);
            fs::rename(&current, &previous).map_err(|_| "rotate")?;
        }
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&current).map_err(|_| "open")?;
        file.write_all(&line).map_err(|_| "write")?;
        Ok(())
    }

    #[must_use]
    pub fn status(&self) -> DiagnosticsStatus {
        inspect_status(
            &self.library_dir,
            self.dropped_events,
            self.last_write_fault,
        )
    }
}

fn ensure_private_dir(library_dir: &Path) -> std::result::Result<PathBuf, &'static str> {
    let dir = library_dir.join(DIAGNOSTICS_DIR);
    reject_symlink_entry(&dir)?;
    match fs::symlink_metadata(&dir) {
        Ok(meta) if meta.is_dir() => {
            #[cfg(unix)]
            verify_private_dir_unix(&dir)?;
            Ok(dir)
        }
        Ok(_) => Err("not_a_directory"),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(&dir).map_err(|_| "mkdir")?;
            Ok(dir)
        }
        Err(_) => Err("metadata"),
    }
}

#[cfg(unix)]
fn verify_private_dir_unix(dir: &Path) -> std::result::Result<(), &'static str> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::symlink_metadata(dir)
        .map_err(|_| "metadata")?
        .permissions()
        .mode()
        & 0o777;
    if mode & 0o077 != 0 {
        return Err("insecure_permissions");
    }
    Ok(())
}

fn reject_regular_link(path: &Path) -> std::result::Result<(), &'static str> {
    crate::library::reject_link(path).map_err(|_| "link_refused")
}

fn reject_symlink_entry(path: &Path) -> std::result::Result<(), &'static str> {
    crate::library::reject_symlink(path).map_err(|_| "link_refused")
}

/// Inspect `<library>/diagnostics/` without failing on absent directory or corrupt lines.
#[must_use]
pub fn inspect_status(
    library_dir: &Path,
    runtime_dropped: u64,
    runtime_fault: Option<&'static str>,
) -> DiagnosticsStatus {
    let tail = read_ring(library_dir, 0, runtime_dropped, runtime_fault);
    tail.status
}

/// Read up to `limit` (clamped to [`MAX_TAIL_EVENTS`]) newest valid diagnostic events.
#[must_use]
pub fn read_tail(
    library_dir: &Path,
    limit: usize,
    runtime_dropped: u64,
    runtime_fault: Option<&'static str>,
) -> DiagnosticsTail {
    read_ring(
        library_dir,
        limit.min(MAX_TAIL_EVENTS),
        runtime_dropped,
        runtime_fault,
    )
}

fn read_ring(
    library_dir: &Path,
    limit: usize,
    runtime_dropped: u64,
    runtime_fault: Option<&'static str>,
) -> DiagnosticsTail {
    let mut status = DiagnosticsStatus {
        files: 0,
        bytes: 0,
        max_bytes: MAX_TOTAL_BYTES,
        events_readable: 0,
        corrupt_lines: 0,
        dropped_events: runtime_dropped,
        fault: runtime_fault.map(str::to_owned),
    };
    let dir = library_dir.join(DIAGNOSTICS_DIR);
    if reject_symlink_entry(&dir).is_err() {
        status.fault = Some("link_refused".into());
        return DiagnosticsTail {
            status,
            events: Vec::new(),
        };
    }
    let meta = match fs::symlink_metadata(&dir) {
        Ok(meta) if meta.is_dir() => meta,
        Ok(_) => {
            status.fault = Some("not_a_directory".into());
            return DiagnosticsTail {
                status,
                events: Vec::new(),
            };
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return DiagnosticsTail {
                status,
                events: Vec::new(),
            };
        }
        Err(_) => {
            status.fault = Some("unreadable".into());
            return DiagnosticsTail {
                status,
                events: Vec::new(),
            };
        }
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 && status.fault.is_none() {
            status.fault = Some("insecure_permissions".into());
        }
    }
    #[cfg(not(unix))]
    let _ = meta;

    let mut ring = std::collections::VecDeque::with_capacity(limit);
    for name in [PREVIOUS_FILE, CURRENT_FILE] {
        let path = dir.join(name);
        read_ring_file(&path, limit, &mut status, &mut ring);
    }
    DiagnosticsTail {
        status,
        events: ring.into_iter().collect(),
    }
}

fn read_ring_file(
    path: &Path,
    limit: usize,
    status: &mut DiagnosticsStatus,
    ring: &mut std::collections::VecDeque<DiagnosticEvent>,
) {
    if reject_regular_link(path).is_err() {
        status.fault = Some("link_refused".into());
        return;
    }
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => meta,
        Ok(_) => {
            status.fault = Some("unexpected_file_type".into());
            return;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
        Err(_) => {
            status.fault = Some("unreadable".into());
            return;
        }
    };
    status.files = status.files.saturating_add(1);
    status.bytes = status.bytes.saturating_add(meta.len());
    let Ok(file) = File::open(path) else {
        status.fault = Some("unreadable".into());
        return;
    };
    let reader = BufReader::new(file.take(MAX_FILE_BYTES + 1));
    for line in reader.lines() {
        let Ok(text) = line else {
            status.corrupt_lines = status.corrupt_lines.saturating_add(1);
            break;
        };
        if text.is_empty() {
            continue;
        }
        if text.len() > MAX_EVENT_LINE_BYTES {
            status.corrupt_lines = status.corrupt_lines.saturating_add(1);
            continue;
        }
        match serde_json::from_str::<DiagnosticEvent>(&text) {
            Ok(event) if valid_event(&event) => {
                status.events_readable = status.events_readable.saturating_add(1);
                if limit > 0 {
                    if ring.len() == limit {
                        ring.pop_front();
                    }
                    ring.push_back(event);
                }
            }
            _ => {
                status.corrupt_lines = status.corrupt_lines.saturating_add(1);
            }
        }
    }
}

fn valid_event(event: &DiagnosticEvent) -> bool {
    valid_token(&event.stage)
        && valid_token(&event.outcome)
        && event.error_class.as_deref().is_none_or(valid_token)
        && event
            .entity_id
            .as_deref()
            .is_none_or(|id| sanitize_entity_id(id).is_some())
}

/// Remove rotated diagnostic files without touching catalog, ledger, or media.
/// # Errors
/// Fails if `<library>/diagnostics` or a ring file is a symlink or cannot be removed.
pub fn clear(library_dir: &Path) -> Result<u64> {
    let dir = library_dir.join(DIAGNOSTICS_DIR);
    crate::library::reject_symlink(&dir)?;
    if !dir.try_exists()? {
        return Ok(0);
    }
    if !fs::symlink_metadata(&dir)?.is_dir() {
        return Err(Error::InvalidInput("diagnostics path is not a directory"));
    }
    let mut removed = 0_u64;
    for name in [CURRENT_FILE, PREVIOUS_FILE] {
        let path = dir.join(name);
        crate::library::reject_link(&path)?;
        match fs::remove_file(&path) {
            Ok(()) => removed = removed.saturating_add(1),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(removed)
}

/// Export a bounded, redacted local support snapshot into a fresh `0700` directory.
/// Contains no URLs, endpoints, credentials, prompts, transcripts, translations, or media,
/// and makes zero network requests.
/// # Errors
/// Refuses an existing destination or unreadable catalog.
pub fn export_support(
    library_dir: &Path,
    store: &Store,
    destination: &Path,
    runtime_dropped: u64,
    runtime_fault: Option<&'static str>,
) -> Result<SupportBundleManifest> {
    if destination.try_exists()? || fs::symlink_metadata(destination).is_ok() {
        return Err(Error::InvalidInput(
            "support export destination already exists; choose a new directory",
        ));
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(destination)?;

    let snapshot = crate::control::doctor::apply_with_runtime(
        store,
        Some(library_dir),
        runtime_dropped,
        runtime_fault,
    )?;
    let doctor = snapshot.doctor.ok_or(Error::CatalogIntegrity)?;
    let host_resources = store.host_resource_summary()?;
    let tail = read_tail(library_dir, MAX_TAIL_EVENTS, runtime_dropped, runtime_fault);
    let created_ms = crate::storage::now_ms()?;
    let payload = SupportPayload {
        format: SUPPORT_BUNDLE_FORMAT.into(),
        created_ms,
        schema_version: snapshot.schema_version,
        sqlite_version: snapshot.sqlite_version,
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        doctor,
        host_resources,
        diagnostics: tail.status,
        recent_events: tail.events,
    };
    let support_bytes = serde_json::to_vec_pretty(&payload)?;
    let support_file = write_private_file(&destination.join("support.json"), &support_bytes)?;
    let manifest = SupportBundleManifest {
        format: SUPPORT_BUNDLE_FORMAT.into(),
        schema_version: crate::storage::SCHEMA_VERSION,
        created_ms,
        redacted: true,
        network_egress: false,
        note: "Redacted local diagnostics export. Contains no URLs, endpoints, credentials, prompts, transcripts, translations, or media.".into(),
        files: vec![SupportBundleFile {
            path: "support.json".into(),
            bytes: support_file.0,
            sha256: support_file.1,
        }],
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    write_private_file(&destination.join("manifest.json"), &manifest_bytes)?;
    crate::library::sync_dir(destination)?;
    crate::library::sync_parent_dir(destination)?;
    Ok(manifest)
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(u64, String)> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    let digest = hex(&Sha256::digest(bytes));
    let len = u64::try_from(bytes.len()).map_err(|_| Error::InvalidInput("file length"))?;
    Ok((len, digest))
}

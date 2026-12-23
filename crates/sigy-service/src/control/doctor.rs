//! Read-only preflight. It does not refresh, delete, or contact a network.

use std::fmt::Write;

use serde::{Deserialize, Serialize};

use super::Snapshot;
use crate::{
    Result,
    storage::{
        Store,
        discovery::{DIRECTORY_FRESH_MS, DirectoryStatus},
        dvr::DvrStatus,
        media_store::{DEFAULT_STORE_ID, MediaStoreState},
    },
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DoctorState {
    Ok,
    Attention,
    Blocked,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DoctorCheck {
    pub name: String,
    pub state: DoctorState,
    pub detail: String,
    pub command: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DoctorReport {
    pub checks: Vec<DoctorCheck>,
}

impl DoctorReport {
    #[must_use]
    pub fn blocked(&self) -> bool {
        self.checks
            .iter()
            .any(|check| check.state == DoctorState::Blocked)
    }

    #[must_use]
    pub fn attention(&self) -> bool {
        self.checks
            .iter()
            .any(|check| check.state == DoctorState::Attention)
    }
}

pub(crate) fn decoder_is_file(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4_096
        && !path.chars().any(char::is_control)
        && std::path::Path::new(path).is_file()
}

pub(crate) fn apply(store: &Store) -> Result<Snapshot> {
    let library_dir = store.library_directory();
    apply_with_runtime(store, library_dir.as_deref(), 0, None)
}

pub(crate) fn apply_with_runtime(
    store: &Store,
    library_dir: Option<&std::path::Path>,
    runtime_dropped: u64,
    runtime_fault: Option<&'static str>,
) -> Result<Snapshot> {
    let mut view = super::snapshot(store)?;
    let directory = store.directory_status()?;
    let dvr = store.dvr_status()?;
    view.doctor = Some(inspect(
        store,
        &view,
        &directory,
        &dvr,
        library_dir,
        runtime_dropped,
        runtime_fault,
    )?);
    view.directory = Some(directory);
    view.dvr = Some(dvr);
    Ok(view)
}

fn inspect(
    store: &Store,
    view: &Snapshot,
    directory: &DirectoryStatus,
    dvr: &DvrStatus,
    library_dir: Option<&std::path::Path>,
    runtime_dropped: u64,
    runtime_fault: Option<&'static str>,
) -> Result<DoctorReport> {
    let checks = vec![
        catalog(view, store.catalog_quick_check()?),
        check(
            "native recovery",
            if store.native_completion_unproven()? {
                DoctorState::Blocked
            } else {
                DoctorState::Ok
            },
            if store.native_completion_unproven()? {
                "Recovery completion unproven; native claims and cleanup remain held.".into()
            } else {
                "No unresolved task withdrawal completion.".into()
            },
            None,
        ),
        provider(view.provider_dispatch_available),
        budgets(&view.budgets),
        decoder(dvr.decoder.as_ref()),
        decoder_containment(),
        worker_network_sandbox(),
        quota(dvr),
        storage_placement(store, library_dir)?,
        directory_cache(directory),
        directory_refresh(directory),
        podcasts(store)?,
        publisher_text(store)?,
        captures(view.captures.interrupted),
        recognition(
            &store.recognition_pace()?,
            &store.recognition_queue()?,
            &store.recognition_arrival()?,
            &store.recognition_worker_cost()?,
            &store.missing_recognition_evidence()?,
        ),
        host_resources(&store.host_resource_summary()?),
        diagnostics_check(library_dir, runtime_dropped, runtime_fault),
    ];
    Ok(DoctorReport { checks })
}

fn diagnostics_check(
    library_dir: Option<&std::path::Path>,
    runtime_dropped: u64,
    runtime_fault: Option<&'static str>,
) -> DoctorCheck {
    let Some(dir) = library_dir else {
        return check(
            "diagnostics",
            DoctorState::Ok,
            "No local diagnostics directory configured for this catalog.".into(),
            None,
        );
    };
    let status = crate::diagnostics::inspect_status(dir, runtime_dropped, runtime_fault);
    let kib = status.bytes / 1024;
    let cap_kib = status.max_bytes / 1024;
    let mut detail = format!(
        "Private local diagnostics ring: {} file(s), {kib}/{cap_kib} KiB, {} readable event(s).",
        status.files, status.events_readable
    );
    let mut state = DoctorState::Ok;
    if status.dropped_events > 0 {
        state = DoctorState::Attention;
        let _ = write!(
            detail,
            " Diagnostics dropped {} event(s) under write/disk fault (capture unaffected).",
            status.dropped_events
        );
    }
    if status.corrupt_lines > 0 {
        state = DoctorState::Attention;
        let _ = write!(
            detail,
            " Ignored {} truncated or corrupt diagnostic line(s).",
            status.corrupt_lines
        );
    }
    if let Some(fault) = &status.fault {
        state = DoctorState::Attention;
        let _ = write!(detail, " Diagnostic ring fault: {fault}.");
    }
    let command = (state == DoctorState::Attention).then(|| "sigy diagnostics status".into());
    check("diagnostics", state, detail, command)
}

/// Update the `diagnostics` check with live actor counters when the service owns the ring.
pub(crate) fn note_diagnostics_runtime(
    report: &mut DoctorReport,
    library_dir: &std::path::Path,
    runtime_dropped: u64,
    runtime_fault: Option<&'static str>,
) {
    if runtime_dropped == 0 && runtime_fault.is_none() {
        return;
    }
    let updated = diagnostics_check(Some(library_dir), runtime_dropped, runtime_fault);
    if let Some(slot) = report.checks.iter_mut().find(|c| c.name == "diagnostics") {
        *slot = updated;
    } else {
        report.checks.push(updated);
    }
}

fn host_resources(summary: &crate::storage::resources::HostResourceSummary) -> DoctorCheck {
    let policy = summary.policy;
    let mib = |bytes: u64| bytes / (1024 * 1024);
    let mut detail = format!(
        "Configured host envelope: {} MiB memory ({} MiB capture headroom), {} mCPU ({} mCPU headroom), {} worker slots ({} headroom), {} device slots; active: {} MiB, {} mCPU, {} slots ({} claims).",
        mib(policy.max_memory_bytes),
        mib(policy.capture_headroom_memory_bytes),
        policy.max_cpu_milli,
        policy.capture_headroom_cpu_milli,
        policy.max_worker_slots,
        policy.capture_headroom_worker_slots,
        policy.max_device_slots,
        mib(summary.total_active.memory_bytes),
        summary.total_active.cpu_milli,
        summary.total_active.worker_slots,
        summary.active_claims,
    );
    let state = if summary.recovery_held_claims > 0 {
        let _ = write!(
            detail,
            " {} claim(s) remain recovery-held after unproven restart.",
            summary.recovery_held_claims
        );
        DoctorState::Attention
    } else {
        DoctorState::Ok
    };
    detail.push_str(" Configured envelope only; not measured host capacity.");
    check("host_resources", state, detail, None)
}

fn catalog(view: &Snapshot, intact: bool) -> DoctorCheck {
    if intact {
        check(
            "catalog",
            DoctorState::Ok,
            format!(
                "schema {} and SQLite {}",
                view.schema_version, view.sqlite_version
            ),
            None,
        )
    } else {
        check(
            "catalog",
            DoctorState::Blocked,
            "the catalog failed SQLite quick_check".into(),
            None,
        )
    }
}

fn provider(available: bool) -> DoctorCheck {
    if available {
        check(
            "provider",
            DoctorState::Blocked,
            "paid dispatch is available without a qualified provider".into(),
            None,
        )
    } else {
        check(
            "provider",
            DoctorState::Ok,
            "paid dispatch is off".into(),
            None,
        )
    }
}

fn budgets(budgets: &[super::BudgetView]) -> DoctorCheck {
    let Some(global) = budgets.iter().find(|budget| budget.scope == "global") else {
        return check(
            "budget",
            DoctorState::Blocked,
            "the global budget is missing".into(),
            Some("sigy budget show".into()),
        );
    };
    if global.frozen {
        return check(
            "budget",
            DoctorState::Attention,
            "the global budget is frozen".into(),
            Some("sigy budget show".into()),
        );
    }
    check(
        "budget",
        DoctorState::Ok,
        format!("global limit ${}", global.limit_usd),
        None,
    )
}

fn decoder(path: Option<&String>) -> DoctorCheck {
    let Some(path) = path else {
        return check(
            "decoder",
            DoctorState::Attention,
            "no FFmpeg decoder is configured. Recording and playback need one.".into(),
            Some("sigy dvr configure --decoder PATH_TO_FFMPEG".into()),
        );
    };
    if decoder_is_file(path) {
        check(
            "decoder",
            DoctorState::Ok,
            "the configured decoder is a file".into(),
            None,
        )
    } else {
        check(
            "decoder",
            DoctorState::Blocked,
            "the configured decoder is not a file".into(),
            Some("sigy dvr configure --decoder PATH_TO_FFMPEG".into()),
        )
    }
}

fn decoder_containment() -> DoctorCheck {
    match crate::recordings::audio::NativeAudioGroup::for_decoder() {
        Ok(_group) => check(
            "decoder_containment",
            DoctorState::Ok,
            if cfg!(target_os = "macos") {
                "macOS Seatbelt (/usr/bin/sandbox-exec) and process-group teardown accepted decoder containment without network or filesystem-write access. Whole-tree kernel RSS and CPU accounting remain Windows Job Object and delegated Linux cgroup v2 capabilities; no child was started."
                    .into()
            } else {
                "An empty native group accepted the decoder memory, process and CPU limits. No child was started; this is not decoder or platform qualification."
                    .into()
            },
            None,
        ),
        Err(error) => check(
            "decoder_containment",
            DoctorState::Blocked,
            blocked_containment_detail(&error),
            None,
        ),
    }
}

fn worker_network_sandbox() -> DoctorCheck {
    match crate::execution::sandbox::probe_network_isolation() {
        crate::execution::sandbox::NetworkIsolation::KernelDenied { mechanism, detail } => check(
            "worker_network_sandbox",
            DoctorState::Ok,
            format!("{mechanism}: {detail}"),
            None,
        ),
        crate::execution::sandbox::NetworkIsolation::Unavailable { reason } => check(
            "worker_network_sandbox",
            DoctorState::Attention,
            reason.into(),
            None,
        ),
    }
}

fn quota(dvr: &DvrStatus) -> DoctorCheck {
    if dvr.available_bytes == 0 {
        check(
            "quota",
            DoctorState::Attention,
            format!(
                "no quota remains. Retention is {} days. Kept and archived media stay.",
                dvr.retention_days
            ),
            Some("sigy dvr status".into()),
        )
    } else {
        check(
            "quota",
            DoctorState::Ok,
            format!(
                "{} bytes available. Retention is {} days.",
                dvr.available_bytes, dvr.retention_days
            ),
            None,
        )
    }
}

fn storage_placement(store: &Store, library_dir: Option<&std::path::Path>) -> Result<DoctorCheck> {
    let inventory = store.placement_inventory()?;
    if library_dir.is_some()
        && inventory
            .stores
            .iter()
            .any(|s| s.id == DEFAULT_STORE_ID && !s.mount_healthy)
    {
        return Ok(check(
            "storage_placement",
            DoctorState::Blocked,
            "Default library media directory failed containment or link checks.".into(),
            Some("sigy library storage-status".into()),
        ));
    }
    let broken_with_data: Vec<&str> = inventory
        .stores
        .iter()
        .filter(|s| {
            s.id != DEFAULT_STORE_ID
                && s.state != MediaStoreState::Offline
                && !s.mount_healthy
                && s.object_count > 0
        })
        .map(|s| s.id.as_str())
        .collect();
    if !broken_with_data.is_empty() {
        return Ok(check(
            "storage_placement",
            DoctorState::Blocked,
            format!(
                "Media store mount or marker unavailable ({}); refusing deletion or fallback.",
                broken_with_data.join(", ")
            ),
            Some("sigy library storage-status".into()),
        ));
    }
    let empty_unhealthy: Vec<&str> = inventory
        .stores
        .iter()
        .filter(|s| {
            s.id != DEFAULT_STORE_ID
                && s.state != MediaStoreState::Offline
                && !s.mount_healthy
                && s.object_count == 0
        })
        .map(|s| s.id.as_str())
        .collect();
    if !empty_unhealthy.is_empty() {
        return Ok(check(
            "storage_placement",
            DoctorState::Attention,
            format!(
                "Registered empty media store mount unavailable: {}.",
                empty_unhealthy.join(", ")
            ),
            Some("sigy library storage-status".into()),
        ));
    }
    if inventory.pending_move_count > 0 {
        return Ok(check(
            "storage_placement",
            DoctorState::Attention,
            format!(
                "{} interrupted media move receipt(s) awaiting reconciliation ({} bytes temp-reserved).",
                inventory.pending_move_count, inventory.temp_reserved_bytes
            ),
            Some("sigy library reconcile-moves".into()),
        ));
    }
    let extra_stores = inventory.stores.len().saturating_sub(1);
    let moved_objects: u64 = inventory
        .stores
        .iter()
        .filter(|s| s.id != DEFAULT_STORE_ID)
        .map(|s| s.object_count)
        .sum();
    Ok(check(
        "storage_placement",
        DoctorState::Ok,
        format!(
            "{} store(s) ({} external), {} relocated object(s), {} temp-reserved bytes; physical medium locality unmeasured.",
            inventory.stores.len(),
            extra_stores,
            moved_objects,
            inventory.temp_reserved_bytes
        ),
        None,
    ))
}

fn directory_cache(directory: &DirectoryStatus) -> DoctorCheck {
    if directory.cached_stations == 0 {
        return check(
            "directory",
            DoctorState::Attention,
            "the station cache is empty. Favorites are kept when a refresh merges a page.".into(),
            Some(directory_fetch()),
        );
    }
    if directory.stale_stations > 0 {
        return check(
            "directory",
            DoctorState::Attention,
            format!(
                "{} of {} cached stations are older than 24 hours. They stay searchable. A refresh does not delete unseen stations or favorites.",
                directory.stale_stations, directory.cached_stations
            ),
            Some(directory_fetch()),
        );
    }
    check(
        "directory",
        DoctorState::Ok,
        format!(
            "{} cached stations are within 24 hours. This is a partial cache, not the world catalog. Favorites: {}.",
            directory.cached_stations, directory.favorite_stations
        ),
        None,
    )
}

fn directory_refresh(directory: &DirectoryStatus) -> DoctorCheck {
    let Some(refresh) = &directory.latest_refresh else {
        return check(
            "directory_refresh",
            DoctorState::Ok,
            "no directory refresh has run".into(),
            None,
        );
    };
    match refresh.state.as_str() {
        "running" => check(
            "directory_refresh",
            DoctorState::Attention,
            format!("refresh {} is already running", refresh.id),
            Some(crate::guidance::refresh_status(&refresh.id)),
        ),
        "failed" | "interrupted" => check(
            "directory_refresh",
            DoctorState::Attention,
            format!(
                "refresh {} is {}. The previous cache was kept.",
                refresh.id, refresh.state
            ),
            Some(directory_fetch()),
        ),
        "completed" => check(
            "directory_refresh",
            DoctorState::Ok,
            format!(
                "refresh {} completed. Accepted {} and skipped {}.",
                refresh.id, refresh.accepted, refresh.skipped
            ),
            None,
        ),
        _ => check(
            "directory_refresh",
            DoctorState::Blocked,
            format!("refresh {} has state {}", refresh.id, refresh.state),
            None,
        ),
    }
}

fn podcasts(store: &Store) -> Result<DoctorCheck> {
    let health = store.podcast_cache_health(DIRECTORY_FRESH_MS)?;
    if health.subscriptions == 0 {
        return Ok(check(
            "podcasts",
            DoctorState::Ok,
            "no podcast subscriptions".into(),
            None,
        ));
    }
    if health.missing_snapshots > 0 || health.stale_snapshots > 0 {
        return Ok(check(
            "podcasts",
            DoctorState::Attention,
            format!(
                "{} subscriptions, {} without a snapshot, {} snapshots older than 24 hours. A refresh does not download enclosures.",
                health.subscriptions, health.missing_snapshots, health.stale_snapshots
            ),
            Some("sigy podcast refresh SUBSCRIPTION".into()),
        ));
    }
    Ok(check(
        "podcasts",
        DoctorState::Ok,
        format!(
            "{} podcast snapshots are within 24 hours",
            health.subscriptions
        ),
        None,
    ))
}

fn publisher_text(store: &Store) -> Result<DoctorCheck> {
    let running = store.running_publisher_fetches()?;
    if running == 0 {
        Ok(check(
            "publisher_text",
            DoctorState::Ok,
            "no publisher text fetch is running".into(),
            None,
        ))
    } else {
        Ok(check(
            "publisher_text",
            DoctorState::Attention,
            "a publisher text fetch is already running. One fetch runs at a time.".into(),
            None,
        ))
    }
}

fn recognition(
    pace: &crate::storage::recognition::RecognitionPace,
    queue: &crate::storage::recognition::RecognitionQueue,
    arrival: &crate::storage::recognition::ArrivalReport,
    cost: &crate::storage::recognition::WorkerCost,
    missing_evidence: &crate::storage::languages::MissingEvidenceSummary,
) -> DoctorCheck {
    let mut detail = crate::storage::recognition::describe_recognition(
        &crate::storage::recognition::describe(pace),
        &crate::storage::recognition::describe_queue(queue),
    );
    detail.push(' ');
    detail.push_str(&crate::storage::recognition::describe_arrival(arrival));
    detail.push(' ');
    detail.push_str(&crate::storage::recognition::describe_cost(cost));
    let mut state = DoctorState::Ok;
    if missing_evidence.count > 0 {
        state = DoctorState::Attention;
        append_missing_evidence(&mut detail, missing_evidence);
    }
    check("recognition", state, detail, None)
}

fn append_missing_evidence(
    detail: &mut String,
    missing: &crate::storage::languages::MissingEvidenceSummary,
) {
    let noun = if missing.count == 1 {
        "transcript is"
    } else {
        "transcripts are"
    };
    if let Some(latest) = &missing.latest {
        let _ = write!(
            detail,
            " {} succeeded recognition {noun} missing recognizer language evidence (latest: {}, {}). Translation without a recognizer label is attempted without language routing.",
            missing.count, latest.job_id, latest.reason
        );
    }
}

/// Surface in-memory recognizer evidence write failures that could not be persisted to SQLite.
pub(crate) fn note_unrecorded_evidence_failures(
    report: &mut DoctorReport,
    unrecorded: &[crate::storage::languages::RecognitionEvidenceFailure],
) {
    if unrecorded.is_empty() {
        return;
    }
    let Some(check) = report
        .checks
        .iter_mut()
        .find(|item| item.name == "recognition")
    else {
        return;
    };
    if check.state == DoctorState::Ok {
        check.state = DoctorState::Attention;
    }
    if let Some(latest) = unrecorded.last() {
        let noun = if unrecorded.len() == 1 {
            "write"
        } else {
            "writes"
        };
        let _ = write!(
            check.detail,
            " {} recognizer language evidence {noun} failed without a durable record (latest: {}, {}).",
            unrecorded.len(),
            latest.job_id,
            latest.reason
        );
    }
}

fn captures(interrupted: u64) -> DoctorCheck {
    if interrupted == 0 {
        check(
            "captures",
            DoctorState::Ok,
            "no interrupted capture is holding a reservation".into(),
            None,
        )
    } else {
        check(
            "captures",
            DoctorState::Attention,
            format!(
                "{interrupted} interrupted captures keep their reservation until the attempt is deleted"
            ),
            Some("sigy record list".into()),
        )
    }
}

fn directory_fetch() -> String {
    crate::guidance::DirectoryHint::empty_fetch().command()
}

fn blocked_containment_detail(error: &crate::Error) -> String {
    compose_blocked_containment(&containment_cause(error))
}

fn compose_blocked_containment(cause: &str) -> String {
    format!(
        "Listening, recording and analysis are held. {cause}. {}",
        containment_platform()
    )
}

fn containment_platform() -> &'static str {
    if cfg!(target_os = "linux") {
        "Linux needs a managed user unit with cpu, memory and pids delegation. These limits are unsupported without that unit."
    } else if cfg!(target_os = "macos") {
        "macOS native containment needs /usr/bin/sandbox-exec (Seatbelt) and process-group support; whole-tree RSS limits remain unsupported on macOS."
    } else {
        "These memory, process and CPU limits are unsupported on this host."
    }
}

fn containment_cause(error: &crate::Error) -> String {
    let raw = std::error::Error::source(error)
        .map(ToString::to_string)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| error.to_string());
    readable_cause(&raw)
}

fn readable_cause(raw: &str) -> String {
    let text = raw
        .replace("bounded native containment unavailable:", "")
        .replace("inspect `sigy doctor`", "")
        .replace(';', " ");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        "the operating system refused the requested limits".into()
    } else {
        text
    }
}

fn check(name: &str, state: DoctorState, detail: String, command: Option<String>) -> DoctorCheck {
    DoctorCheck {
        name: name.to_owned(),
        state,
        detail,
        command,
    }
}

#[cfg(test)]
mod tests {
    use super::DoctorState;
    use crate::storage::Store;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn fresh_library_reports_attention_without_a_network_call() -> TestResult {
        let directory = tempfile::tempdir()?;
        let store = Store::open(&directory.path().join("catalog.sqlite3"))?;
        let report = super::apply(&store)?.doctor.ok_or("missing doctor")?;
        if report
            .checks
            .iter()
            .any(|check| check.state == DoctorState::Blocked && check.name != "decoder_containment")
        {
            return Err(format!("fresh library was blocked: {report:?}").into());
        }
        let names = report
            .checks
            .iter()
            .filter(|check| check.state == DoctorState::Attention)
            .map(|check| check.name.as_str())
            .collect::<Vec<_>>();
        if !names.contains(&"decoder") || !names.contains(&"directory") {
            return Err(format!("missing attention: {names:?}").into());
        }
        let directory = report
            .checks
            .iter()
            .find(|check| check.name == "directory")
            .ok_or("directory")?;
        if directory.command.as_deref() != Some("sigy radio search --fetch") {
            return Err(format!("empty cache hint drifted: {directory:?}").into());
        }
        if report.checks.iter().any(|check| {
            check
                .command
                .as_deref()
                .is_some_and(|command| command.contains("NEW_ID"))
        }) || report.checks.iter().any(|check| {
            check.detail.contains("inspect `sigy doctor`")
                || check
                    .detail
                    .contains("bounded native containment unavailable")
        }) {
            return Err(format!("doctor detail still points at itself: {report:?}").into());
        }
        let recognition = report
            .checks
            .iter()
            .find(|check| check.name == "recognition")
            .ok_or("recognition")?;
        if recognition.state != DoctorState::Ok
            || recognition.detail
                != "no completed recognition has a measured duration, so pace is unmeasured. No recognition job is queued. Recognition arrival is unmeasured on this library. Recognition worker cost is unmeasured on this library."
            || recognition.command.is_some()
        {
            return Err(format!("fresh pace was not unmeasured: {recognition:?}").into());
        }
        let sandbox = report
            .checks
            .iter()
            .find(|check| check.name == "worker_network_sandbox")
            .ok_or("worker_network_sandbox")?;
        if cfg!(target_os = "macos") {
            if sandbox.state != DoctorState::Ok || !sandbox.detail.contains("macos_seatbelt") {
                return Err(format!("macOS network sandbox was not ok: {sandbox:?}").into());
            }
        } else if cfg!(windows) && sandbox.state != DoctorState::Attention {
            return Err(
                format!("Windows network sandbox must report attention: {sandbox:?}").into(),
            );
        }
        Ok(())
    }

    #[test]
    fn blocked_containment_names_unsupported_limits_without_a_self_reference() {
        let cause = super::readable_cause(
            "bounded native containment unavailable: memory limit is not supported on this platform; inspect `sigy doctor`",
        );
        assert_eq!(cause, "memory limit is not supported on this platform");
        assert_eq!(
            super::readable_cause("inspect `sigy doctor`"),
            "the operating system refused the requested limits"
        );
        let detail = super::compose_blocked_containment(&cause);
        assert!(detail.starts_with("Listening, recording and analysis are held."));
        assert!(detail.contains("not supported"));
        assert!(detail.contains("unsupported"));
        assert!(!detail.contains("sigy doctor"));
        assert!(!detail.contains("bounded native containment unavailable"));
    }

    #[test]
    fn stale_station_stays_cached_and_a_missing_decoder_blocks() -> TestResult {
        let root = tempfile::tempdir()?;
        let mut store = Store::open(&root.path().join("catalog.sqlite3"))?;
        store.configure_dvr(
            50_000_000_000,
            256 * 1024 * 1024,
            14,
            &std::env::current_exe()?.display().to_string(),
        )?;
        store.begin_refresh(
            "refresh:v1",
            &crate::discovery::RefreshRequest {
                filter: crate::discovery::StationFilter::default(),
                limit: 10,
                offset: 0,
                mirror: None,
                network: crate::sources::NetworkScope::PublicInternet {},
            },
        )?;
        let body = serde_json::json!([{
            "stationuuid": "12345678-1234-1234-1234-123456789abc",
            "name": "Local",
            "url": "https://radio.example/one",
            "countrycode": "CA",
            "language": "french",
            "tags": "news",
            "lastcheckok": 1
        }]);
        let batch = crate::discovery::radio_browser::parse(
            &serde_json::to_vec(&body)?,
            10,
            "https://directory.example".into(),
        )?;
        store.finish_refresh("refresh:v1", batch)?;
        store.set_cached_observation_age(1)?;
        let stale = super::apply(&store)?.doctor.ok_or("missing doctor")?;
        let directory = stale
            .checks
            .iter()
            .find(|check| check.name == "directory")
            .ok_or("directory")?;
        if directory.state != DoctorState::Attention
            || stale.checks.iter().any(|check| {
                check.state == DoctorState::Blocked && check.name != "decoder_containment"
            })
        {
            return Err(format!("stale cache was not attention: {directory:?}").into());
        }
        store.clear_cached_observation_time()?;
        let missing_time = super::apply(&store)?.doctor.ok_or("missing doctor")?;
        let missing_time_check = missing_time
            .checks
            .iter()
            .find(|check| check.name == "directory")
            .ok_or("directory")?;
        if missing_time_check.state != DoctorState::Attention
            || missing_time.checks.iter().any(|check| {
                check.state == DoctorState::Blocked && check.name != "decoder_containment"
            })
        {
            return Err(format!("undated cache was not attention: {missing_time_check:?}").into());
        }
        let missing = root.path().join("missing-ffmpeg");
        store.set_decoder_path(&missing.display().to_string())?;
        let blocked = super::apply(&store)?.doctor.ok_or("missing doctor")?;
        if !blocked.blocked() {
            return Err("a missing decoder file was not blocked".into());
        }
        Ok(())
    }
}

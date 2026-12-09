use std::fs;

use super::*;
use crate::{
    control::DoctorState,
    library::Library,
    sources::{HttpSource, NetworkScope},
};

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

#[test]
fn ring_rotates_within_cap_survives_corrupt_tail_and_clears_cleanly() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut sink = DiagnosticSink::new(dir.path().to_path_buf());
    // Write enough events to force rotation past 512 KiB while staying <= 2 files / 1 MiB.
    for index in 0..4_500_u64 {
        sink.record(DiagnosticRecord {
            component: DiagnosticComponent::Control,
            stage: "ipc_request",
            outcome: "ok",
            error: None,
            entity_id: Some("job-rotation-1234567890abcdef1234567890abcdef1234567890abcdef"),
            duration_ms: Some(index % 100),
            count: Some(index),
        });
    }
    let status = sink.status();
    assert_eq!(status.dropped_events, 0);
    assert!(status.fault.is_none());
    assert_eq!(status.files, 2);
    assert!(status.bytes <= MAX_TOTAL_BYTES);
    let tail = read_tail(dir.path(), 10, 0, None);
    assert_eq!(tail.events.len(), 10);
    assert_eq!(tail.events.last().map(|e| e.seq), Some(4_500));

    // Inject a truncated/corrupt trailing line and verify recovery without error.
    let current = dir.path().join(DIAGNOSTICS_DIR).join(CURRENT_FILE);
    let mut file = OpenOptions::new().append(true).open(&current)?;
    file.write_all(b"{\"ts_ms\":1,\"seq\":99999,\"truncated")?;
    drop(file);
    let after = read_tail(dir.path(), 5, 0, None);
    assert_eq!(after.status.corrupt_lines, 1);
    assert_eq!(after.events.len(), 5);

    let removed = clear(dir.path())?;
    assert_eq!(removed, 2);
    assert_eq!(inspect_status(dir.path(), 0, None).files, 0);
    Ok(())
}

#[test]
fn disk_pressure_and_tamper_isolate_diagnostics_from_catalog_and_surface_attention() -> TestResult {
    let dir = tempfile::tempdir()?;
    let library = Library::open(dir.path(), true)?;
    // Block <library>/diagnostics by placing a regular file where the directory must live.
    fs::write(dir.path().join(DIAGNOSTICS_DIR), b"blocked")?;
    let mut sink = DiagnosticSink::new(dir.path().to_path_buf());
    sink.record(DiagnosticRecord {
        component: DiagnosticComponent::Capture,
        stage: "seal_segment",
        outcome: "ok",
        error: None,
        entity_id: Some("rec-1"),
        duration_ms: Some(12),
        count: Some(1),
    });
    assert_eq!(sink.dropped_events(), 1);
    assert_eq!(sink.last_write_fault(), Some("not_a_directory"));

    // Catalog operations remain completely unaffected by diagnostic failure.
    let source = HttpSource::new(
        "Stream",
        "https://radio.example/live",
        NetworkScope::PublicInternet {},
    )?;
    let mut library = library;
    library.store_mut().register_source("src:v1", &source)?;
    assert!(library.store().source("src:v1")?.is_some());

    // Doctor surfaces Attention (never Blocked) on diagnostics fault.
    let report = crate::control::doctor::apply_with_runtime(
        library.store(),
        Some(dir.path()),
        sink.dropped_events(),
        sink.last_write_fault(),
    )?
    .doctor
    .ok_or("missing doctor")?;
    let check = report
        .checks
        .iter()
        .find(|item| item.name == "diagnostics")
        .ok_or("missing diagnostics check")?;
    assert_eq!(check.state, DoctorState::Attention, "{check:?}");
    assert!(check.detail.contains("dropped 1"));
    Ok(())
}

#[test]
fn canary_secrets_never_appear_in_diagnostics_doctor_or_support_export() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut library = Library::open(dir.path(), true)?;
    let canaries = [
        "CANARY_PROVIDER_KEY_9f8e7d",
        "CANARY_SOURCE_PATH_4a3b2c",
        "CANARY_QUERY_TOKEN_7x6y5z",
        "CANARY_PODCAST_SECRET_1m2n3p",
        "CANARY_TASK_GOAL_8q9r0s",
        "CANARY_TRANSCRIPT_TEXT_5t6u7v",
        "CANARY_STDERR_ANSI_3w4x5y",
    ];
    let source = HttpSource::new(
        "Station",
        &format!(
            "https://radio.example/{}?token={}",
            canaries[1], canaries[2]
        ),
        NetworkScope::PublicInternet {},
    )?;
    library
        .store_mut()
        .register_source("canary-src:v1", &source)?;
    library.store_mut().subscribe_podcast(
        "pod:v1",
        &format!("https://feeds.example/rss?auth={}", canaries[3]),
        NetworkScope::PublicInternet {},
        crate::sources::RedirectPolicy::Deny,
    )?;

    let mut sink = DiagnosticSink::new(dir.path().to_path_buf());
    // Attempt to pass raw hostile strings containing every canary into entity_id / error paths.
    for canary in &canaries {
        let hostile_id = format!("https://radio.example/{canary}?x=1\u{1b}[31m\u{202e}");
        let io_err = Error::Io(std::io::Error::other(format!("failed opening {canary}")));
        let dir_err = Error::DirectoryRefresh(format!("upstream said {canary}"));
        sink.record(DiagnosticRecord {
            component: DiagnosticComponent::Control,
            stage: "request_failed",
            outcome: "error",
            error: Some(&io_err),
            entity_id: Some(&hostile_id),
            duration_ms: Some(5),
            count: None,
        });
        sink.record(DiagnosticRecord {
            component: DiagnosticComponent::Discovery,
            stage: "refresh_failed",
            outcome: "error",
            error: Some(&dir_err),
            entity_id: Some("valid-id-1"),
            duration_ms: Some(9),
            count: Some(1),
        });
    }

    let doctor_json = serde_json::to_string(&crate::control::doctor::apply_with_runtime(
        library.store(),
        Some(dir.path()),
        sink.dropped_events(),
        sink.last_write_fault(),
    )?)?;
    let export_dir = dir.path().join("support-out");
    let manifest = export_support(
        dir.path(),
        library.store(),
        &export_dir,
        sink.dropped_events(),
        sink.last_write_fault(),
    )?;
    assert!(manifest.redacted);
    assert!(!manifest.network_egress);

    let mut inspected = vec![
        ("doctor.json".to_owned(), doctor_json),
        (
            "support.json".to_owned(),
            fs::read_to_string(export_dir.join("support.json"))?,
        ),
        (
            "manifest.json".to_owned(),
            fs::read_to_string(export_dir.join("manifest.json"))?,
        ),
    ];
    for name in [CURRENT_FILE, PREVIOUS_FILE] {
        let path = dir.path().join(DIAGNOSTICS_DIR).join(name);
        if path.exists() {
            inspected.push((name.to_owned(), fs::read_to_string(path)?));
        }
    }
    for (source_name, body) in &inspected {
        for canary in &canaries {
            assert!(
                !body.contains(canary),
                "canary {canary} leaked into {source_name}"
            );
        }
        assert!(
            !body.contains('\u{1b}') && !body.contains('\u{202e}'),
            "control/bidi character leaked into {source_name}"
        );
    }
    Ok(())
}

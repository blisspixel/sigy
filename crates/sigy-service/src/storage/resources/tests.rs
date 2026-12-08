use std::path::Path;

use sigy_core::capture::CaptureEvent;

use super::*;
use crate::{
    control::doctor::{self, DoctorState},
    library::Library,
    recordings::retained::RetainedReadReceipt,
    sources::{HttpHop, HttpSource, NetworkScope},
    storage::{
        dvr::{GapCause, Publication, Retention, SegmentOpen, SegmentSeal},
        now_ms,
    },
};

type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const DEFAULT_FREE_FLOOR: u64 = 64 * 1024 * 1024;

fn register_source(store: &mut Store, id: &str) -> Result<()> {
    let _ = store.register_source(
        id,
        &HttpSource::new(
            "Fixture Radio",
            &format!("https://example.com/{id}"),
            NetworkScope::PublicInternet {},
        )?,
    )?;
    Ok(())
}

fn configure_fixture_dvr(store: &mut Store, minimum_free_bytes: u64) -> Result<()> {
    let exe = std::env::current_exe()?;
    store.configure_dvr(
        256 * 1024 * 1024,
        minimum_free_bytes,
        14,
        exe.to_str().ok_or(Error::StorageIntegrity)?,
    )?;
    Ok(())
}

fn publish_fixture_recording(
    library: &mut Library,
    id: &str,
    source: &str,
    bytes: &[u8],
) -> Result<()> {
    let sha = crate::recognition::sha256_hex(bytes);
    let rec = library
        .store_mut()
        .admit_recording(id, source, 60, 1024 * 1024, Retention::Temporary, false)?
        .ok_or(Error::StorageIntegrity)?;
    library.store_mut().publish_recording(
        &rec.version,
        &Publication {
            bytes: u64::try_from(bytes.len()).map_err(|_| Error::StorageIntegrity)?,
            sha256: sha,
            format: "wav",
            decoded_microseconds: 2_000_000,
            end_reason: "end_of_body",
            http_route: vec![HttpHop {
                origin: "https://example.com".into(),
                peer: ([8, 8, 8, 8], 443).into(),
                status: 200,
            }],
            observations: Vec::new(),
            segments_sealed: false,
            gap: None,
        },
    )?;
    let key = library
        .store()
        .recording(id)?
        .intervals
        .first()
        .ok_or(Error::StorageIntegrity)?
        .object_key
        .clone();
    crate::recordings::checked_directory(library.directory(), true)?;
    std::fs::write(
        crate::recordings::media_path(library.directory(), &key)?,
        bytes,
    )?;
    Ok(())
}

#[test]
fn policy_bounds_and_headroom_validation_fail_closed() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut store = Store::open(&root.path().join("catalog.sqlite3"))?;
    let default = store.host_resource_summary()?;
    assert_eq!(default.policy, HostResourcePolicy::default());
    assert_eq!(default.active_claims, 0);
    assert_eq!(default.recovery_held_claims, 0);

    let invalid_mem = HostResourcePolicy {
        max_memory_bytes: MIN_HOST_MEMORY_BYTES - 1,
        ..HostResourcePolicy::default()
    };
    assert!(store.configure_host_resources(&invalid_mem).is_err());

    let default_policy = HostResourcePolicy::default();
    let invalid_headroom = HostResourcePolicy {
        capture_headroom_memory_bytes: default_policy.max_memory_bytes + 1,
        ..default_policy
    };
    assert!(store.configure_host_resources(&invalid_headroom).is_err());

    let invalid_slots = HostResourcePolicy {
        capture_headroom_worker_slots: default_policy.max_worker_slots + 1,
        ..default_policy
    };
    assert!(store.configure_host_resources(&invalid_slots).is_err());

    // Tightening policy preserves existing active claims while refusing further admissions.
    assert_eq!(
        store.acquire_resource_claim(&ResourceRequest::listen("existing-l1"), 10)?,
        AcquireOutcome::Acquired
    );
    let tight = HostResourcePolicy {
        max_memory_bytes: 2 * CAPTURE_MEMORY_BYTES + LISTEN_MEMORY_BYTES,
        max_cpu_milli: 2 * CAPTURE_CPU_MILLI + LISTEN_CPU_MILLI,
        max_worker_slots: 3,
        max_device_slots: 1,
        capture_headroom_memory_bytes: 2 * CAPTURE_MEMORY_BYTES,
        capture_headroom_cpu_milli: 2 * CAPTURE_CPU_MILLI,
        capture_headroom_worker_slots: 2,
    };
    let updated = store.configure_host_resources(&tight)?;
    assert_eq!(updated.active_claims, 1);
    assert_eq!(
        store.acquire_resource_claim(&ResourceRequest::listen("blocked-l2"), 11)?,
        AcquireOutcome::Exhausted("host-capture-headroom-memory")
    );
    store.audit_host_resources()?;
    Ok(())
}

fn setup_headroom_library(lib_dir: &Path) -> TestResult<Library> {
    let mut library = Library::open(lib_dir, true)?;
    configure_fixture_dvr(library.store_mut(), DEFAULT_FREE_FLOOR)?;
    for name in ["src-a", "src-b", "src-c", "src-d", "src-e"] {
        register_source(library.store_mut(), name)?;
    }
    publish_fixture_recording(&mut library, "rec-pin", "src-e", &[0x2a; 128])?;
    library
        .store_mut()
        .admit_analysis("pin-1", "rec-pin", false, 10)?;
    library.store_mut().publish_analysis("pin-1", 1)?;
    let policy = HostResourcePolicy {
        max_memory_bytes: 2 * 1024 * 1024 * 1024,
        max_cpu_milli: 3_000,
        max_worker_slots: 4,
        max_device_slots: 1,
        capture_headroom_memory_bytes: 2 * CAPTURE_MEMORY_BYTES,
        capture_headroom_cpu_milli: 2 * CAPTURE_CPU_MILLI,
        capture_headroom_worker_slots: 2,
    };
    library.store_mut().configure_host_resources(&policy)?;
    Ok(library)
}

#[test]
fn non_capture_cannot_consume_reserved_capture_headroom_and_captures_still_admit() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut library = setup_headroom_library(&root.path().join("lib"))?;

    // Fill the entire 512 MiB / 2-slot non-capture ceiling with two direct listens.
    assert!(library.store_mut().begin_listen("listen-1", "src-c")?);
    assert!(library.store_mut().begin_listen("listen-2", "src-d")?);

    // A third listen, a retained reader, and a verification job are all refused/deferred.
    assert!(
        library
            .store_mut()
            .begin_listen("listen-3", "src-e")
            .is_err()
    );
    assert!(
        library
            .store_mut()
            .admit_retained_reader("reader-blocked", "rec-pin", 0, 20)
            .is_err()
    );
    library
        .store_mut()
        .enqueue_verification("verify-deferred", "pin-1", 1, 21)?;
    assert!(
        library
            .store_mut()
            .claim_verification("verify-deferred", "owner-1", 22)?
            .is_none()
    );
    assert_eq!(
        library.store().analysis_job("verify-deferred")?.state,
        "queued"
    );

    // Despite 100% saturated non-capture capacity, BOTH captures admit immediately inside headroom!
    let cap1 = library
        .store_mut()
        .admit_recording(
            "cap-1",
            "src-a",
            60,
            1024 * 1024,
            Retention::Temporary,
            false,
        )?
        .ok_or("cap-1 missing")?;
    let cap2 = library
        .store_mut()
        .admit_recording(
            "cap-2",
            "src-b",
            60,
            1024 * 1024,
            Retention::Temporary,
            false,
        )?
        .ok_or("cap-2 missing")?;
    let summary = library.store().host_resource_summary()?;
    assert_eq!(summary.capture_active.worker_slots, 2);
    assert_eq!(
        summary.capture_active.memory_bytes,
        2 * CAPTURE_MEMORY_BYTES
    );
    assert_eq!(summary.non_capture_active.worker_slots, 2);
    assert_eq!(summary.total_active.worker_slots, 4);

    // Finishing one listen immediately frees non-capture room for the deferred verification.
    library.store_mut().finish_listen("listen-1", "wav")?;
    let claimed = library
        .store_mut()
        .claim_verification("verify-deferred", "owner-1", 25)?;
    assert!(claimed.is_some());

    // Fail captures cleanly and verify claims release completely.
    library
        .store_mut()
        .fail_recording(&cap1.version, &Error::Acquisition("stopped"))?;
    library
        .store_mut()
        .fail_recording(&cap2.version, &Error::Acquisition("stopped"))?;
    library.store_mut().finish_listen("listen-2", "wav")?;
    library.store_mut().finish_verification(
        "verify-deferred",
        1,
        Err(Error::Analysis("cancelled")),
        30,
    )?;
    let final_summary = library.store().host_resource_summary()?;
    assert_eq!(final_summary.active_claims, 0);
    assert_eq!(final_summary.total_active.memory_bytes, 0);
    assert_eq!(final_summary.total_active.worker_slots, 0);
    Ok(())
}

#[test]
fn exclusive_device_claims_prevent_double_allocation_and_release_cleanly() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut store = Store::open(&root.path().join("catalog.sqlite3"))?;
    let gpu_req = ResourceRequest::recognition("asr-1", 1, 1 << 30, 2, Some("gpu:0".into()));
    assert_eq!(
        store.acquire_resource_claim(&gpu_req, 10)?,
        AcquireOutcome::Acquired
    );
    let same_gpu = ResourceRequest::translation("mt-1", 1, 1 << 30, 2, Some("gpu:0".into()));
    assert_eq!(
        store.acquire_resource_claim(&same_gpu, 11)?,
        AcquireOutcome::Exhausted("host-device-busy")
    );
    let second_gpu = ResourceRequest::translation("mt-2", 1, 1 << 30, 2, Some("gpu:1".into()));
    assert_eq!(
        store.acquire_resource_claim(&second_gpu, 12)?,
        AcquireOutcome::Exhausted("host-device-slot-envelope")
    );
    // CPU-only work still fits while the exclusive device is held.
    let cpu_req = ResourceRequest::verification("verify-1", 1);
    assert_eq!(
        store.acquire_resource_claim(&cpu_req, 13)?,
        AcquireOutcome::Acquired
    );
    assert_eq!(store.host_resource_summary()?.active_devices, vec!["gpu:0"]);

    assert!(store.release_resource_claim(WorkloadClass::Recognition, "asr-1", 15, "succeeded")?);
    assert_eq!(
        store.acquire_resource_claim(&same_gpu, 16)?,
        AcquireOutcome::Acquired
    );
    Ok(())
}

#[test]
fn resource_claims_are_immutable_audited_and_survive_backup_restore() -> TestResult {
    let root = tempfile::tempdir()?;
    let lib_dir = root.path().join("lib");
    let mut library = Library::open(&lib_dir, true)?;
    configure_fixture_dvr(library.store_mut(), DEFAULT_FREE_FLOOR)?;
    register_source(library.store_mut(), "src-1")?;
    publish_fixture_recording(&mut library, "rec-1", "src-1", &[0x55; 256])?;
    let (spec, created) =
        library
            .store_mut()
            .admit_retained_reader("reader-hold", "rec-1", 0, 100)?;
    assert!(created);

    // SQLite triggers enforce no-delete and immutable claim identity.
    assert!(
        library
            .store()
            .connection
            .execute("DELETE FROM resource_claims", [])
            .is_err()
    );
    assert!(
        library
            .store()
            .connection
            .execute(
                "UPDATE resource_claims SET memory_bytes = 0 WHERE owner_id = 'reader-hold'",
                [],
            )
            .is_err()
    );

    // Restart transitions unproven retained reader and its resource claim to recovery_held.
    assert_eq!(library.store_mut().recover_retained_readers(120)?, 1);
    let held_summary = library.store().host_resource_summary()?;
    assert_eq!(held_summary.recovery_held_claims, 1);
    assert_eq!(held_summary.active_claims, 0);
    assert_eq!(
        held_summary.non_capture_active.memory_bytes,
        RETAINED_READER_MEMORY_BYTES
    );

    // Doctor surfaces recovery_held host resource claims as Attention.
    let report = doctor::apply(library.store())?.doctor.ok_or("doctor")?;
    let check = report
        .checks
        .iter()
        .find(|item| item.name == "host_resources")
        .ok_or("host_resources check missing")?;
    assert_eq!(check.state, DoctorState::Attention);
    assert!(check.detail.contains("1 claim(s) remain recovery-held"));

    // Invalid transition recovery_held -> active is refused by SQL trigger.
    assert!(
        library
            .store()
            .connection
            .execute(
                "UPDATE resource_claims SET state = 'active' WHERE owner_id = 'reader-hold'",
                [],
            )
            .is_err()
    );

    // Backup, verify, and restore preserve the recovery_held claim cleanly.
    let backup_dir = root.path().join("backup");
    crate::backup::backup(&library, &backup_dir)?;
    crate::backup::verify(&backup_dir)?;
    let restored_dir = root.path().join("restored");
    crate::backup::restore(&backup_dir, &restored_dir)?;
    let restored = Store::open(&restored_dir.join("catalog.sqlite3"))?;
    assert_eq!(restored.host_resource_summary()?.recovery_held_claims, 1);

    // Completing the reader releases the claim and prevents any further update.
    let receipt = RetainedReadReceipt::for_test_completed(spec);
    library.store_mut().finish_retained_reader(&receipt, 150)?;
    assert_eq!(
        library
            .store()
            .host_resource_summary()?
            .recovery_held_claims,
        0
    );
    assert!(
        library
            .store()
            .connection
            .execute(
                "UPDATE resource_claims SET release_reason = 'tampered' WHERE owner_id = 'reader-hold'",
                [],
            )
            .is_err()
    );
    Ok(())
}

#[test]
fn v55_catalog_migrates_to_v56_backfilling_active_work_and_rolling_back_conflicts() -> TestResult {
    let root = tempfile::tempdir()?;
    let lib_dir = root.path().join("lib");
    let mut library = Library::open(&lib_dir, true)?;
    let catalog = lib_dir.join("catalog.sqlite3");
    configure_fixture_dvr(library.store_mut(), DEFAULT_FREE_FLOOR)?;
    for src in ["src-cap", "src-listen", "src-rec"] {
        register_source(library.store_mut(), src)?;
    }
    publish_fixture_recording(&mut library, "rec-done", "src-rec", &[0x11; 128])?;
    library
        .store_mut()
        .admit_analysis("pin-mig", "rec-done", false, 10)?;
    library.store_mut().publish_analysis("pin-mig", 1)?;

    // Seed active capture, active listen, recovery_held retained reader, and running verification.
    let _cap = library.store_mut().admit_recording(
        "cap-mig",
        "src-cap",
        60,
        1024 * 1024,
        Retention::Temporary,
        false,
    )?;
    assert!(
        library
            .store_mut()
            .begin_listen("listen-mig", "src-listen")?
    );
    let _reader = library
        .store_mut()
        .admit_retained_reader("reader-mig", "rec-done", 0, 20)?;
    library.store_mut().recover_retained_readers(25)?;
    let _verify = library
        .store_mut()
        .admit_verification("verify-mig", "pin-mig", 1, 30)?;

    // Downgrade to genuine v55 and inject a conflicting table to prove atomic rollback.
    revert_056_for_tests(&library.store().connection)?;
    library
        .store()
        .connection
        .execute_batch("CREATE TABLE host_resource_policy(conflict INTEGER);")?;
    library
        .store()
        .connection
        .pragma_update(None, "user_version", 55)?;
    drop(library);

    assert!(Store::open(&catalog).is_err());
    let conn = rusqlite::Connection::open(&catalog)?;
    let version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(version, 55);
    conn.execute_batch("DROP TABLE host_resource_policy;")?;
    drop(conn);

    // Reopen migrates cleanly to v56 and backfills all 4 claims.
    let reopened = Store::open(&catalog)?;
    let migrated_version: u32 =
        reopened
            .connection
            .pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(migrated_version, crate::storage::SCHEMA_VERSION);
    let summary = reopened.host_resource_summary()?;
    assert_eq!(summary.active_claims, 3);
    assert_eq!(summary.recovery_held_claims, 1);
    assert_eq!(summary.capture_active.worker_slots, 1);
    assert_eq!(summary.non_capture_active.worker_slots, 3);
    Ok(())
}

fn seal_fixture_segment(
    library: &mut Library,
    token: &crate::storage::captures::CaptureVersion,
    payload: &[u8],
    duration_us: u64,
) -> Result<crate::storage::captures::CaptureVersion> {
    let SegmentOpen::Opened {
        version,
        object_key,
        ..
    } = library.store_mut().open_segment(token)?
    else {
        return Err(Error::StorageQuota);
    };
    crate::recordings::checked_directory(library.directory(), true)?;
    std::fs::write(
        crate::recordings::media_path(library.directory(), &object_key)?,
        payload,
    )?;
    let sha = crate::recognition::sha256_hex(payload);
    library.store_mut().seal_segment(
        &version,
        &SegmentSeal {
            bytes: u64::try_from(payload.len()).map_err(|_| Error::StorageIntegrity)?,
            sha256: sha,
            format: "wav",
            decoded_microseconds: duration_us,
        },
    )
}

fn verify_restored_segments(restored_dir: &Path, expected_payloads: &[&[u8]]) -> TestResult {
    let restored = Store::open(&restored_dir.join("catalog.sqlite3"))?;
    let record = restored.recording("multi-cap")?;
    assert_eq!(record.intervals.len(), expected_payloads.len());
    for (interval, expected) in record.intervals.iter().zip(expected_payloads) {
        let on_disk = std::fs::read(crate::recordings::media_path(
            restored_dir,
            &interval.object_key,
        )?)?;
        assert_eq!(on_disk.as_slice(), *expected);
        assert_eq!(crate::recognition::sha256_hex(&on_disk), interval.sha256);
    }
    assert!(
        record
            .gaps
            .iter()
            .any(|gap| gap.cause == GapCause::Recovery)
    );
    let clock_rec = restored.recording("clock-cap")?;
    assert_eq!(clock_rec.intervals.len(), 1);
    assert!(
        clock_rec
            .gaps
            .iter()
            .any(|gap| gap.cause == GapCause::BackwardClock)
    );
    assert_eq!(restored.host_resource_summary()?.active_claims, 0);
    assert_eq!(restored.host_resource_summary()?.recovery_held_claims, 0);
    Ok(())
}

fn recover_and_restore_fault_matrix(
    root: &Path,
    lib_dir: &Path,
    token: &crate::storage::captures::CaptureVersion,
    reader_spec: crate::storage::retained_readers::RetainedReadSpec,
    segments: &[&[u8]],
) -> TestResult {
    let mut recovered = Library::open(lib_dir, false)?;
    assert_eq!(recovered.store_mut().recover_captures()?, 1);
    recovered.store_mut().recover_listens()?;
    assert_eq!(
        recovered.store_mut().recover_retained_readers(now_ms()?)?,
        1
    );
    recovered.store_mut().recover_analysis_jobs()?;
    recovered.store_mut().recover_translation_jobs()?;

    let after_recovery = recovered.store().host_resource_summary()?;
    assert_eq!(after_recovery.active_claims, 0);
    assert_eq!(after_recovery.recovery_held_claims, 1);
    assert_eq!(recovered.store().recording("multi-cap")?.intervals.len(), 2);
    assert_eq!(
        recovered.store().capture("multi-cap")?.ok_or("cap")?.state,
        sigy_core::capture::CaptureState::Interrupted
    );
    assert!(
        recovered
            .store_mut()
            .transition_capture(token, CaptureEvent::Stop, "stale")
            .is_err()
    );

    let receipt = RetainedReadReceipt::for_test_completed(reader_spec);
    recovered
        .store_mut()
        .finish_retained_reader(&receipt, now_ms()?)?;
    assert_eq!(
        recovered
            .store()
            .host_resource_summary()?
            .recovery_held_claims,
        0
    );

    let backup_dir = root.join("backup");
    crate::backup::backup(&recovered, &backup_dir)?;
    crate::backup::verify(&backup_dir)?;
    let restored_dir = root.join("restored");
    crate::backup::restore(&backup_dir, &restored_dir)?;
    verify_restored_segments(&restored_dir, segments)?;
    Ok(())
}

/// S-07 Tier-1 deterministic multi-cycle fault matrix:
/// multi-segment sealing, slow retained reader protection vs prune, mid-capture
/// disk-full free-space refusal, backward-clock gap, abrupt restart recovery,
/// and byte-verified clean-destination restore.
#[test]
fn s07_multi_cycle_mixed_workload_fault_matrix_and_clean_restore() -> TestResult {
    let root = tempfile::tempdir()?;
    let lib_dir = root.path().join("lib");
    let mut library = Library::open(&lib_dir, true)?;
    configure_fixture_dvr(library.store_mut(), DEFAULT_FREE_FLOOR)?;
    register_source(library.store_mut(), "stream-main")?;
    register_source(library.store_mut(), "stream-clock")?;
    register_source(library.store_mut(), "stream-listen")?;

    let cap = library
        .store_mut()
        .admit_recording(
            "multi-cap",
            "stream-main",
            120,
            64 * 1024 * 1024,
            Retention::Temporary,
            false,
        )?
        .ok_or("capture missing")?;
    let mut token = library.store_mut().connect_recording(&cap.version)?;
    let clock_cap = library
        .store_mut()
        .admit_recording(
            "clock-cap",
            "stream-clock",
            120,
            64 * 1024 * 1024,
            Retention::Temporary,
            false,
        )?
        .ok_or("clock capture missing")?;
    let clock_token = library.store_mut().connect_recording(&clock_cap.version)?;
    assert!(
        library
            .store_mut()
            .begin_listen("concurrent-listen", "stream-listen")?
    );

    let seg0 = vec![0xa1_u8; 4096];
    token = seal_fixture_segment(&mut library, &token, &seg0, 2_000_000)?;
    let _clock_token =
        seal_fixture_segment(&mut library, &clock_token, &vec![0xc3_u8; 2048], 1_000_000)?;
    let (reader_spec, _) =
        library
            .store_mut()
            .admit_retained_reader("slow-reader", "multi-cap", 0, now_ms()?)?;

    assert!(library.store_mut().note_clock("clock-cap", 0).is_err());
    assert_eq!(
        library
            .store()
            .host_resource_summary()?
            .capture_active
            .worker_slots,
        1
    );

    let seg1 = vec![0xb2_u8; 4096];
    token = seal_fixture_segment(&mut library, &token, &seg1, 2_000_000)?;
    crate::recordings::prune(&mut library)?;
    assert_eq!(library.store().recording("multi-cap")?.intervals.len(), 2);

    configure_fixture_dvr(library.store_mut(), (i64::MAX as u64) / 2)?;
    assert!(matches!(
        crate::recordings::check_free_space(&library),
        Err(Error::StorageQuota)
    ));
    configure_fixture_dvr(library.store_mut(), DEFAULT_FREE_FLOOR)?;
    let SegmentOpen::Opened { .. } = library.store_mut().open_segment(&token)? else {
        return Err("expected open segment 2".into());
    };
    drop(library);

    recover_and_restore_fault_matrix(root.path(), &lib_dir, &token, reader_spec, &[&seg0, &seg1])
}

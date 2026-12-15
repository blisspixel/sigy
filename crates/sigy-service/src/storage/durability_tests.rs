//! Operation 39 multi-cycle durability, crash-restart, disk-pressure,
//! concurrent-reservation, playhead, and schedule fault tests.

use std::{fs, io::Write, path::Path, time::Duration};

use sha2::{Digest, Sha256};
use sigy_core::capture::CaptureState;

use super::{
    Store,
    captures::CaptureVersion,
    dvr::{GapCause, OPEN_SEGMENT_CEILING, Retention, SegmentOpen, SegmentSeal, hex},
    now_ms,
    resources::{
        CAPTURE_CPU_MILLI, CAPTURE_MEMORY_BYTES, HostResourcePolicy, LISTEN_CPU_MILLI,
        LISTEN_MEMORY_BYTES,
    },
    schedules::ScheduleDraft,
};
use crate::{
    Error, Result, backup,
    library::{Library, sync_dir, sync_parent_dir},
    recordings::{
        self, Located, earliest_retained, live_edge, locate, position_expired,
        retained::RetainedReadReceipt,
    },
    sources::{HttpSource, NetworkScope},
};

type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const FREE_FLOOR: u64 = 64 * 1024 * 1024;
const SEG_A: &[u8] = b"op39-cycle1-segment-0-audio-bytes";
const SEG_B: &[u8] = b"op39-cycle1-segment-1-audio-bytes";
const SEG_SCHED: &[u8] = b"op39-cycle2-scheduled-segment-0-bytes";
const SEG_C3: &[u8] = b"op39-cycle3-segment-0-audio-bytes";

fn configure_dvr(store: &mut Store, quota_bytes: u64, min_free: u64) -> Result<()> {
    let exe = std::env::current_exe()?
        .to_str()
        .ok_or(Error::StorageIntegrity)?
        .to_owned();
    store.configure_dvr(quota_bytes, min_free, 14, &exe)
}

fn register_sources(store: &mut Store, ids: &[&str]) -> Result<()> {
    for id in ids {
        store.register_source(
            id,
            &HttpSource::new(
                "Durability Radio",
                &format!("https://durability.example/{id}"),
                NetworkScope::PublicInternet {},
            )?,
        )?;
    }
    Ok(())
}

/// Write a `.part` file, flush + `sync_all`, rename to `.media`, sync media dir,
/// and commit `seal_segment` in SQLite (WAL + synchronous=FULL).
fn write_and_seal_segment(
    library: &mut Library,
    token: &CaptureVersion,
    payload: &[u8],
    duration_us: u64,
) -> Result<CaptureVersion> {
    let SegmentOpen::Opened {
        version,
        object_key,
        ..
    } = library.store_mut().open_segment(token)?
    else {
        return Err(Error::StorageQuota);
    };
    let media_dir = recordings::checked_directory(library.directory(), true)?;
    let part = media_dir.join(format!("{object_key}.part"));
    let final_path = media_dir.join(format!("{object_key}.media"));
    {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)?;
        file.write_all(payload)?;
        file.sync_all()?;
    }
    fs::rename(&part, &final_path)?;
    sync_dir(&media_dir)?;
    library.store_mut().seal_segment(
        &version,
        &SegmentSeal {
            bytes: u64::try_from(payload.len()).map_err(|_| Error::StorageIntegrity)?,
            sha256: hex(&Sha256::digest(payload)),
            format: "wav",
            decoded_microseconds: duration_us,
        },
    )
}

fn open_uncommitted_tail(library: &mut Library, token: &CaptureVersion) -> Result<CaptureVersion> {
    let SegmentOpen::Opened {
        version,
        object_key,
        ..
    } = library.store_mut().open_segment(token)?
    else {
        return Err(Error::StorageQuota);
    };
    let media_dir = recordings::checked_directory(library.directory(), true)?;
    let part = media_dir.join(format!("{object_key}.part"));
    fs::write(&part, b"uncommitted-5000ms-live-tail-bytes")?;
    Ok(version)
}

fn run_cycle_one_and_crash(
    lib_dir: &Path,
    day1_before_window_ms: i64,
) -> TestResult<(
    CaptureVersion,
    crate::storage::retained_readers::RetainedReadSpec,
    crate::storage::retained_readers::RetainedReadSpec,
)> {
    let mut library = Library::open(lib_dir, true)?;
    // Confirm catalog runs WAL + synchronous=FULL.
    let journal: String =
        library
            .store()
            .connection
            .pragma_query_value(None, "journal_mode", |row| row.get(0))?;
    assert_eq!(journal.to_ascii_lowercase(), "wal");
    let sync_mode: i64 =
        library
            .store()
            .connection
            .pragma_query_value(None, "synchronous", |row| row.get(0))?;
    assert_eq!(sync_mode, 2, "SQLite synchronous=FULL must be 2");

    configure_dvr(library.store_mut(), 512 * 1024 * 1024, FREE_FLOOR)?;
    register_sources(
        library.store_mut(),
        &["src-main", "src-sched", "src-listen", "src-contend"],
    )?;

    // Daily UTC schedule at 12:00:00Z for 300 seconds.
    library.store_mut().create_schedule_at(
        &ScheduleDraft {
            id: "daily-durability".into(),
            source_revision: "src-sched".into(),
            zone: "UTC".into(),
            recurrence: "daily".into(),
            civil_date: None,
            weekday: None,
            hour: 12,
            minute: 0,
            second: 0,
            duration_seconds: 300,
            maximum_bytes: i64::try_from(OPEN_SEGMENT_CEILING * 2)?,
        },
        day1_before_window_ms,
    )?;

    let cap = library
        .store_mut()
        .admit_recording(
            "cap-c1",
            "src-main",
            120,
            OPEN_SEGMENT_CEILING * 4,
            Retention::Temporary,
            false,
        )?
        .ok_or("missing cap-c1")?;
    let mut token = library.store_mut().connect_recording(&cap.version)?;
    token = write_and_seal_segment(&mut library, &token, SEG_A, 2_000_000)?;
    token = write_and_seal_segment(&mut library, &token, SEG_B, 2_000_000)?;

    // Admit two playheads on sealed segments while leaving an open uncommitted tail.
    let (reader_a, _) =
        library
            .store_mut()
            .admit_retained_reader("playhead-a", "cap-c1", 250_000, 100)?;
    let (reader_b, _) =
        library
            .store_mut()
            .admit_retained_reader("playhead-b", "cap-c1", 2_500_000, 101)?;
    let open_token = open_uncommitted_tail(&mut library, &token)?;

    // Before crash: open tail is visible as OpenTail and never playable.
    let rec = library.store().recording("cap-c1")?;
    assert_eq!(live_edge(&rec.intervals), Some(4_000_000));
    assert!(matches!(
        locate(&rec.intervals, &rec.gaps, true, 4_500_000),
        Located::OpenTail { live_us: 4_000_000 }
    ));
    assert!(matches!(
        locate(&rec.intervals, &rec.gaps, true, 500_000),
        Located::Segment { ordinal: 0, .. }
    ));

    // Simulated abrupt process crash: drop without clean shutdown.
    drop(library);
    Ok((open_token, reader_a, reader_b))
}

fn recover_cycle_one_and_run_cycle_two(
    lib_dir: &Path,
    stale_token: &CaptureVersion,
    reader_a: crate::storage::retained_readers::RetainedReadSpec,
    reader_b: crate::storage::retained_readers::RetainedReadSpec,
    day1_after_window_ms: i64,
    day2_late_start_ms: i64,
) -> TestResult<String> {
    let mut library = Library::open(lib_dir, false)?;
    assert_eq!(library.store_mut().recover_captures()?, 1);
    assert_eq!(library.store_mut().recover_retained_readers(200)?, 2);
    recordings::recover_deletions(&mut library)?;

    // Stale pre-crash writer token cannot seal the uncommitted segment 2 tail.
    let stale_seal = library.store_mut().seal_segment(
        stale_token,
        &SegmentSeal {
            bytes: 32,
            sha256: "a".repeat(64),
            format: "wav",
            decoded_microseconds: 1_000_000,
        },
    );
    assert!(stale_seal.is_err());

    let rec = library.store().recording("cap-c1")?;
    assert_eq!(rec.intervals.len(), 2);
    assert_eq!(
        library.store().capture("cap-c1")?.ok_or("cap-c1")?.state,
        CaptureState::Interrupted
    );
    assert!(rec.gaps.iter().any(|g| g.cause == GapCause::Recovery));
    // Uncommitted tail is never exposed as retained media.
    assert_eq!(library.store().retained_objects()?.len(), 2);

    // Retention expiry + prune cannot release segments protected by recovery_held playheads.
    let far_future = now_ms()? + 30 * 86_400_000;
    assert!(!recordings::release_segments_at(
        &mut library,
        far_future,
        true
    )?);
    assert_eq!(library.store().recording("cap-c1")?.intervals.len(), 2);

    // Complete playhead-a; playhead-b still protects segment 1 while segment 0 can release.
    library
        .store_mut()
        .finish_retained_reader(&RetainedReadReceipt::for_test_completed(reader_a), 210)?;
    assert_eq!(
        library
            .store()
            .host_resource_summary()?
            .recovery_held_claims,
        1
    );
    // Complete playhead-b so recovery holds clear cleanly.
    library
        .store_mut()
        .finish_retained_reader(&RetainedReadReceipt::for_test_completed(reader_b), 220)?;
    assert_eq!(
        library
            .store()
            .host_resource_summary()?
            .recovery_held_claims,
        0
    );

    // Schedule recovery after outage: Day 1 window elapsed -> marked missed, 0 launches!
    let missed = library
        .store_mut()
        .reconcile_schedules_at(day1_after_window_ms, true)?;
    assert!(missed.launches.is_empty());
    let occs = library.store().schedule_occurrences("daily-durability")?;
    assert!(
        occs.iter()
            .any(|occ| occ.state == "missed" && occ.miss_reason.as_deref() == Some("elapsed"))
    );

    // Cycle 2: Late start 60s into Day 2's 300s window -> admits once with 240s remaining.
    let day2 = library
        .store_mut()
        .reconcile_schedules_at(day2_late_start_ms, true)?;
    assert_eq!(day2.launches.len(), 1);
    let launch = &day2.launches[0];
    assert_eq!(launch.remaining, Duration::from_secs(240));
    let sched_rec_id = launch.job.version.id().to_owned();

    // Immediate replay during the same open window does NOT double-admit.
    let replay = library
        .store_mut()
        .reconcile_schedules_at(day2_late_start_ms + 5_000, true)?;
    assert!(replay.launches.is_empty());

    // Seal one segment on the scheduled recording, then simulate Cycle 2 crash!
    let token = library.store_mut().connect_recording(&launch.job.version)?;
    let token = write_and_seal_segment(&mut library, &token, SEG_SCHED, 1_500_000)?;
    let _open = open_uncommitted_tail(&mut library, &token)?;
    drop(library);
    Ok(sched_rec_id)
}

fn run_cycle_three_pressure_contention_and_restore(
    root: &Path,
    lib_dir: &Path,
    sched_rec_id: &str,
    day2_late_start_ms: i64,
) -> TestResult {
    let mut library = Library::open(lib_dir, false)?;
    assert_eq!(library.store_mut().recover_captures()?, 1);
    let sched_rec = library.store().recording(sched_rec_id)?;
    assert_eq!(sched_rec.intervals.len(), 1);
    assert!(sched_rec.gaps.iter().any(|g| g.cause == GapCause::Recovery));

    // Reconciling again inside Day 2's window must NOT re-admit the interrupted occurrence.
    let retry = library
        .store_mut()
        .reconcile_schedules_at(day2_late_start_ms + 60_000, true)?;
    assert!(retry.launches.is_empty());

    // Disk-pressure refusal: check_free_space fails closed without disturbing sealed media.
    configure_dvr(
        library.store_mut(),
        512 * 1024 * 1024,
        (i64::MAX as u64) / 2,
    )?;
    assert!(matches!(
        recordings::check_free_space(&library),
        Err(Error::StorageQuota)
    ));
    configure_dvr(library.store_mut(), 512 * 1024 * 1024, FREE_FLOOR)?;

    // Concurrent reservation contention: saturate non-capture host headroom with listen,
    // prove a second non-capture admission fails while a capture still admits inside headroom.
    let tight = HostResourcePolicy {
        max_memory_bytes: CAPTURE_MEMORY_BYTES + LISTEN_MEMORY_BYTES,
        max_cpu_milli: CAPTURE_CPU_MILLI + LISTEN_CPU_MILLI,
        max_worker_slots: 2,
        max_device_slots: 1,
        capture_headroom_memory_bytes: CAPTURE_MEMORY_BYTES,
        capture_headroom_cpu_milli: CAPTURE_CPU_MILLI,
        capture_headroom_worker_slots: 1,
    };
    library.store_mut().configure_host_resources(&tight)?;
    assert!(
        library
            .store_mut()
            .begin_listen("contend-listen", "src-listen")?
    );
    assert!(
        library
            .store_mut()
            .admit_retained_reader("blocked-reader", "cap-c1", 0, 300)
            .is_err()
    );
    let cap3 = library
        .store_mut()
        .admit_recording(
            "cap-c3",
            "src-contend",
            60,
            OPEN_SEGMENT_CEILING * 2,
            Retention::Kept,
            false,
        )?
        .ok_or("cap-c3")?;
    // A second concurrent capture exceeds the 1-slot capture envelope and fails closed.
    assert!(
        library
            .store_mut()
            .admit_recording(
                "cap-c3-overflow",
                "src-main",
                60,
                OPEN_SEGMENT_CEILING * 2,
                Retention::Temporary,
                false,
            )
            .is_err()
    );
    let c3_tok = library.store_mut().connect_recording(&cap3.version)?;
    let _c3_tok = write_and_seal_segment(&mut library, &c3_tok, SEG_C3, 1_000_000)?;
    library.store_mut().finish_listen("contend-listen", "wav")?;
    // Simulate Cycle 3 crash before cap-c3 closes cleanly, then recover.
    drop(library);
    verify_post_cycles_expiry_and_restore(root, lib_dir)
}

fn verify_post_cycles_expiry_and_restore(root: &Path, lib_dir: &Path) -> TestResult {
    let mut final_lib = Library::open(lib_dir, false)?;
    assert_eq!(final_lib.store_mut().recover_captures()?, 1);
    assert_eq!(final_lib.store().host_resource_summary()?.active_claims, 0);

    // Expire segment 0 of cap-c1 and prove timeline playhead expiry reporting.
    let far_future = now_ms()? + 30 * 86_400_000;
    assert!(recordings::release_segments_at(
        &mut final_lib,
        far_future,
        false
    )?);
    let rec_after_release = final_lib.store().recording("cap-c1")?;
    let earliest = earliest_retained(&rec_after_release.intervals);
    assert_eq!(earliest, Some(2_000_000));
    assert!(position_expired(250_000, earliest));
    assert!(!position_expired(2_500_000, earliest));
    assert!(matches!(
        locate(
            &rec_after_release.intervals,
            &rec_after_release.gaps,
            false,
            250_000
        ),
        Located::Outside { .. }
    ));

    // Final backup, independent verify, and clean-root restore after all 3 fault cycles.
    assert_eq!(backup::verify_library_media(&final_lib)?, 3);
    let backup_dir = root.join("backup-after-3-cycles");
    let restored_dir = root.join("restored-after-3-cycles");
    let manifest = backup::backup(&final_lib, &backup_dir)?;
    assert_eq!(manifest.media.len(), 3);
    assert_eq!(backup::verify(&backup_dir)?, manifest);
    drop(final_lib);

    backup::restore(&backup_dir, &restored_dir)?;
    let restored = Library::open(&restored_dir, false)?;
    assert!(restored.store().integrity_ok()?);
    assert_eq!(backup::verify_library_media(&restored)?, 3);
    assert_eq!(restored.store().host_resource_summary()?.active_claims, 0);
    assert_eq!(
        restored
            .store()
            .host_resource_summary()?
            .recovery_held_claims,
        0
    );
    Ok(())
}

#[test]
fn multi_cycle_fault_recovery_preserves_segments_playheads_schedules_and_accounting() -> TestResult
{
    let root = tempfile::tempdir()?;
    let lib_dir = root.path().join("library");
    // 2026-07-01 11:00:00Z = 1_782_903_600_000 ms
    let day1_before = 1_782_903_600_000_i64;
    // 2026-07-01 12:10:00Z (after 12:00-12:05 window)
    let day1_after = day1_before + 70 * 60 * 1_000;
    // 2026-07-02 12:01:00Z (60s into Day 2's 300s window)
    let day2_late = day1_before + 25 * 3_600 * 1_000 + 60 * 1_000;

    let (stale_token, reader_a, reader_b) = run_cycle_one_and_crash(&lib_dir, day1_before)?;
    let sched_rec_id = recover_cycle_one_and_run_cycle_two(
        &lib_dir,
        &stale_token,
        reader_a,
        reader_b,
        day1_after,
        day2_late,
    )?;
    run_cycle_three_pressure_contention_and_restore(root.path(), &lib_dir, &sched_rec_id, day2_late)
}

#[test]
fn parent_directory_sync_helper_handles_segment_publish_layout() -> TestResult {
    let root = tempfile::tempdir()?;
    let media = root.path().join("media");
    fs::create_dir(&media)?;
    sync_parent_dir(&media)?;
    let part = media.join("0123456789abcdef0123456789abcdef.part");
    let final_path = media.join("0123456789abcdef0123456789abcdef.media");
    {
        let mut f = fs::File::create(&part)?;
        f.write_all(b"sealed-bytes")?;
        f.sync_all()?;
    }
    fs::rename(&part, &final_path)?;
    sync_dir(&media)?;
    sync_parent_dir(&final_path)?;
    assert_eq!(fs::read(&final_path)?, b"sealed-bytes");
    Ok(())
}

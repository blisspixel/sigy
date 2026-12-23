use super::*;
use crate::{
    backup::{BackupFile, backup, restore, verify},
    library::Library,
    recognition::{
        LocalAsrOutcome, LocalAsrRequest, ReapedLocalAsr, RecognitionCoverage, RecognitionCue,
        RecognitionOutput,
    },
    sources::{HttpHop, HttpSource, NetworkScope},
    storage::{
        SCHEMA_VERSION, SCHEMA_VERSION as CURRENT_SCHEMA,
        dvr::{Publication, Retention, hex},
    },
};
use rusqlite::TransactionBehavior;
use sha2::{Digest, Sha256};

const CATALOG: &str = "catalog.sqlite3";
const MANIFEST: &str = "manifest.json";

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

#[test]
fn publication_log_commits_atomically_and_preserves_seq_across_reopen() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut library = Library::open(dir.path(), true)?;
    let catalog = dir.path().join(CATALOG);

    let initial = library.store().read_changes(None, 64, false)?;
    assert_eq!(initial.entries.len(), 0);
    assert!(!initial.truncated);
    assert_eq!(initial.next_cursor, format!("{}:0", initial.log_epoch));
    assert_eq!(initial.earliest_cursor, initial.next_cursor);

    // Rolled-back transaction writes zero publication_log rows and leaves next_seq untouched.
    {
        let tx = library
            .store_mut()
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let seq = append_in_tx(
            &tx,
            PublicationKind::Finding,
            "f-rolled-back",
            "1:1",
            "mon-1",
            PublicationOrigin::User,
            10_000,
        )?;
        assert_eq!(seq, 1);
        tx.rollback()?;
    }
    let after_rollback = library.store().read_changes(None, 64, false)?;
    assert_eq!(after_rollback.entries, Vec::new());
    assert_eq!(after_rollback.next_cursor, initial.next_cursor);

    // Committed transaction writes exactly one row, and seq persists across reopen.
    {
        let tx = library
            .store_mut()
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let seq = append_in_tx(
            &tx,
            PublicationKind::TranscriptCorrection,
            "pin-1",
            "2",
            "rec-1",
            PublicationOrigin::User,
            25_000,
        )?;
        assert_eq!(seq, 1);
        tx.commit()?;
    }
    drop(library);

    let mut reopened = Library::open(dir.path(), false)?;
    let page1 = reopened.store().read_changes(None, 64, false)?;
    assert_eq!(page1.entries.len(), 1);
    assert_eq!(page1.entries[0].seq, 1);
    assert_eq!(page1.entries[0].kind, PublicationKind::TranscriptCorrection);
    assert_eq!(page1.entries[0].entity_id, "pin-1");
    assert_eq!(page1.entries[0].revision, "2");
    assert_eq!(page1.entries[0].parent_id, "rec-1");
    assert_eq!(page1.entries[0].origin, PublicationOrigin::User);
    assert_eq!(page1.entries[0].committed_at_us, 25_000);
    assert_eq!(page1.log_epoch, initial.log_epoch);

    // Second entry continues from seq = 2; reading since cursor 1 returns only entry 2.
    {
        let tx = reopened
            .store_mut()
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let seq = append_in_tx(
            &tx,
            PublicationKind::Briefing,
            "brief-1",
            "1",
            "mon-1",
            PublicationOrigin::Monitor,
            30_000,
        )?;
        assert_eq!(seq, 2);
        tx.commit()?;
    }
    let page2 = reopened
        .store()
        .read_changes(Some(&page1.next_cursor), 64, false)?;
    assert_eq!(page2.entries.len(), 1);
    assert_eq!(page2.entries[0].seq, 2);
    assert_eq!(page2.entries[0].kind, PublicationKind::Briefing);
    assert!(!page2.truncated);

    // Update trigger forbids mutating existing publication rows.
    let err = reopened.store().connection.execute(
        "UPDATE publication_log SET entity_id = 'tampered' WHERE seq = 1",
        [],
    );
    assert!(err.is_err());

    // Confirm catalog reopens cleanly via Store::open audit.
    drop(reopened);
    drop(Store::open(&catalog)?);
    Ok(())
}

#[test]
fn retention_prunes_by_count_and_age_and_enforces_cursor_expired_or_truncated() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut library = Library::open(dir.path(), true)?;
    // Set small max_rows=3 and max_age_ms=10_000 (10s) to exercise pruning cleanly.
    library.store().connection.execute(
        "UPDATE publication_log_meta SET retention_max_rows = 3, retention_max_age_ms = 10000 WHERE id = 1",
        [],
    )?;

    let mut cursors = Vec::new();
    for idx in 1..=5_i64 {
        let tx = library
            .store_mut()
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        append_in_tx(
            &tx,
            PublicationKind::ClaimRevision,
            &format!("claim-{idx}"),
            "text:1",
            "",
            PublicationOrigin::User,
            idx * 1_000_000,
        )?;
        tx.commit()?;
        let page = library.store().read_changes(None, 64, false)?;
        cursors.push(page.next_cursor);
    }

    // Only seq 3, 4, 5 remain; seq 1..=2 were evicted.
    let retained = library.store().read_changes(None, 64, false)?;
    assert!(retained.truncated);
    assert_eq!(
        retained.entries.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![3, 4, 5]
    );
    assert_eq!(
        retained.earliest_cursor,
        format!("{}:2", retained.log_epoch)
    );

    // Cursor at exact boundary (seq 2) sees zero loss (`truncated == false`).
    let boundary = library
        .store()
        .read_changes(Some(&retained.earliest_cursor), 64, false)?;
    assert!(!boundary.truncated);
    assert_eq!(boundary.entries.len(), 3);

    // Expired cursor (seq 1) fails closed with CursorExpired when allow_truncated=false...
    assert!(matches!(
        library.store().read_changes(Some(&cursors[0]), 64, false),
        Err(Error::CursorExpired)
    ));
    // ...and returns earliest retained with truncated=true when allow_truncated=true.
    let truncated_resync = library.store().read_changes(Some(&cursors[0]), 64, true)?;
    assert!(truncated_resync.truncated);
    assert_eq!(truncated_resync.entries.len(), 3);

    // Age-based pruning: commit at t=20s (age cutoff = 20s - 10s = 10s) evicts 3s, 4s, 5s!
    {
        let tx = library
            .store_mut()
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        append_in_tx(
            &tx,
            PublicationKind::JobFailed,
            "job-6",
            "1",
            "pin-1",
            PublicationOrigin::System,
            20_000_000,
        )?;
        tx.commit()?;
    }
    let after_age = library.store().read_changes(None, 64, false)?;
    assert_eq!(
        after_age.entries.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![6]
    );
    assert!(after_age.truncated);
    Ok(())
}

#[test]
fn restore_rotates_log_epoch_and_old_cursors_fail_with_cursor_other_epoch() -> TestResult {
    let root = tempfile::tempdir()?;
    let primary_dir = root.path().join("primary");
    let backup_dir = root.path().join("backup");
    let restored_dir = root.path().join("restored");

    let mut primary = Library::open(&primary_dir, true)?;
    {
        let tx = primary
            .store_mut()
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        append_in_tx(
            &tx,
            PublicationKind::TaskPublication,
            "task-1",
            "2",
            "mon-1",
            PublicationOrigin::Task,
            1_000_000,
        )?;
        tx.commit()?;
    }
    let pre_restore = primary.store().read_changes(None, 64, false)?;
    backup(&primary, &backup_dir)?;
    drop(primary);

    restore(&backup_dir, &restored_dir)?;
    let restored = Library::open(&restored_dir, false)?;
    let post_restore = restored.store().read_changes(None, 64, false)?;
    assert_ne!(post_restore.log_epoch, pre_restore.log_epoch);
    assert_eq!(post_restore.entries.len(), 1);
    assert_eq!(post_restore.entries[0].entity_id, "task-1");

    // Passing pre-restore cursor fails with CursorOtherEpoch.
    assert!(matches!(
        restored
            .store()
            .read_changes(Some(&pre_restore.next_cursor), 64, false),
        Err(Error::CursorOtherEpoch)
    ));
    Ok(())
}

#[test]
fn v59_to_v60_migration_and_interrupted_rollback_work_cleanly() -> TestResult {
    let root = tempfile::tempdir()?;
    let primary_dir = root.path().join("primary");
    let lib = Library::open(&primary_dir, true)?;
    let catalog = primary_dir.join(CATALOG);
    drop(lib);

    {
        let conn = Connection::open(&catalog)?;
        revert_060_for_tests(&conn)?;
        let ver: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        assert_eq!(ver, 59);
        // Inject conflicting table so v59 -> v60 fails mid-migration and rolls back.
        conn.execute_batch("CREATE TABLE publication_log(conflict INTEGER);")?;
    }
    assert!(Library::open(&primary_dir, false).is_err());
    {
        let conn = Connection::open(&catalog)?;
        let ver: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        assert_eq!(ver, 59);
        conn.execute_batch("DROP TABLE publication_log;")?;
    }

    let upgraded = Library::open(&primary_dir, false)?;
    assert!(upgraded.store().integrity_ok()?);
    let ver: u32 =
        Connection::open(&catalog)?.pragma_query_value(None, "user_version", |r| r.get(0))?;
    assert_eq!(ver, SCHEMA_VERSION);

    // Restoring a v59 backup upgrades cleanly to v60 and rotates epoch.
    let backup_v59 = root.path().join("backup-v59");
    let mut manifest = backup(&upgraded, &backup_v59)?;
    drop(upgraded);
    {
        let bcat = backup_v59.join(CATALOG);
        let conn = Connection::open(&bcat)?;
        revert_060_for_tests(&conn)?;
    }
    manifest.schema_version = 59;
    let catalog_bytes = std::fs::read(backup_v59.join(CATALOG))?;
    manifest.catalog = BackupFile {
        bytes: u64::try_from(catalog_bytes.len())?,
        sha256: hex(&Sha256::digest(&catalog_bytes)),
    };
    std::fs::write(backup_v59.join(MANIFEST), serde_json::to_vec(&manifest)?)?;
    assert_eq!(verify(&backup_v59)?, manifest);

    let restored_dir = root.path().join("restored");
    restore(&backup_v59, &restored_dir)?;
    let restored = Library::open(&restored_dir, false)?;
    let restored_ver: u32 = Connection::open(restored_dir.join(CATALOG))?.pragma_query_value(
        None,
        "user_version",
        |r| r.get(0),
    )?;
    assert_eq!(restored_ver, CURRENT_SCHEMA);
    assert_eq!(
        restored.store().read_changes(None, 64, false)?.entries,
        Vec::new()
    );
    Ok(())
}

#[test]
fn late_correction_on_old_recording_and_zero_text_canary_are_preserved() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut lib = Library::open(dir.path(), true)?;
    let canary_secret = "CANARY_SECRET_TEXT_MUST_NEVER_ENTER_PUBLICATION_LOG";
    {
        let store = lib.store_mut();
        let executable = std::env::current_exe()?;
        store.configure_dvr(
            10_000,
            64 * 1024 * 1024,
            14,
            executable.to_str().ok_or(Error::StorageIntegrity)?,
        )?;
        store.register_source(
            "radio:old",
            &HttpSource::new(
                "Old Station",
                "https://example.com/old.mp3",
                NetworkScope::PublicInternet {},
            )?,
        )?;
        let job = store
            .admit_recording("rec-old", "radio:old", 60, 600, Retention::Kept, false)?
            .ok_or(Error::StorageIntegrity)?;
        store.publish_recording(
            &job.version,
            &Publication {
                bytes: 100,
                sha256: "b".repeat(64),
                format: "wav",
                decoded_microseconds: 1_000_000,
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
        store.admit_analysis("pin-old", "rec-old", false, 10)?;
        store.publish_analysis("pin-old", 1)?;
        let (_, work) = store.admit_local_asr(
            &LocalAsrRequest {
                id: "asr-old".into(),
                analysis_id: "pin-old".into(),
                analysis_revision: 1,
                profile: "synth-old".into(),
                profile_sha256: "b".repeat(64),
                parent_revision: 0,
            },
            20,
        )?;
        let work = work.ok_or(Error::StorageIntegrity)?;
        let chunk = work.input.chunks.first().ok_or(Error::StorageIntegrity)?;
        let asr_out = RecognitionOutput {
            profile_sha256: work.job.request.profile_sha256.clone(),
            manifest_sha256: work.job.manifest_sha256.clone(),
            coverages: vec![RecognitionCoverage {
                ordinal: chunk.ordinal,
                interval_ordinal: chunk.interval_ordinal,
                start_us: chunk.start_us,
                end_us: chunk.end_us,
                source_sha256: chunk.source_sha256.clone(),
                decoded_sha256: "c".repeat(64),
                sample_rate: 16_000,
                sample_count: 16_000,
            }],
            cues: vec![RecognitionCue {
                ordinal: 0,
                start_us: chunk.start_us,
                end_us: chunk.end_us,
                script: "old text".into(),
            }],
        };
        let proof = ReapedLocalAsr::synthetic_fixture(&work, LocalAsrOutcome::Succeeded(asr_out));
        store.finish_local_asr(&work, &proof, 21)?;
    }

    // Correct the old recording's transcript at a much later timestamp directly via Store.
    let rev = lib
        .store_mut()
        .correct_transcript("pin-old", 1, 0, canary_secret, 100_000)?;
    assert_eq!(rev, 2);

    let store_ref = lib.store();
    let page = store_ref.read_changes(None, 64, false)?;
    assert_eq!(page.entries.len(), 2);
    assert_eq!(page.entries[0].kind, PublicationKind::TranscriptRevision);
    assert_eq!(page.entries[0].entity_id, "pin-old");
    assert_eq!(page.entries[0].revision, "1");
    assert_eq!(page.entries[0].parent_id, "rec-old");
    assert_eq!(page.entries[1].kind, PublicationKind::TranscriptCorrection);
    assert_eq!(page.entries[1].entity_id, "pin-old");
    assert_eq!(page.entries[1].revision, "2");
    assert_eq!(page.entries[1].parent_id, "rec-old");
    assert_eq!(page.entries[1].committed_at_us, 100_000_000);

    // Zero transcript text or canary secret may appear in serialized publication_log JSON.
    let json = serde_json::to_string(&page)?;
    assert!(!json.contains(canary_secret));
    assert!(!json.contains("old text"));

    // Diagnostics ring remains completely separate and contains zero publication_log copies.
    assert!(!dir.path().join("diagnostics").exists());
    Ok(())
}

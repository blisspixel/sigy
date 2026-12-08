use std::path::Path;

use super::*;
use crate::{
    control::{AnalysisOperation, LanguageOperation, apply},
    languages::{LanguageLabel, LanguageRoute},
    sources::{HttpHop, HttpSource, NetworkScope},
    storage::dvr::{Publication, Retention},
};

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

fn setup(path: &Path) -> Result<Store> {
    let mut store = Store::open(path)?;
    let executable = std::env::current_exe()?;
    store.configure_dvr(
        10_000,
        64 * 1024 * 1024,
        14,
        executable.to_str().ok_or(Error::StorageIntegrity)?,
    )?;
    store.register_source(
        "radio:v1",
        &HttpSource::new(
            "Fixture",
            "https://example.com/audio",
            NetworkScope::PublicInternet {},
        )?,
    )?;
    let job = store
        .admit_recording("one", "radio:v1", 60, 600, Retention::Temporary, false)?
        .ok_or(Error::StorageIntegrity)?;
    store.publish_recording(
        &job.version,
        &Publication {
            bytes: 100,
            sha256: "a".repeat(64),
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
    store.admit_analysis("pin", "one", false, 10)?;
    store.publish_analysis("pin", 1)?;
    Ok(store)
}

fn fixture(id: &str) -> LanguageEvidence {
    LanguageEvidence {
        id: id.into(),
        revision: 1,
        analysis_id: "pin".into(),
        analysis_revision: 1,
        transcript: None,
        method: LanguageMethod {
            origin: "acoustic".into(),
            profile: "fixture-detector".into(),
            profile_sha256: "b".repeat(64),
            resolution: "block".into(),
            alias_map: "fixture-v1".into(),
        },
        outcome: "succeeded".into(),
        reason: None,
        spans: vec![LanguageSpan {
            ordinal: 0,
            interval_ordinal: 0,
            start_us: 0,
            end_us: 1_000_000,
            cue_ordinal: None,
            observation: "identified".into(),
            languages: vec![LanguageLabel {
                tag: "FR-ca".into(),
                provider_label: "fr_CA".into(),
            }],
            route: LanguageRoute {
                task: "translation_en".into(),
                capability: "unsupported".into(),
                profile: "fixture-translator".into(),
                profile_sha256: "c".repeat(64),
                basis: "declared".into(),
                basis_sha256: "d".repeat(64),
            },
        }],
    }
}

fn legacy_transcript(store: &Store) -> Result<()> {
    store.connection.execute_batch(
        "INSERT INTO transcripts(id, revision, analysis_id, analysis_revision, recording_id, media_sha256, role, profile, state, created_ms) SELECT id, 1, id, revision, recording_id, media_sha256, 'original', 'local-unmeasured', 'published', 11 FROM analysis_inputs WHERE id = 'pin' AND revision = 1;
         INSERT INTO transcript_cues VALUES ('pin', 1, 0, 0, 1000000, '', 'uncertain');
         INSERT INTO analysis_decisions VALUES ('pin', 1, 0, NULL, 11);"
    )?;
    Ok(())
}

#[test]
fn publication_is_normalized_immutable_and_idempotent() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("catalog.sqlite3");
    let mut store = setup(&path)?;
    let (outcome, evidence) = store.publish_language_evidence(fixture("lid"), 20)?;
    assert_eq!(outcome, LanguagePublication::Created);
    assert_eq!(evidence.spans[0].languages[0].tag, "fr-CA");
    assert_eq!(evidence.spans[0].languages[0].provider_label, "fr_CA");
    assert_eq!(evidence.spans[0].route.capability, "unsupported");
    assert_eq!(
        store.publish_language_evidence(fixture("lid"), 21)?.0,
        LanguagePublication::Unchanged
    );
    let mut changed = evidence.clone();
    changed.spans[0].languages[0].tag = "es".into();
    assert!(
        store
            .publish_language_evidence(changed.clone(), 22)
            .is_err()
    );
    changed.revision = 3;
    assert!(
        store
            .publish_language_evidence(changed.clone(), 22)
            .is_err()
    );
    changed.revision = 2;
    store.publish_language_evidence(changed, 22)?;
    assert_eq!(store.language_evidence("lid", 1)?, evidence);
    assert!(
        store
            .connection
            .execute("UPDATE language_evidence SET created_ms = 30", [])
            .is_err()
    );
    assert!(
        store
            .connection
            .execute("DELETE FROM language_evidence", [])
            .is_err()
    );
    drop(store);
    let reopened = Store::open(&path)?;
    assert_eq!(reopened.language_evidence("lid", 1)?, evidence);
    let (requests, reserved): (i64, i64) = reopened.connection.query_row(
        "SELECT (SELECT count(*) FROM requests), (SELECT sum(reserved_micros) FROM budgets)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!((requests, reserved), (0, 0));
    Ok(())
}

#[test]
fn blocks_mixed_unknown_non_speech_and_overlap_keep_their_meanings() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut store = setup(&root.path().join("catalog.sqlite3"))?;
    let mut evidence = fixture("lid");
    evidence.spans[0].end_us = 500_000;
    evidence.spans[0].observation = "mixed".into();
    let mut unknown = evidence.spans[0].clone();
    unknown.ordinal = 1;
    unknown.start_us = 250_000;
    unknown.end_us = 750_000;
    unknown.observation = "unknown".into();
    unknown.languages.clear();
    let mut silence = unknown.clone();
    silence.ordinal = 2;
    silence.start_us = 750_000;
    silence.end_us = 1_000_000;
    silence.observation = "non_speech".into();
    evidence.spans.extend([unknown, silence]);
    let (_, saved) = store.publish_language_evidence(evidence, 20)?;
    assert_eq!(saved.spans.len(), 3);
    assert_eq!(saved.spans[0].languages.len(), 1);
    assert_eq!(saved.spans[1].start_us, 250_000);
    assert_eq!(saved.spans[1].languages, []);
    Ok(())
}

#[test]
fn invalid_observations_ranges_and_source_hints_never_publish() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut store = setup(&root.path().join("catalog.sqlite3"))?;
    let mut cases = Vec::new();
    let mut invalid = fixture("lid");
    invalid.spans[0].languages[0].tag = "zh-Hans".into();
    cases.push(invalid);
    let mut invalid = fixture("lid");
    invalid.spans[0].end_us = 1_000_001;
    cases.push(invalid);
    let mut invalid = fixture("lid");
    invalid.spans[0].start_us = 1_000_000;
    invalid.spans[0].end_us = 2_000_000;
    cases.push(invalid);
    let mut invalid = fixture("lid");
    invalid.spans[0].interval_ordinal = 1;
    cases.push(invalid);
    let mut invalid = fixture("lid");
    invalid.outcome = "failed".into();
    invalid.reason = Some("detector-failed".into());
    cases.push(invalid);
    let mut invalid = fixture("lid");
    invalid.method.origin = "directory_hint".into();
    cases.push(invalid);
    let mut invalid = fixture("lid");
    invalid.method.resolution = "word".into();
    cases.push(invalid);
    let mut invalid = fixture("lid");
    invalid.spans[0].observation = "mixed".into();
    let label = invalid.spans[0].languages[0].clone();
    invalid.spans[0].languages.push(label);
    cases.push(invalid);
    for invalid in cases {
        assert!(store.publish_language_evidence(invalid, 20).is_err());
    }
    assert!(matches!(
        store.language_evidence("lid", 1),
        Err(Error::NotFound)
    ));
    Ok(())
}

#[test]
fn empty_legacy_transcripts_do_not_imply_unknown_or_text_detection() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut store = setup(&root.path().join("catalog.sqlite3"))?;
    legacy_transcript(&store)?;
    assert!(
        matches!(store.language_evidence_list("pin", 1, None)?, LanguagePage::List { records, .. } if records.is_empty())
    );
    let mut evidence = fixture("lid");
    evidence.transcript = Some(TranscriptReference {
        id: "pin".into(),
        revision: 1,
    });
    evidence.method.origin = "text".into();
    evidence.spans[0].cue_ordinal = Some(0);
    assert!(
        store
            .publish_language_evidence(evidence.clone(), 20)
            .is_err()
    );
    evidence.outcome = "not_attempted".into();
    evidence.reason = Some("no-recognizer-selected".into());
    evidence.spans.clear();
    store.publish_language_evidence(evidence, 21)?;
    Ok(())
}

#[test]
fn expired_audio_keeps_history_and_allows_an_unavailable_outcome() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("catalog.sqlite3");
    let mut store = setup(&path)?;
    let (_, first) = store.publish_language_evidence(fixture("lid"), 20)?;
    store.begin_delete("one", false)?;
    store.finish_delete("one")?;
    assert_eq!(store.language_evidence("lid", 1)?, first);
    assert_eq!(
        store.publish_language_evidence(fixture("lid"), 21)?.0,
        LanguagePublication::Unchanged
    );
    assert!(store.publish_language_evidence(fixture("new"), 21).is_err());
    let mut terminal = fixture("unavailable");
    terminal.outcome = "unavailable_input".into();
    terminal.reason = Some("retention-expired".into());
    terminal.spans.clear();
    store.publish_language_evidence(terminal.clone(), 21)?;
    drop(store);
    assert_eq!(
        Store::open(&path)?.language_evidence("unavailable", 1)?,
        terminal
    );
    Ok(())
}

#[test]
fn stale_pin_and_mismatched_transcript_are_refused() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut store = setup(&root.path().join("catalog.sqlite3"))?;
    legacy_transcript(&store)?;
    store.admit_analysis("another", "one", false, 12)?;
    store.publish_analysis("another", 1)?;
    let mut mismatch = fixture("lid");
    mismatch.analysis_id = "another".into();
    mismatch.transcript = Some(TranscriptReference {
        id: "pin".into(),
        revision: 1,
    });
    assert!(store.publish_language_evidence(mismatch, 20).is_err());
    store.connection.execute(
        "INSERT INTO analysis_inputs SELECT id, 2, recording_id, media_sha256, timeline_json, 'published', 30 FROM analysis_inputs WHERE id = 'pin' AND revision = 1", [])?;
    assert!(store.publish_language_evidence(fixture("lid"), 31).is_err());
    let mut terminal = fixture("lid");
    terminal.spans.clear();
    terminal.outcome = "interrupted".into();
    terminal.reason = Some("restart".into());
    assert!(store.publish_language_evidence(terminal, 31).is_err());
    Ok(())
}

#[test]
fn aborted_insert_rolls_back_without_consuming_a_revision() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut store = setup(&root.path().join("catalog.sqlite3"))?;
    store.connection.execute_batch("CREATE TRIGGER fail_language AFTER INSERT ON language_evidence BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;")?;
    assert!(store.publish_language_evidence(fixture("lid"), 20).is_err());
    assert!(matches!(
        store.language_evidence("lid", 1),
        Err(Error::NotFound)
    ));
    store
        .connection
        .execute_batch("DROP TRIGGER fail_language;")?;
    assert_eq!(
        store.publish_language_evidence(fixture("lid"), 21)?.0,
        LanguagePublication::Created
    );
    Ok(())
}

#[test]
fn inspection_pages_are_bounded_and_do_not_dispatch() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut store = setup(&root.path().join("catalog.sqlite3"))?;
    for index in 0..18 {
        store.publish_language_evidence(fixture(&format!("lid-{index:02}")), 20)?;
    }
    let LanguagePage::List {
        records,
        next_after,
    } = store.language_evidence_list("pin", 1, None)?
    else {
        return Err("wrong page".into());
    };
    assert_eq!(records.len(), 16);
    let LanguagePage::List {
        records,
        next_after: end,
    } = store.language_evidence_list("pin", 1, next_after.as_deref())?
    else {
        return Err("wrong page".into());
    };
    assert_eq!(records.len(), 2);
    assert!(end.is_none());
    let mut many = fixture("many");
    let span = many.spans[0].clone();
    many.spans = (0..18)
        .map(|ordinal| LanguageSpan {
            ordinal,
            ..span.clone()
        })
        .collect();
    store.publish_language_evidence(many, 21)?;
    let snapshot = apply(
        &mut store,
        AnalysisOperation::Languages {
            command: LanguageOperation::Show {
                id: "many".into(),
                revision: 1,
                after: None,
            },
        }
        .into(),
    )?;
    assert!(serde_json::to_vec(&snapshot)?.len() < 256 * 1024);
    let page = snapshot.analysis.ok_or("no analysis")?;
    assert!(page.transcript.is_none() && page.decision.is_none());
    assert!(
        matches!(page.languages, Some(LanguagePage::Evidence { spans, next_after: Some(15), .. }) if spans.len() == 16)
    );
    assert!(
        matches!(store.language_evidence_page("many", 1, Some(15))?, LanguagePage::Evidence { spans, next_after: None, .. } if spans.len() == 2)
    );
    Ok(())
}

#[test]
fn v23_upgrade_keeps_legacy_rows_and_rolls_back_schema_conflicts() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("catalog.sqlite3");
    let store = super::super::transcripts::migration_tests::setup_at_version(&path, 23)?;
    legacy_transcript(&store)?;
    store
        .connection
        .execute_batch("CREATE INDEX language_evidence_input ON transcripts(id);")?;
    drop(store);
    assert!(Store::open(&path).is_err());
    let connection = Connection::open(&path)?;
    let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(version, 23);
    let exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'language_evidence')",
        [],
        |row| row.get(0),
    )?;
    assert!(!exists);
    connection.execute_batch("DROP INDEX language_evidence_input;")?;
    drop(connection);
    let store = Store::open(&path)?;
    let transcript = store
        .local_transcript("pin", 1)?
        .ok_or("missing legacy transcript")?;
    assert_eq!(transcript.cues[0].script, "");
    assert_eq!(transcript.amount_micros, 0);
    assert!(
        matches!(store.language_evidence_list("pin", 1, None)?, LanguagePage::List { records, .. } if records.is_empty())
    );
    Ok(())
}

#[test]
fn evidence_capacity_and_revision_bounds_fail_closed() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut store = setup(&root.path().join("catalog.sqlite3"))?;
    for index in 0..256 {
        store.publish_language_evidence(fixture(&format!("lid-{index:03}")), 20)?;
    }
    assert!(
        store
            .publish_language_evidence(fixture("overflow"), 20)
            .is_err()
    );
    assert!(check_capacity(&store.connection, "lid-000", 64 * 1024 * 1024).is_err());
    let mut revision = fixture("lid-000");
    for number in 2..=64 {
        revision.revision = number;
        store.publish_language_evidence(revision.clone(), 21)?;
    }
    revision.revision = 65;
    assert!(store.publish_language_evidence(revision, 22).is_err());
    let mut oversized = fixture("lid-000");
    oversized.revision = 2;
    let span = oversized.spans[0].clone();
    oversized.spans = (0..1024)
        .map(|ordinal| LanguageSpan {
            ordinal,
            ..span.clone()
        })
        .collect();
    assert!(matches!(
        store.publish_language_evidence(oversized, 22),
        Err(Error::InvalidInput("language evidence byte limit"))
    ));
    store.audit_language_evidence()?;
    Ok(())
}

#[test]
fn a_malformed_stored_payload_is_refused_on_read_and_reopen() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("catalog.sqlite3");
    let mut store = setup(&path)?;
    let (_, mut evidence) = store.publish_language_evidence(fixture("lid"), 20)?;
    evidence.revision = 2;
    evidence.spans[0].languages[0].tag = "not_a_tag".into();
    insert_evidence(
        &store.connection,
        &evidence,
        &serde_json::to_string(&evidence)?,
        21,
    )?;
    assert!(matches!(
        store.language_evidence("lid", 2),
        Err(Error::StorageIntegrity)
    ));
    drop(store);
    assert!(matches!(Store::open(&path), Err(Error::CatalogIntegrity)));
    Ok(())
}

#[test]
fn language_evidence_retries_once_after_real_sqlite_busy_and_stores() -> TestResult {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    };

    let root = tempfile::tempdir()?;
    let path = root.path().join("catalog.sqlite3");
    let mut store = setup(&path)?;
    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (released_tx, released_rx) = mpsc::channel();
    let blocker_path = path.clone();
    let blocker = std::thread::spawn(move || -> std::result::Result<(), String> {
        let conn = Connection::open(&blocker_path).map_err(|error| error.to_string())?;
        conn.execute_batch("BEGIN IMMEDIATE;")
            .map_err(|error| error.to_string())?;
        locked_tx.send(()).map_err(|error| error.to_string())?;
        release_rx.recv().map_err(|error| error.to_string())?;
        conn.execute_batch("ROLLBACK;")
            .map_err(|error| error.to_string())?;
        released_tx.send(()).map_err(|error| error.to_string())?;
        Ok(())
    });
    locked_rx.recv()?;
    let saw_busy = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&saw_busy);
    store.connection.busy_handler(Some(move |_retries| {
        if !flag.swap(true, Ordering::SeqCst) {
            let _ = release_tx.send(());
            let _ = released_rx.recv();
        }
        false
    }))?;
    let (publication, saved) =
        store.publish_language_evidence_retrying(&fixture("busy-once"), 20, 3)?;
    store.connection.busy_handler(None::<fn(i32) -> bool>)?;
    blocker
        .join()
        .map_err(|_| "blocker thread panicked")?
        .map_err(|error| format!("blocker failed: {error}"))?;
    assert!(saw_busy.load(Ordering::SeqCst));
    assert_eq!(publication, LanguagePublication::Created);
    assert_eq!(saved.id, "busy-once");
    assert_eq!(store.language_evidence("busy-once", 1)?, saved);
    Ok(())
}

#[test]
fn language_evidence_retry_exhaustion_returns_sqlite_busy_without_discarding() -> TestResult {
    use std::sync::mpsc;

    let root = tempfile::tempdir()?;
    let path = root.path().join("catalog.sqlite3");
    let mut store = setup(&path)?;
    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let blocker_path = path.clone();
    let blocker = std::thread::spawn(move || -> std::result::Result<(), String> {
        let conn = Connection::open(&blocker_path).map_err(|error| error.to_string())?;
        conn.execute_batch("BEGIN IMMEDIATE;")
            .map_err(|error| error.to_string())?;
        locked_tx.send(()).map_err(|error| error.to_string())?;
        release_rx.recv().map_err(|error| error.to_string())?;
        conn.execute_batch("ROLLBACK;")
            .map_err(|error| error.to_string())?;
        Ok(())
    });
    locked_rx.recv()?;
    store.connection.busy_handler(Some(|_| false))?;
    let error = store
        .publish_language_evidence_retrying(&fixture("always-busy"), 20, 3)
        .err()
        .ok_or("expected SQLITE_BUSY failure")?;
    store.connection.busy_handler(None::<fn(i32) -> bool>)?;
    release_tx.send(())?;
    blocker
        .join()
        .map_err(|_| "blocker thread panicked")?
        .map_err(|err| format!("blocker failed: {err}"))?;
    assert!(is_retryable_sqlite(&error), "unexpected error: {error}");
    assert!(matches!(
        store.language_evidence("always-busy", 1),
        Err(Error::NotFound)
    ));
    Ok(())
}

fn setup_succeeded_asr_library(
    root: &Path,
    library_dir: &Path,
) -> Result<(crate::library::Library, crate::recognition::LocalAsrJob)> {
    let mut library = crate::library::Library::open(library_dir, true)?;
    crate::recordings::checked_directory(library_dir, true)?;
    let media_bytes = vec![0x5a_u8; 100];
    let media_sha = crate::recognition::sha256_hex(&media_bytes);
    let executable = std::env::current_exe()?;
    let store = library.store_mut();
    store.configure_dvr(
        10_000,
        64 * 1024 * 1024,
        14,
        executable.to_str().ok_or(Error::StorageIntegrity)?,
    )?;
    store.register_source(
        "radio:v1",
        &HttpSource::new(
            "Fixture",
            "https://example.com/audio",
            NetworkScope::PublicInternet {},
        )?,
    )?;
    let recording = store
        .admit_recording("one", "radio:v1", 60, 600, Retention::Temporary, false)?
        .ok_or(Error::StorageIntegrity)?;
    store.publish_recording(
        &recording.version,
        &Publication {
            bytes: 100,
            sha256: media_sha,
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
    let key = store
        .recording("one")?
        .intervals
        .first()
        .ok_or(Error::StorageIntegrity)?
        .object_key
        .clone();
    std::fs::write(
        crate::recordings::media_path(library_dir, &key)?,
        &media_bytes,
    )?;
    store.admit_analysis("pin", "one", false, 10)?;
    store.publish_analysis("pin", 1)?;
    let job = finish_fixture_asr(store, root)?;
    Ok((library, job))
}

fn finish_fixture_asr(store: &mut Store, root: &Path) -> Result<crate::recognition::LocalAsrJob> {
    let mut profile = crate::recognition::RecognitionProfile {
        id: "fixture-asr".into(),
        engine: crate::recognition::WHISPER_CPP_CLI.into(),
        runtime_dir: root.display().to_string(),
        executable: "whisper".into(),
        runtime_sha256: "1".repeat(64),
        runtime_files: 1,
        runtime_bytes: 100,
        model_path: root.join("model.bin").display().to_string(),
        model_sha256: "2".repeat(64),
        model_bytes: 100,
        vad_path: root.join("vad.bin").display().to_string(),
        vad_sha256: "3".repeat(64),
        vad_bytes: 100,
        threads: 1,
        memory_bytes: crate::recognition::MIN_WORKER_MEMORY,
        deadline_ms: 10_000,
        profile_sha256: String::new(),
    };
    profile.profile_sha256 = profile.identity()?;
    store.add_recognition_profile(&profile, 15)?;
    let req = crate::recognition::LocalAsrRequest {
        id: "asr-fail-test".into(),
        analysis_id: "pin".into(),
        analysis_revision: 1,
        profile: profile.id.clone(),
        profile_sha256: profile.profile_sha256.clone(),
        parent_revision: 0,
    };
    store.enqueue_local_asr(&req, 16)?;
    let work = store
        .claim_local_asr("asr-fail-test", "owner", 17)?
        .ok_or(Error::StorageIntegrity)?;
    let chunk = work
        .input
        .chunks
        .first()
        .ok_or(Error::StorageIntegrity)?
        .clone();
    let output = crate::recognition::RecognitionOutput {
        profile_sha256: work.job.request.profile_sha256.clone(),
        manifest_sha256: work.job.manifest_sha256.clone(),
        coverages: vec![crate::recognition::RecognitionCoverage {
            ordinal: 0,
            interval_ordinal: chunk.interval_ordinal,
            start_us: chunk.start_us,
            end_us: chunk.end_us,
            source_sha256: chunk.source_sha256.clone(),
            decoded_sha256: "c".repeat(64),
            sample_rate: 16_000,
            sample_count: 16_000,
        }],
        cues: vec![crate::recognition::RecognitionCue {
            ordinal: 0,
            start_us: chunk.start_us,
            end_us: chunk.end_us,
            script: "hello".into(),
        }],
    };
    let reaped = crate::recognition::ReapedLocalAsr::synthetic_fixture(
        &work,
        crate::recognition::LocalAsrOutcome::Succeeded(output),
    );
    store.finish_local_asr(&work, &reaped, 18)
}

#[test]
fn recognition_evidence_failures_are_immutable_audited_and_restored() -> TestResult {
    let root = tempfile::tempdir()?;
    let library_dir = root.path().join("lib");
    let (mut library, job) = setup_succeeded_asr_library(root.path(), &library_dir)?;
    let store = library.store_mut();
    store.record_recognition_evidence_failure(&job, "evidence-write-capacity", 18)?;
    store.record_recognition_evidence_failure(&job, "evidence-write-capacity", 19)?;
    assert!(
        store
            .record_recognition_evidence_failure(&job, "evidence-write-busy", 19)
            .is_err()
    );
    assert!(
        store
            .connection
            .execute(
                "UPDATE recognition_evidence_failures SET reason = 'other' WHERE job_id = 'asr-fail-test'",
                []
            )
            .is_err()
    );
    assert!(
        store
            .connection
            .execute(
                "DELETE FROM recognition_evidence_failures WHERE job_id = 'asr-fail-test'",
                []
            )
            .is_err()
    );
    store.audit_recognition_evidence_failures()?;
    let missing = store.missing_recognition_evidence()?;
    assert_eq!(missing.count, 1);
    assert_eq!(
        missing.latest.as_ref().map(|item| item.reason.as_str()),
        Some("evidence-write-capacity")
    );
    let backup_dir = root.path().join("backup");
    crate::backup::backup(&library, &backup_dir)?;
    crate::backup::verify(&backup_dir)?;
    let restored_dir = root.path().join("restored");
    crate::backup::restore(&backup_dir, &restored_dir)?;
    let restored = Store::open(&restored_dir.join("catalog.sqlite3"))?;
    assert_eq!(restored.missing_recognition_evidence()?.count, 1);
    Ok(())
}

#[test]
fn v54_catalog_migrates_to_v55_preserving_evidence_and_rolling_back_conflicts() -> TestResult {
    let root = tempfile::tempdir()?;
    let library_dir = root.path().join("lib");
    let (mut library, job) = setup_succeeded_asr_library(root.path(), &library_dir)?;
    let catalog = library_dir.join("catalog.sqlite3");
    let saved = library
        .store_mut()
        .publish_language_evidence(fixture("legacy-v54"), 20)?
        .1;
    super::revert_055_for_tests(&library.store().connection)?;
    library
        .store()
        .connection
        .execute_batch("CREATE TABLE recognition_evidence_failures(conflict INTEGER);")?;
    library
        .store()
        .connection
        .pragma_update(None, "user_version", 54)?;
    drop(library);

    assert!(Store::open(&catalog).is_err());
    let connection = rusqlite::Connection::open(&catalog)?;
    let version: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(version, 54);
    connection.execute_batch("DROP TABLE recognition_evidence_failures;")?;
    drop(connection);

    let mut reopened = Store::open(&catalog)?;
    let migrated_version: u32 =
        reopened
            .connection
            .pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(migrated_version, crate::storage::SCHEMA_VERSION);
    assert_eq!(reopened.language_evidence("legacy-v54", 1)?, saved);
    reopened.record_recognition_evidence_failure(&job, "evidence-write-busy", 25)?;
    assert_eq!(reopened.missing_recognition_evidence()?.count, 1);
    Ok(())
}

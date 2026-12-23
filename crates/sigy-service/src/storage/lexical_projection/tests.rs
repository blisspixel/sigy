//! Verification for versioned multilingual lexical projections and `QueryWork` fallback (AR-01..AR-02).

use std::time::{Duration, Instant};

use super::*;
use crate::{
    archive::{ArchiveFields, ArchiveQuery, ArchiveRevisions},
    recognition::{
        LocalAsrOutcome, LocalAsrRequest, ReapedLocalAsr, RecognitionCoverage, RecognitionCue,
        RecognitionOutput,
    },
    sources::{HttpHop, HttpSource, NetworkScope},
    storage::{
        dvr::{Publication, Retention},
        query_work::Limits,
    },
    translation::{
        TranslatedCue, TranslationOutcome, TranslationProfile, TranslationRequest,
        TranslationResult,
    },
};

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

fn setup_store(path: &std::path::Path) -> Result<Store> {
    let mut store = Store::open(path)?;
    let exe = std::env::current_exe()?
        .to_str()
        .ok_or(Error::InvalidInput("test executable"))?
        .to_owned();
    store.configure_dvr(1 << 30, 64 * 1024 * 1024, 14, &exe)?;
    store.register_source(
        "radio:v1",
        &HttpSource::new(
            "Radio",
            "https://example.com/audio",
            NetworkScope::PublicInternet {},
        )?,
    )?;
    let mut profile = TranslationProfile {
        id: "mt".into(),
        engine: crate::translation::LLAMA_CPP_COMPLETION.into(),
        template: crate::translation::HY_MT2_PLAIN.into(),
        runtime_dir: std::env::temp_dir().join("rt").display().to_string(),
        executable: "llama-completion".into(),
        runtime_sha256: "4".repeat(64),
        runtime_files: 3,
        runtime_bytes: 300,
        model_path: std::env::temp_dir().join("m.gguf").display().to_string(),
        model_sha256: "5".repeat(64),
        model_bytes: 1_000,
        languages: "ar,es,fr,hi,zh".into(),
        targets: "en".into(),
        threads: 2,
        memory_bytes: 1 << 30,
        cue_deadline_ms: 60_000,
        profile_sha256: String::new(),
    };
    profile.profile_sha256 = profile.identity()?;
    store.add_translation_profile(&profile, 5)?;
    Ok(store)
}

fn publish_pin(store: &mut Store, id: &str) -> Result<()> {
    let job = store
        .admit_recording(id, "radio:v1", 60, 600, Retention::Temporary, false)?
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
    store.admit_analysis(id, id, false, 10)?;
    store.publish_analysis(id, 1)?;
    Ok(())
}

fn recognize(store: &mut Store, pin: &str, scripts: &[&str]) -> Result<()> {
    let request = LocalAsrRequest {
        id: format!("asr-{pin}"),
        analysis_id: pin.into(),
        analysis_revision: 1,
        profile: "synthetic-storage-fixture-v1".into(),
        profile_sha256: "b".repeat(64),
        parent_revision: 0,
    };
    let work = store
        .admit_local_asr(&request, 20)?
        .1
        .ok_or(Error::StorageIntegrity)?;
    let coverages = work
        .input
        .chunks
        .iter()
        .map(|chunk| RecognitionCoverage {
            ordinal: chunk.ordinal,
            interval_ordinal: chunk.interval_ordinal,
            start_us: chunk.start_us,
            end_us: chunk.end_us,
            source_sha256: chunk.source_sha256.clone(),
            decoded_sha256: "c".repeat(64),
            sample_rate: 16_000,
            sample_count: (chunk.end_us - chunk.start_us) * 16_000 / 1_000_000,
        })
        .collect();
    let chunk = work.input.chunks.first().ok_or(Error::StorageIntegrity)?;
    let count = u64::try_from(scripts.len()).map_err(|_| Error::StorageIntegrity)?;
    let span = (chunk.end_us - chunk.start_us) / count;
    let cues = scripts
        .iter()
        .zip(0u32..)
        .map(|(script, ordinal)| RecognitionCue {
            ordinal,
            start_us: chunk.start_us + u64::from(ordinal) * span,
            end_us: chunk.start_us + (u64::from(ordinal) + 1) * span,
            script: (*script).into(),
        })
        .collect();
    let output = RecognitionOutput {
        profile_sha256: work.job.request.profile_sha256.clone(),
        manifest_sha256: work.job.manifest_sha256.clone(),
        coverages,
        cues,
    };
    store.finish_local_asr(
        &work,
        &ReapedLocalAsr::synthetic_fixture(&work, LocalAsrOutcome::Succeeded(output)),
        21,
    )?;
    Ok(())
}

fn translate(
    store: &mut Store,
    job: &str,
    pin: &str,
    revision: i64,
    english: &[&str],
) -> Result<()> {
    let mut profile = TranslationProfile {
        id: "mt".into(),
        engine: crate::translation::LLAMA_CPP_COMPLETION.into(),
        template: crate::translation::HY_MT2_PLAIN.into(),
        runtime_dir: std::env::temp_dir().join("rt").display().to_string(),
        executable: "llama-completion".into(),
        runtime_sha256: "4".repeat(64),
        runtime_files: 3,
        runtime_bytes: 300,
        model_path: std::env::temp_dir().join("m.gguf").display().to_string(),
        model_sha256: "5".repeat(64),
        model_bytes: 1_000,
        languages: "ar,es,fr,hi,zh".into(),
        targets: "en".into(),
        threads: 2,
        memory_bytes: 1 << 30,
        cue_deadline_ms: 60_000,
        profile_sha256: String::new(),
    };
    profile.profile_sha256 = profile.identity()?;
    let request = TranslationRequest {
        id: job.into(),
        transcript_id: pin.into(),
        transcript_revision: revision,
        profile: profile.id,
        profile_sha256: profile.profile_sha256,
        target: "en".into(),
    };
    let (admitted, work) = store.admit_translation(&request, 30)?;
    let work = work.ok_or(Error::StorageIntegrity)?;
    let cues = english
        .iter()
        .zip(0u32..)
        .map(|(text, ordinal)| TranslatedCue {
            ordinal,
            state: "translated".into(),
            english: Some((*text).into()),
            reason: None,
        })
        .collect();
    store.finish_translation(
        &work,
        &TranslationOutcome::synthetic_fixture(&admitted, TranslationResult::Succeeded(cues)),
        31,
    )?;
    Ok(())
}

fn search_query(term: &str) -> ArchiveQuery {
    ArchiveQuery {
        term: term.into(),
        fields: ArchiveFields::Both,
        source: None,
        language: None,
        target: None,
        revisions: ArchiveRevisions::All,
        from_ms: None,
        to_ms: None,
        limit: Some(64),
        scan_rows: Some(1_000),
        deadline_ms: Some(2_000),
        after: None,
    }
}

#[test]
fn multilingual_trigram_extraction_preserves_case_and_scripts() {
    assert_eq!(extract_trigrams(""), Vec::<String>::new());
    assert_eq!(extract_trigrams("ok"), Vec::<String>::new());
    assert_eq!(extract_trigrams("\u{6771}\u{4eac}"), Vec::<String>::new());
    assert_eq!(
        extract_trigrams("CAF\u{00c9}"),
        extract_trigrams("caf\u{00e9}")
    );
    assert_ne!(
        extract_trigrams(
            "\u{0623}\u{062e}\u{0628}\u{0627}\u{0631} \u{0627}\u{0644}\u{0642}\u{0627}\u{0647}\u{0631}\u{0629}"
        ),
        Vec::<String>::new()
    );
    assert_ne!(
        extract_trigrams(
            "\u{0928}\u{092e}\u{0938}\u{094d}\u{0924}\u{0947} \u{0926}\u{0941}\u{0928}\u{093f}\u{092f}\u{093e}"
        ),
        Vec::<String>::new()
    );
    assert_ne!(
        extract_trigrams("\u{6771}\u{4eac}\u{65b0}\u{805e}\u{5831}\u{9053}"),
        Vec::<String>::new()
    );
}

#[test]
fn resumable_backfill_incremental_sync_and_fallback_work_identically() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut store = setup_store(&dir.path().join("catalog.sqlite3"))?;
    for (id, script) in [
        ("rec-1", "Caf\u{00e9} et r\u{00e9}sum\u{00e9} parisien"),
        (
            "rec-2",
            "\u{0623}\u{062e}\u{0628}\u{0627}\u{0631} \u{0627}\u{0644}\u{0642}\u{0627}\u{0647}\u{0631}\u{0629} \u{0928}\u{092e}\u{0938}\u{094d}\u{0924}\u{0947}",
        ),
        (
            "rec-3",
            "\u{6771}\u{4eac}\u{65b0}\u{805e}\u{5831}\u{9053} ok",
        ),
    ] {
        publish_pin(&mut store, id)?;
        recognize(&mut store, id, &[script])?;
    }
    translate(&mut store, "tr-1", "rec-1", 1, &["Parisian coffee house"])?;

    let initial = store.projection_status()?;
    assert!(!initial.backfill_complete);
    assert_eq!(initial.generation, 1);

    // Partial backfill step of 1 doc keeps backfill incomplete and candidate filter transparent (None).
    let step1 = store.sync_lexical_projection(1, 100)?;
    assert!(!step1.backfill_complete);
    assert_eq!(step1.indexed_docs, 1);
    assert!(
        candidate_docs_for_query(
            &store.connection,
            &search_query("parisien").validate()?,
            None
        )?
        .is_none()
    );

    // Finish remaining backfill in two steps.
    let step2 = store.sync_lexical_projection(1, 101)?;
    assert!(!step2.backfill_complete);
    assert_eq!(step2.indexed_docs, 2);
    let step3 = store.sync_lexical_projection(10, 102)?;
    assert!(step3.backfill_complete);
    assert_eq!(step3.lag_entries, 0);
    assert_eq!(step3.indexed_docs, 3);

    // Caught-up queries narrow candidates accurately across scripts and case folding.
    let fr = candidate_docs_for_query(
        &store.connection,
        &search_query("CAF\u{00c9}").validate()?,
        None,
    )?
    .ok_or("expected indexed candidate list")?;
    assert_eq!(fr, vec![("rec-1".into(), 1)]);
    let ar = candidate_docs_for_query(
        &store.connection,
        &search_query("\u{0623}\u{062e}\u{0628}\u{0627}\u{0631}").validate()?,
        None,
    )?
    .ok_or("expected arabic candidates")?;
    assert_eq!(ar, vec![("rec-2".into(), 1)]);
    let cjk = candidate_docs_for_query(
        &store.connection,
        &search_query("\u{6771}\u{4eac}\u{65b0}").validate()?,
        None,
    )?
    .ok_or("expected CJK candidates")?;
    assert_eq!(cjk, vec![("rec-3".into(), 1)]);
    let none_hits = candidate_docs_for_query(
        &store.connection,
        &search_query("nonexistent").validate()?,
        None,
    )?
    .ok_or("expected empty indexed candidate list")?;
    assert_eq!(none_hits, Vec::<(String, i64)>::new());

    // Short (<3 chars) queries still transparently return None so exact canonical scan handles them.
    let short_ask = search_query("ok").validate()?;
    assert!(candidate_docs_for_query(&store.connection, &short_ask, None)?.is_none());
    let short_page = store.archive_search(short_ask)?;
    assert_eq!(short_page.hits.len(), 1);
    assert_eq!(short_page.hits[0].transcript_id, "rec-3");

    // A new transcript correction creates lag: un-synced archive search falls back transparently and finds it.
    assert_incremental_correction_and_translation_catchup(&mut store)
}

fn assert_incremental_correction_and_translation_catchup(store: &mut Store) -> TestResult {
    let rev2 = store.correct_transcript("rec-1", 1, 0, "Nouvelle brasserie lyonnaise", 40)?;
    assert_eq!(rev2, 2);
    translate(store, "tr-2", "rec-1", 2, &["Lyon bistro update"])?;

    let lagged = store.projection_status()?;
    assert!(lagged.lag_entries >= 2);
    assert!(
        candidate_docs_for_query(
            &store.connection,
            &search_query("brasserie").validate()?,
            None
        )?
        .is_none()
    );
    let fallback_page = store.archive_search(search_query("brasserie"))?;
    assert_eq!(fallback_page.hits.len(), 1);
    assert_eq!(fallback_page.hits[0].transcript_revision, 2);

    // Incremental catch-up picks up both transcript_correction and colon-prefixed translation_revision.
    let caught_up = store.sync_lexical_projection(16, 200)?;
    assert_eq!(caught_up.lag_entries, 0);
    assert_eq!(caught_up.indexed_docs, 4);
    let corr_candidates = candidate_docs_for_query(
        &store.connection,
        &search_query("brasserie").validate()?,
        None,
    )?
    .ok_or("expected caught-up correction candidates")?;
    assert_eq!(corr_candidates, vec![("rec-1".into(), 2)]);
    let translated_candidates =
        candidate_docs_for_query(&store.connection, &search_query("bistro").validate()?, None)?
            .ok_or("expected translation candidates")?;
    assert_eq!(translated_candidates, vec![("rec-1".into(), 2)]);

    let indexed_page = store.archive_search(search_query("brasserie"))?;
    assert_eq!(indexed_page.hits, fallback_page.hits);

    Ok(())
}

#[test]
fn invalidation_rotates_generation_and_query_work_bounds_cleanup_cleanly() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut store = setup_store(&dir.path().join("catalog.sqlite3"))?;
    publish_pin(&mut store, "rec-1")?;
    recognize(&mut store, "rec-1", &["alpha beta gamma delta"])?;
    let gen1 = store.sync_lexical_projection(10, 100)?;
    assert_eq!(gen1.generation, 1);
    assert!(gen1.backfill_complete);

    // Simulated restore invalidates the old generation and bumps cleanly to generation 2.
    store.invalidate_lexical_projection_on_restore(200)?;
    let reset = store.projection_status()?;
    assert_eq!(reset.generation, 2);
    assert!(!reset.backfill_complete);
    assert_eq!(reset.indexed_docs, 0);
    let rebuilt = store.sync_lexical_projection(10, 201)?;
    assert_eq!(rebuilt.generation, 2);
    assert!(rebuilt.backfill_complete);
    assert_eq!(rebuilt.indexed_docs, 1);
    store.audit_lexical_projection()?;

    // Cooperatively exhausting VM op budget returns an explicit interruption error AND
    // leaves the connection progress hook cleanly disarmed for subsequent searches.
    store.connection.checkpoint_for_test(1)?;
    let tight = Limits {
        wall: Duration::from_secs(10),
        vm_ops: 20,
        lock_wait: Duration::from_millis(5),
    };
    let ask = search_query("beta").validate()?;
    let interrupted = store.archive_search_with_limits(
        ask.clone(),
        Instant::now() + Duration::from_secs(10),
        tight,
    );
    assert!(matches!(
        interrupted,
        Err(Error::Analysis("query-work-exhausted"))
    ));
    store.connection.checkpoint_for_test(1_000)?;

    let recovered = store.archive_search(ask)?;
    assert_eq!(recovered.hits.len(), 1);
    assert_eq!(recovered.hits[0].transcript_id, "rec-1");
    Ok(())
}

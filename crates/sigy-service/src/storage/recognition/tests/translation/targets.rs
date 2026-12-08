//! Wave 7 (S-05) target-aware translation migration, non-staleness, restore, and refusal suite.

use super::*;
use crate::{
    archive::{ArchiveQuery, ArchiveRevisions},
    claim::{ClaimBasisReason, ClaimEvidenceKind, ClaimStatus},
    control::{AnalysisOperation, Operation, RecognitionView, apply_library},
    library::Library,
    monitor::{FindingCite, FindingOriginal, MonitorSpec, MonitorTerm, pipeline},
    storage::claims::{EvidenceRequest, StatusRequest},
    translation::{
        DEFAULT_TARGET, HY_MT2_DIRECTED, LLAMA_CPP_COMPLETION, TranslationOutcome,
        TranslationProfile, TranslationRequest, TranslationResult, canonical_target,
        canonical_targets, target_valid, targets_valid,
    },
};

fn directed_profile(id: &str, targets: &str) -> Result<TranslationProfile> {
    let root = std::env::temp_dir();
    let mut profile = TranslationProfile {
        id: id.into(),
        engine: LLAMA_CPP_COMPLETION.into(),
        template: HY_MT2_DIRECTED.into(),
        runtime_dir: root.join("runtime").display().to_string(),
        executable: "llama-completion.exe".into(),
        runtime_sha256: "4".repeat(64),
        runtime_files: 3,
        runtime_bytes: 300,
        model_path: root.join("model.gguf").display().to_string(),
        model_sha256: "5".repeat(64),
        model_bytes: 1000,
        languages: "ar,en,es,fr".into(),
        targets: canonical_targets(targets)?,
        threads: 2,
        memory_bytes: 1 << 30,
        cue_deadline_ms: 60_000,
        profile_sha256: String::new(),
    };
    profile.profile_sha256 = profile.identity()?;
    Ok(profile)
}

fn publish_for_target(
    store: &mut Store,
    job_id: &str,
    profile: &TranslationProfile,
    target: &str,
    text: &str,
    now: i64,
) -> Result<()> {
    let req = TranslationRequest {
        id: job_id.into(),
        transcript_id: "pin".into(),
        transcript_revision: 1,
        profile: profile.id.clone(),
        profile_sha256: profile.profile_sha256.clone(),
        target: target.into(),
    };
    let (job, work) = store.admit_translation(&req, now)?;
    let work = work.ok_or(Error::StorageIntegrity)?;
    let outcome = TranslationOutcome::synthetic_fixture(
        &job,
        TranslationResult::Succeeded(vec![translated(0, text)]),
    );
    let finished = store.finish_translation(&work, &outcome, now + 1)?;
    if finished.state != "succeeded" {
        return Err(Error::StorageIntegrity);
    }
    Ok(())
}

fn monitor_for_target(
    profile: Option<&str>,
    target: Option<&str>,
    terms: Vec<MonitorTerm>,
) -> MonitorSpec {
    MonitorSpec {
        name: "Target desk".into(),
        goal: "Follow target-aware translation coverage.".into(),
        terms,
        sources: vec!["radio:v1".into()],
        candidate_sources: Vec::new(),
        schedules: Vec::new(),
        daily_audio_seconds: 3600,
        total_audio_seconds: 7200,
        recognition_profile: None,
        translation_profile: profile.map(str::to_owned),
        translation_target: target.map(str::to_owned),
        capture: None,
    }
}

fn window_of(store: &Store) -> Result<(i64, i64)> {
    let start: i64 = store.connection.query_row(
        "SELECT starts_ms FROM capture_jobs WHERE id = 'one'",
        [],
        |row| row.get(0),
    )?;
    Ok((start.saturating_sub(1).max(0), start + 60_000))
}

fn seed_en_citations(store: &mut Store) -> Result<(i64, i64)> {
    let cite = FindingCite {
        transcript_id: "pin".into(),
        transcript_revision: 1,
        translation_revision: 1,
        cue_ordinal: 0,
        original: FindingOriginal::Retained,
    };
    store.publish_finding("mon-en", "f-en", &cite, 35)?;
    let (from_ms, to_ms) = window_of(store)?;
    store.publish_briefing("mon-en", "b-en", from_ms, to_ms, 36)?;
    store.create_claim("claim-en", "World fair", 37)?;
    store.add_sighting("claim-en", "s-en", "mon-en", "f-en", 38)?;
    store.add_evidence(
        EvidenceRequest {
            claim: "claim-en",
            evidence: "e-en",
            sighting: "s-en",
            kind: ClaimEvidenceKind::Supports,
            note: "en citation",
            relation: None,
        },
        39,
    )?;
    store.set_claim_status(
        StatusRequest {
            claim: "claim-en",
            expected_revision: 0,
            status: ClaimStatus::Corroborated,
            evidence: "e-en",
        },
        40,
    )?;
    Ok((from_ms, to_ms))
}

fn seed_backup_library(root: &Path) -> Result<(Library, TranslationProfile, TranslationProfile)> {
    let mut library = Library::open(root, true)?;
    let executable = std::env::current_exe()?
        .to_str()
        .ok_or(Error::InvalidInput("test executable"))?
        .to_owned();
    library
        .store_mut()
        .configure_dvr(10_000, 64 * 1024 * 1024, 14, &executable)?;
    library.store_mut().register_source(
        "radio:v1",
        &crate::sources::HttpSource::new(
            "Radio One",
            "https://example.com/audio",
            crate::sources::NetworkScope::PublicInternet {},
        )?,
    )?;
    let bytes = b"retained-bytes-for-s05-target-backup-restore";
    let sha = crate::recognition::sha256_hex(bytes);
    let job = library
        .store_mut()
        .admit_recording(
            "one",
            "radio:v1",
            60,
            600,
            crate::storage::dvr::Retention::Kept,
            false,
        )?
        .ok_or(Error::StorageIntegrity)?;
    library.store_mut().publish_recording(
        &job.version,
        &crate::storage::dvr::Publication {
            bytes: u64::try_from(bytes.len()).map_err(|_| Error::StorageIntegrity)?,
            sha256: sha,
            format: "wav",
            decoded_microseconds: 1_000_000,
            end_reason: "end_of_body",
            http_route: vec![crate::sources::HttpHop {
                origin: "https://example.com".into(),
                peer: std::net::SocketAddr::from(([8, 8, 8, 8], 443)),
                status: 200,
            }],
            observations: Vec::new(),
            segments_sealed: false,
            gap: None,
        },
    )?;
    crate::recordings::checked_directory(library.directory(), true)?;
    let rec = library.store().recording("one")?;
    for key in std::iter::once(&rec.object_key)
        .chain(rec.intervals.iter().map(|interval| &interval.object_key))
    {
        let media_path = crate::recordings::media_path(library.directory(), key)?;
        std::fs::write(&media_path, bytes)?;
    }
    library
        .store_mut()
        .admit_analysis("pin", "one", false, 10)?;
    library.store_mut().publish_analysis("pin", 1)?;
    let work = admit(library.store_mut(), "asr", 0)?;
    library
        .store_mut()
        .finish_local_asr(&work, &proof(&work, "Una feria mundial"), 21)?;

    let en_profile = profile()?;
    let directed = directed_profile("mt-dir", "en,fr-CA")?;
    library
        .store_mut()
        .add_translation_profile(&en_profile, 22)?;
    library.store_mut().add_translation_profile(&directed, 23)?;
    let en_monitor = monitor_for_target(
        Some("mt"),
        None,
        vec![MonitorTerm {
            language: "en".into(),
            text: "fair".into(),
        }],
    );
    let fr_monitor = monitor_for_target(
        Some("mt-dir"),
        Some("fr-CA"),
        vec![MonitorTerm {
            language: "fr".into(),
            text: "Québec".into(),
        }],
    );
    library
        .store_mut()
        .create_monitor("mon-en", &en_monitor, 25)?;
    library
        .store_mut()
        .create_monitor("mon-fr", &fr_monitor, 26)?;
    Ok((library, en_profile, directed))
}

#[test]
fn canonical_targets_and_profile_identity_preserve_v1_and_reject_invalid() -> TestResult {
    assert_eq!(canonical_target("FR-ca")?, "fr-CA");
    assert_eq!(canonical_target("zh-hant")?, "zh-Hant");
    assert_eq!(canonical_target("tlh-latn")?, "tlh-Latn");
    assert_eq!(canonical_target("nv")?, "nv");
    assert_eq!(canonical_target("iw")?, "iw");
    assert!(target_valid("en"));
    assert!(target_valid("fr-CA"));
    assert!(!target_valid("FR-ca"));
    for invalid in [
        "",
        "a",
        "und",
        "mul",
        "zxx",
        "fr_CA",
        "fr\n",
        &"a".repeat(36),
    ] {
        assert!(canonical_target(invalid).is_err(), "{invalid:?}");
    }
    assert_eq!(
        canonical_targets("fr-ca, EN, zh-hant, en")?,
        "en,fr-CA,zh-Hant"
    );
    assert!(targets_valid("en,fr-CA"));
    assert!(!targets_valid("fr-CA,en"));
    assert!(!targets_valid("en,en"));
    assert!(canonical_targets("").is_err());

    let plain = profile()?;
    let expected_v1 = crate::recognition::sha256_hex(&serde_json::to_vec(&(
        "sigy-translation-profile-v1",
        &plain.engine,
        &plain.template,
        &plain.executable,
        &plain.runtime_sha256,
        plain.runtime_files,
        plain.runtime_bytes,
        &plain.model_sha256,
        plain.model_bytes,
        &plain.languages,
        plain.threads,
        plain.memory_bytes,
        plain.cue_deadline_ms,
    ))?);
    assert_eq!(plain.profile_sha256, expected_v1);
    assert!(plain.declares_target("en"));
    assert!(!plain.declares_target("fr-CA"));

    let mut bad_plain = plain.clone();
    bad_plain.targets = "fr-CA".into();
    bad_plain.profile_sha256 = bad_plain.identity()?;
    assert!(bad_plain.validate().is_err());

    let dir = directed_profile("mt-dir", "en,fr-CA")?;
    dir.validate()?;
    assert!(dir.declares_target("en"));
    assert!(dir.declares_target("fr-CA"));
    assert!(!dir.declares_target("nv"));
    assert_ne!(dir.profile_sha256, plain.profile_sha256);

    let en_v1 = pipeline::translation_job_id("pin", 1, &dir.profile_sha256);
    assert_eq!(
        pipeline::translation_job_id_for_target("pin", 1, &dir.profile_sha256, DEFAULT_TARGET),
        en_v1
    );
    let fr_ca = pipeline::translation_job_id_for_target("pin", 1, &dir.profile_sha256, "fr-CA");
    assert_ne!(fr_ca, en_v1);
    assert_eq!(
        fr_ca,
        pipeline::translation_job_id_for_target("pin", 1, &dir.profile_sha256, "fr-CA")
    );
    Ok(())
}

#[test]
fn populated_v56_migration_preserves_en_history_and_interrupted_v57_rolls_back() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("catalog.sqlite3");
    let mut store = transcribed(&path)?;
    let plain = profile()?;
    let monitor_spec = monitor_for_target(
        Some("mt"),
        None,
        vec![MonitorTerm {
            language: "en".into(),
            text: "fair".into(),
        }],
    );
    store.create_monitor("mon-en", &monitor_spec, 25)?;
    publish_for_target(&mut store, "mt-en-1", &plain, "en", "A world fair", 30)?;
    seed_en_citations(&mut store)?;
    let finding_before = store.finding("mon-en", "f-en")?;
    let briefing_before = store.briefing("mon-en", "b-en")?;
    let claim_before = store.claim("claim-en")?;
    let page_before = store.translation_page("pin", 1, 1, None)?;
    let version_before = store.monitor_version("mon-en", 1)?;

    crate::storage::translations::revert_057_for_tests(&store.connection)?;
    let version_56: i64 = store
        .connection
        .pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(version_56, 56);
    let has_targets: bool = store.connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('translation_profiles') WHERE name = 'targets')",
        [],
        |row| row.get(0),
    )?;
    assert!(!has_targets);
    drop(store);

    // Interrupted migration rolls back cleanly to v56 with zero partial DDL.
    let conflict_path = directory.path().join("conflict.sqlite3");
    std::fs::copy(&path, &conflict_path)?;
    let raw = rusqlite::Connection::open(&conflict_path)?;
    raw.execute_batch("CREATE INDEX translation_by_target ON recordings(id);")?;
    drop(raw);
    assert!(Store::open(&conflict_path).is_err());
    let raw = rusqlite::Connection::open(&conflict_path)?;
    let version_after_fail: i64 = raw.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let still_no_targets: bool = raw.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('translation_profiles') WHERE name = 'targets')",
        [],
        |row| row.get(0),
    )?;
    let still_no_job_target: bool = raw.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('translation_jobs') WHERE name = 'target')",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(
        (version_after_fail, still_no_targets, still_no_job_target),
        (56, false, false)
    );
    raw.execute_batch("DROP INDEX translation_by_target;")?;
    drop(raw);
    let recovered = Store::open(&conflict_path)?;
    assert_eq!(
        recovered.translation_profile("mt")?.profile_sha256,
        plain.profile_sha256
    );

    // Clean v56 -> v57 migration preserves historical `en` hashes, revisions, and citations.
    let migrated = Store::open(&path)?;
    let version_57: u32 = migrated
        .connection
        .pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(version_57, crate::storage::SCHEMA_VERSION);
    let profile_after = migrated.translation_profile("mt")?;
    assert_eq!(profile_after.profile_sha256, plain.profile_sha256);
    assert_eq!(profile_after.targets, "en");
    assert_eq!(migrated.monitor_version("mon-en", 1)?, version_before);
    assert_eq!(migrated.translation_page("pin", 1, 1, None)?, page_before);
    assert_eq!(migrated.finding("mon-en", "f-en")?, finding_before);
    assert_eq!(migrated.briefing("mon-en", "b-en")?, briefing_before);
    assert_eq!(migrated.claim("claim-en")?, claim_before);
    Ok(())
}

fn assert_coexisting_reads(library: &mut Library, from_ms: i64, to_ms: i64) -> TestResult {
    assert_eq!(library.store().latest_translation_revision("pin", 1)?, 1);
    assert_eq!(
        library
            .store()
            .latest_translation_revision_for("pin", 1, "en")?,
        1
    );
    assert_eq!(
        library
            .store()
            .latest_translation_revision_for("pin", 1, "fr-CA")?,
        2
    );
    assert_eq!(
        library.store().translation_page("pin", 1, 1, None)?.target,
        "en"
    );
    assert_eq!(
        library.store().translation_page("pin", 1, 2, None)?.target,
        "fr-CA"
    );

    let en_snap = apply_library(
        library,
        Operation::Analysis {
            command: AnalysisOperation::Translation {
                id: "pin".into(),
                transcript_revision: Some(1),
                revision: None,
                target: None,
                after: None,
            },
        },
    )?;
    assert!(matches!(
        en_snap.recognition.as_deref(),
        Some(RecognitionView::Translation { page }) if page.revision == 1 && page.target == "en"
    ));
    let fr_snap = apply_library(
        library,
        Operation::Analysis {
            command: AnalysisOperation::Translation {
                id: "pin".into(),
                transcript_revision: Some(1),
                revision: None,
                target: Some("fr-ca".into()),
                after: None,
            },
        },
    )?;
    assert!(matches!(
        fr_snap.recognition.as_deref(),
        Some(RecognitionView::Translation { page }) if page.revision == 2 && page.target == "fr-CA"
    ));
    assert!(matches!(
        apply_library(
            library,
            Operation::Analysis {
                command: AnalysisOperation::Translation {
                    id: "pin".into(),
                    transcript_revision: Some(1),
                    revision: Some(1),
                    target: Some("fr-CA".into()),
                    after: None,
                },
            },
        ),
        Err(Error::NotFound)
    ));

    // Zero cross-target false staleness in findings, briefings, and claims.
    let finding = library.store().finding("mon-en", "f-en")?;
    assert_eq!(finding.translation_target.as_deref(), Some("en"));
    assert_eq!(finding.stale_translation, None);
    let briefing = library.store().briefing("mon-en", "b-en")?;
    assert_eq!(
        briefing.members[0].translation_target.as_deref(),
        Some("en")
    );
    assert_eq!(briefing.members[0].stale_translation, None);
    let claim = library.store().claim("claim-en")?;
    assert_eq!(claim.sightings[0].translation_target.as_deref(), Some("en"));
    assert_eq!(claim.sightings[0].stale_translation, None);
    assert_eq!(claim.basis.state, "current");
    assert_eq!(claim.basis.reasons, []);
    assert_coexisting_search_and_monitors(library.store(), from_ms, to_ms)
}

fn assert_coexisting_search_and_monitors(store: &Store, from_ms: i64, to_ms: i64) -> TestResult {
    let en_hits = store.archive_search(ArchiveQuery::new("World"))?;
    assert_eq!(en_hits.hits.len(), 1);
    assert_eq!(en_hits.hits[0].translation_revision, Some(1));
    assert_eq!(en_hits.hits[0].translation_target.as_deref(), Some("en"));
    assert!(!en_hits.hits[0].stale_translation);

    let fr_hits = store.archive_search(ArchiveQuery::new("Québec"))?;
    assert_eq!(fr_hits.hits.len(), 1);
    assert_eq!(fr_hits.hits[0].translation_revision, Some(2));
    assert_eq!(fr_hits.hits[0].translation_target.as_deref(), Some("fr-CA"));
    assert!(!fr_hits.hits[0].stale_translation);

    let mut only_en = ArchiveQuery::new("Québec");
    only_en.target = Some("en".into());
    assert_eq!(store.archive_search(only_en)?.hits.len(), 0);

    let mut only_fr = ArchiveQuery::new("Québec");
    only_fr.target = Some("fr-CA".into());
    assert_eq!(store.archive_search(only_fr)?.hits.len(), 1);

    let en_matches = store.monitor_matches("mon-en", from_ms, to_ms)?;
    assert_eq!(en_matches.matches.len(), 1);
    assert_eq!(en_matches.matches[0].translation_revision, Some(1));
    assert_eq!(
        en_matches.matches[0].translation_target.as_deref(),
        Some("en")
    );

    let fr_matches = store.monitor_matches("mon-fr", from_ms, to_ms)?;
    assert_eq!(fr_matches.matches.len(), 1);
    assert_eq!(fr_matches.matches[0].translation_revision, Some(2));
    assert_eq!(
        fr_matches.matches[0].translation_target.as_deref(),
        Some("fr-CA")
    );
    Ok(())
}

#[test]
fn coexisting_targets_never_false_stale_each_other_and_restore_byte_for_byte() -> TestResult {
    let source_dir = tempfile::tempdir()?;
    let (mut library, en_profile, directed) = seed_backup_library(source_dir.path())?;
    publish_for_target(
        library.store_mut(),
        "mt-en-1",
        &en_profile,
        "en",
        "World fair",
        30,
    )?;
    let (from_ms, to_ms) = seed_en_citations(library.store_mut())?;
    publish_for_target(
        library.store_mut(),
        "mt-fr-ca-2",
        &directed,
        "fr-CA",
        "Exposition universelle au Québec",
        50,
    )?;
    assert_coexisting_reads(&mut library, from_ms, to_ms)?;

    // Clean-destination byte-verified backup, verify, and restore preserves coexisting targets.
    let backup_dir = tempfile::tempdir()?;
    let bundle = backup_dir.path().join("bundle");
    let manifest = crate::backup::backup(&library, &bundle)?;
    crate::backup::verify(&bundle)?;
    assert_eq!(manifest.schema_version, crate::storage::SCHEMA_VERSION);
    let restore_dir = tempfile::tempdir()?;
    let restored_path = restore_dir.path().join("restored");
    crate::backup::restore(&bundle, &restored_path)?;
    let restored = Library::open(&restored_path, false)?;
    assert_eq!(
        restored
            .store()
            .latest_translation_revision_for("pin", 1, "en")?,
        1
    );
    assert_eq!(
        restored
            .store()
            .latest_translation_revision_for("pin", 1, "fr-CA")?,
        2
    );
    assert_eq!(
        restored
            .store()
            .finding("mon-en", "f-en")?
            .stale_translation,
        None
    );
    assert_eq!(restored.store().claim("claim-en")?.basis.state, "current");
    drop(restored);

    // Revision 3: a newer `en` translation stales `en` rev 1 while leaving `fr-CA` rev 2 current.
    publish_for_target(
        library.store_mut(),
        "mt-en-3",
        &en_profile,
        "en",
        "Global fair",
        60,
    )?;
    assert_eq!(
        library
            .store()
            .latest_translation_revision_for("pin", 1, "en")?,
        3
    );
    assert_eq!(
        library
            .store()
            .latest_translation_revision_for("pin", 1, "fr-CA")?,
        2
    );
    assert_eq!(
        library.store().finding("mon-en", "f-en")?.stale_translation,
        Some(true)
    );
    assert_eq!(
        library.store().briefing("mon-en", "b-en")?.members[0].stale_translation,
        Some(true)
    );
    let updated_claim = library.store().claim("claim-en")?;
    assert_eq!(updated_claim.sightings[0].stale_translation, Some(true));
    assert_eq!(updated_claim.basis.state, "review");
    assert_eq!(
        updated_claim.basis.reasons,
        vec![ClaimBasisReason::Superseded]
    );

    let mut all_fr = ArchiveQuery::new("Québec");
    all_fr.revisions = ArchiveRevisions::All;
    let all_fr_hits = library.store().archive_search(all_fr)?;
    assert_eq!(all_fr_hits.hits.len(), 1);
    assert!(!all_fr_hits.hits[0].stale_translation);
    Ok(())
}

#[test]
fn wrong_target_and_undeclared_target_refusals_fail_closed_across_all_layers() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("catalog.sqlite3");
    let mut store = transcribed(&path)?;
    let plain = profile()?;
    let directed = directed_profile("mt-dir", "en,fr-CA")?;
    store.add_translation_profile(&directed, 23)?;

    let bad_plain = TranslationRequest {
        id: "mt-bad-plain".into(),
        transcript_id: "pin".into(),
        transcript_revision: 1,
        profile: plain.id.clone(),
        profile_sha256: plain.profile_sha256.clone(),
        target: "fr-CA".into(),
    };
    assert!(matches!(
        store.enqueue_translation(&bad_plain, 30),
        Err(Error::Analysis("unsupported-target"))
    ));

    let bad_dir = TranslationRequest {
        id: "mt-bad-dir".into(),
        transcript_id: "pin".into(),
        transcript_revision: 1,
        profile: directed.id.clone(),
        profile_sha256: directed.profile_sha256.clone(),
        target: "nv".into(),
    };
    assert!(matches!(
        store.enqueue_translation(&bad_dir, 31),
        Err(Error::Analysis("unsupported-target"))
    ));

    let bad_monitor = monitor_for_target(
        Some("mt"),
        Some("fr-CA"),
        vec![MonitorTerm {
            language: "fr".into(),
            text: "feria".into(),
        }],
    );
    assert!(store.create_monitor("bad-mon", &bad_monitor, 32).is_err());
    let orphan_target = monitor_for_target(
        None,
        Some("fr-CA"),
        vec![MonitorTerm {
            language: "fr".into(),
            text: "feria".into(),
        }],
    );
    assert!(orphan_target.validate().is_err());

    assert!(store.connection.execute(
        "INSERT INTO translation_profiles(id,engine,template,runtime_dir,executable,runtime_sha256,runtime_files,runtime_bytes,model_path,model_sha256,model_bytes,languages,targets,threads,memory_bytes,cue_deadline_ms,profile_sha256,created_ms) VALUES ('sql-bad','llama-cpp-completion-v1','hy-mt2-plain-v1','/tmp/r','llama-completion',printf('%064d',1),1,1,'/tmp/m',printf('%064d',2),1,'fr','fr-CA',1,268435456,1000,printf('%064d',3),1)",
        [],
    ).is_err());

    let (job, _work) = store.admit_translation(&request("mt-en-guard")?, 40)?;
    assert!(
        store
            .connection
            .execute(
                "UPDATE translation_jobs SET target = 'fr-CA' WHERE id = ?1",
                [&job.request.id],
            )
            .is_err()
    );
    assert!(store.connection.execute(
        "INSERT INTO translations(transcript_id,transcript_revision,revision,job_id,job_generation,profile,profile_sha256,target,cue_count,translated_count,amount_micros,created_ms) VALUES ('pin',1,1,?1,1,?2,?3,'fr-CA',1,1,0,41)",
        params![job.request.id, job.request.profile, job.request.profile_sha256],
    ).is_err());
    Ok(())
}

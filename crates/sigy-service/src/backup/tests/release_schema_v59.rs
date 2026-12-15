//! Operation 38 release-schema (v59) backup, independent verification, clean-root
//! restore, missing-media refusal, post-restore non-resumption, and interrupted-migration
//! recovery qualification.

use super::*;
use crate::{
    claim::{ClaimEvidenceKind, ClaimStatus},
    diagnostics::{DIAGNOSTICS_DIR, DiagnosticComponent, DiagnosticRecord, DiagnosticSink},
    discovery::{
        Candidate, GeoRadiusFilter, RefreshBatch, RefreshRequest, Station, StationFilter, places,
    },
    monitor::{FindingCite, FindingOriginal, MonitorSpec, MonitorTerm},
    providers::{LanguagePair, PriceDraft, ProviderKind, Rates, RouteDraft, Task},
    recognition::{
        LocalAsrOutcome, LocalAsrRequest, ReapedLocalAsr, RecognitionCoverage, RecognitionCue,
        RecognitionOutput,
    },
    sources::RedirectPolicy,
    storage::{
        SCHEMA_VERSION,
        claims::{EvidenceRequest, StatusRequest},
        dvr::{OPEN_SEGMENT_CEILING, Retention, SegmentOpen, SegmentSeal},
        ledger::RequestState,
        resources::{HostResourcePolicy, ResourceRequest},
        schedules::ScheduleDraft,
        source_maintenance::{
            RepairProposal, RepairSourceKind, ValidationRequest, ValidationSuccess,
        },
        tasks::planner::revert_059_for_tests,
    },
    task::{
        TaskSpec,
        planner::{
            MONITOR_OBSERVATION_SKILL_ID, MONITOR_OBSERVATION_SKILL_VERSION, PLANNER_ENGINE,
            PlanSpec, PlannerProfile, monitor_observation_skill_sha256,
        },
    },
    translation::{
        HY_MT2_DIRECTED, LLAMA_CPP_COMPLETION, TranslatedCue, TranslationOutcome,
        TranslationProfile, TranslationRequest, TranslationResult, canonical_targets,
    },
};
use sigy_core::money::Usd;
use std::str::FromStr;

const SEG0_BYTES: &[u8] = b"v59-segment-zero-retained-bytes";
const SEG1_BYTES: &[u8] = b"v59-segment-one-retained-bytes-with-utf8-\xc3\xa9";
const EXCERPT_BYTES: &[u8] = b"v59-single-file-excerpt-bytes";

fn seed_places_and_stations(library: &mut Library) -> Result<()> {
    let station_id = "00000000-0000-4000-8000-000000000038";
    let source = HttpSource::new(
        "Radio Montreal",
        "https://montreal.example/live",
        NetworkScope::PublicInternet {},
    )?;
    let req = RefreshRequest {
        filter: StationFilter::default(),
        limit: 16,
        offset: 0,
        mirror: None,
        network: NetworkScope::PublicInternet {},
    };
    library.store_mut().begin_refresh("seed-v59", &req)?;
    library.store_mut().finish_refresh(
        "seed-v59",
        RefreshBatch {
            candidates: vec![Candidate {
                station: Station {
                    provider: "radio_browser".into(),
                    id: station_id.into(),
                    name: "Radio Montreal".into(),
                    country: "CA".into(),
                    state: "Quebec".into(),
                    languages: vec!["french".into()],
                    language_codes: vec!["fr".into()],
                    tags: vec!["news".into()],
                    codec: "MP3".into(),
                    bitrate_kbps: 128,
                    hls: false,
                    last_check_ok: Some(true),
                    latitude: Some(45.51),
                    longitude: Some(-73.57),
                    stream_origin: source.origin(),
                    observed_ms: 1_000,
                    refresh_id: "seed-v59".into(),
                },
                endpoint: "https://montreal.example/live".into(),
            }],
            skipped: 0,
            origin: "https://mirror.example".into(),
        },
    )
}

fn seed_segments_and_readers(library: &mut Library) -> Result<()> {
    let exe = std::env::current_exe()?
        .to_str()
        .ok_or(Error::StorageIntegrity)?
        .to_owned();
    library
        .store_mut()
        .configure_dvr(512 * 1024 * 1024, 64 * 1024 * 1024, 14, &exe)?;
    crate::recordings::checked_directory(library.directory(), true)?;

    // Multi-segment recording with two sealed segments and one recovery gap.
    let job = library
        .store_mut()
        .admit_recording(
            "segmented-v59",
            "radio:v1",
            120,
            OPEN_SEGMENT_CEILING * 4,
            Retention::Kept,
            false,
        )?
        .ok_or(Error::StorageIntegrity)?;
    let mut ver = library.store_mut().connect_recording(&job.version)?;
    for bytes in [SEG0_BYTES, SEG1_BYTES] {
        let SegmentOpen::Opened {
            version: opened,
            object_key,
            ..
        } = library.store_mut().open_segment(&ver)?
        else {
            return Err(Error::StorageIntegrity);
        };
        fs::write(
            crate::recordings::media_path(library.directory(), &object_key)?,
            bytes,
        )?;
        ver = library.store_mut().seal_segment(
            &opened,
            &SegmentSeal {
                bytes: u64::try_from(bytes.len()).map_err(|_| Error::StorageIntegrity)?,
                sha256: hex(&Sha256::digest(bytes)),
                format: "wav",
                decoded_microseconds: 2_000_000,
            },
        )?;
    }
    library.store_mut().recover_captures()?;
    library
        .store_mut()
        .admit_retained_reader("playhead-v59", "segmented-v59", 500_000, 100)?;
    library.store_mut().recover_retained_readers(110)?;

    // Single-file recording backing transcript, en + fr-CA translations, claims, and excerpts.
    publish(library, "spoken-v59", EXCERPT_BYTES)?;
    library
        .store_mut()
        .admit_retained_range("excerpt-v59", "spoken-v59", 100_000, 400_000, 120)?;
    library.store_mut().recover_retained_readers(125)?;
    Ok(())
}

fn seed_transcript_and_translations(library: &mut Library) -> Result<String> {
    let dir = library.directory().to_path_buf();
    library
        .store_mut()
        .admit_analysis("pin-v59", "spoken-v59", false, 200)?;
    library.store_mut().publish_analysis("pin-v59", 1)?;
    let (_, work) = library.store_mut().admit_local_asr(
        &LocalAsrRequest {
            id: "asr-v59".into(),
            analysis_id: "pin-v59".into(),
            analysis_revision: 1,
            profile: "synth-v59".into(),
            profile_sha256: "b".repeat(64),
            parent_revision: 0,
        },
        210,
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
            start_us: 0,
            end_us: 1_000_000,
            script: "Alerta de tormenta en el puerto".into(),
        }],
    };
    let proof = ReapedLocalAsr::synthetic_fixture(&work, LocalAsrOutcome::Succeeded(asr_out));
    library.store_mut().finish_local_asr(&work, &proof, 211)?;

    // Target-aware directed profile supporting both en and fr-CA simultaneously.
    let mut mt = TranslationProfile {
        id: "mt-directed-v59".into(),
        engine: LLAMA_CPP_COMPLETION.into(),
        template: HY_MT2_DIRECTED.into(),
        runtime_dir: dir.join("mt-rt").display().to_string(),
        executable: "llama-completion".into(),
        runtime_sha256: "4".repeat(64),
        runtime_files: 1,
        runtime_bytes: 100,
        model_path: dir.join("mt.gguf").display().to_string(),
        model_sha256: "5".repeat(64),
        model_bytes: 200,
        languages: "en,es,fr".into(),
        targets: canonical_targets("en,fr-CA")?,
        threads: 2,
        memory_bytes: 1 << 30,
        cue_deadline_ms: 60_000,
        profile_sha256: String::new(),
    };
    mt.profile_sha256 = mt.identity()?;
    library.store_mut().add_translation_profile(&mt, 220)?;

    for (job_id, target, translated, ts) in [
        ("mt-en-v59", "en", "Storm alert at the harbor", 230_i64),
        ("mt-frca-v59", "fr-CA", "Alerte de tempete au port", 240_i64),
    ] {
        let (job, mt_work) = library.store_mut().admit_translation(
            &TranslationRequest {
                id: job_id.into(),
                transcript_id: "pin-v59".into(),
                transcript_revision: 1,
                profile: mt.id.clone(),
                profile_sha256: mt.profile_sha256.clone(),
                target: target.into(),
            },
            ts,
        )?;
        let mt_work = mt_work.ok_or(Error::StorageIntegrity)?;
        let outcome = TranslationOutcome::synthetic_fixture(
            &job,
            TranslationResult::Succeeded(vec![TranslatedCue {
                ordinal: 0,
                state: "translated".into(),
                english: Some(translated.into()),
                reason: None,
            }]),
        );
        library
            .store_mut()
            .finish_translation(&mt_work, &outcome, ts + 1)?;
    }
    Ok(mt.id)
}

fn seed_monitor_and_claim(library: &mut Library, mt_id: String) -> Result<()> {
    let spec = MonitorSpec {
        name: "Harbor Watch".into(),
        goal: "Track storm alerts".into(),
        terms: vec![MonitorTerm {
            language: "en".into(),
            text: "harbor".into(),
        }],
        sources: vec!["radio:v1".into()],
        candidate_sources: Vec::new(),
        schedules: Vec::new(),
        daily_audio_seconds: 3600,
        total_audio_seconds: 7200,
        recognition_profile: None,
        translation_profile: Some(mt_id),
        translation_target: Some("en".into()),
        capture: None,
    };
    library.store_mut().create_monitor("harbor", &spec, 250)?;
    library.store_mut().publish_finding(
        "harbor",
        "f-storm",
        &FindingCite {
            transcript_id: "pin-v59".into(),
            transcript_revision: 1,
            translation_revision: 1,
            cue_ordinal: 0,
            original: FindingOriginal::Retained,
        },
        255,
    )?;

    // Manual claim citing the finding.
    library
        .store_mut()
        .create_claim("claim-v59", "Harbor storm alert reported", 260)?;
    library
        .store_mut()
        .add_sighting("claim-v59", "s-1", "harbor", "f-storm", 261)?;
    library.store_mut().add_evidence(
        EvidenceRequest {
            claim: "claim-v59",
            evidence: "ev-1",
            sighting: "s-1",
            kind: ClaimEvidenceKind::Supports,
            note: "retained cue match",
            relation: None,
        },
        262,
    )?;
    library.store_mut().set_claim_status(
        StatusRequest {
            claim: "claim-v59",
            expected_revision: 0,
            status: ClaimStatus::Corroborated,
            evidence: "ev-1",
        },
        263,
    )?;
    Ok(())
}

fn seed_v59_planner(library: &mut Library) -> Result<()> {
    let dir = library.directory().to_path_buf();
    // v59 task, planner profile, plan, and append-only step.
    let now = crate::storage::now_ms()?;
    library.store_mut().create_task(
        "task-v59",
        &TaskSpec {
            goal: "Inspect storm alerts at harbor".into(),
            monitor_id: "harbor".into(),
            monitor_version: 1,
            monitor_actions: 0,
            from_ms: now.saturating_sub(60_000),
            to_ms: now.saturating_add(60_000),
        },
        270,
    )?;
    let mut planner = PlannerProfile {
        id: "planner-v59".into(),
        engine: PLANNER_ENGINE.into(),
        runtime_dir: dir.join("pl-rt").display().to_string(),
        executable: "llama-completion".into(),
        runtime_sha256: "7".repeat(64),
        runtime_files: 1,
        runtime_bytes: 100,
        model_path: dir.join("pl.gguf").display().to_string(),
        model_sha256: "8".repeat(64),
        model_bytes: 200,
        skill_id: MONITOR_OBSERVATION_SKILL_ID.into(),
        skill_version: MONITOR_OBSERVATION_SKILL_VERSION.into(),
        skill_sha256: monitor_observation_skill_sha256(),
        threads: 2,
        memory_bytes: 256 * 1024 * 1024,
        wall_ms: 10_000,
        max_output_bytes: 4_096,
        profile_sha256: String::new(),
    };
    planner.profile_sha256 = planner.identity()?;
    library
        .store_mut()
        .register_planner_profile(&planner, 275)?;
    let plan = library
        .store_mut()
        .begin_task_plan(
            "plan-v59",
            "task-v59",
            "req-plan-v59",
            &PlanSpec {
                planner_profile_id: planner.id,
                skill_id: MONITOR_OBSERVATION_SKILL_ID.into(),
                max_steps: 4,
                max_calls: 4,
                max_no_progress: 2,
            },
            280,
        )?
        .ok_or(Error::StorageIntegrity)?;
    let ctx = library.store().build_plan_context("task-v59")?;
    library.store_mut().apply_plan_step(
        &plan.id,
        plan.generation,
        &ctx,
        r#"{"action":"abstain","reason":"v59 backup fixture"}"#,
        285,
    )?;
    Ok(())
}

fn seed_maintenance_and_resources(library: &mut Library) -> Result<()> {
    // Wave 8 source validation and immutable endpoint repair.
    let parent = HttpSource::new(
        "Parent Station",
        "https://origin.example/v1",
        NetworkScope::PublicInternet {},
    )?
    .with_redirects(RedirectPolicy::Public)?;
    library.store_mut().register_source("repair:v1", &parent)?;
    library
        .store_mut()
        .begin_source_validation(&ValidationRequest {
            id: "val-v59".into(),
            source_revision: "repair:v1".into(),
            max_bytes: 16 * 1024,
            max_ms: 5_000,
            decode_check: false,
        })?;
    library.store_mut().finish_source_validation(
        "val-v59",
        &ValidationSuccess {
            final_origin: "https://repaired.example".into(),
            route: vec![HttpHop {
                origin: "https://origin.example".into(),
                peer: ([8, 8, 8, 8], 443).into(),
                status: 200,
            }],
            declared_content_type: Some("audio/mpeg".into()),
            bytes_received: 8_192,
            decoded_microseconds: None,
            format: Some("mp3".into()),
        },
    )?;
    library.store_mut().propose_source_repair(&RepairProposal {
        id: "rep-v59".into(),
        parent_revision: "repair:v1".into(),
        station_id: None,
        candidate_endpoint: "https://repaired.example/v2".into(),
        candidate_source_kind: RepairSourceKind::ValidationRedirect,
        validation_id: Some("val-v59".into()),
    })?;
    library
        .store_mut()
        .accept_source_repair("rep-v59", "repair:v2")?;

    // Wave 5 configured host resource policy (custom non-default values).
    let policy = HostResourcePolicy {
        max_memory_bytes: 4 * 1024 * 1024 * 1024,
        max_cpu_milli: 6_000,
        max_worker_slots: 6,
        max_device_slots: 1,
        capture_headroom_memory_bytes: 1_536 * 1024 * 1024,
        capture_headroom_cpu_milli: 1_500,
        capture_headroom_worker_slots: 2,
    };
    library.store_mut().configure_host_resources(&policy)?;
    library
        .store_mut()
        .acquire_resource_claim(&ResourceRequest::listen("released-claim"), 300)?;
    library.store_mut().release_resource_claim(
        crate::storage::resources::WorkloadClass::Listen,
        "released-claim",
        305,
        "completed",
    )?;
    Ok(())
}

fn seed_schedules_providers_and_diagnostics(library: &mut Library) -> Result<()> {
    // Schedule rule with a one-time UTC window on 2026-06-01 12:00:00Z (60s).
    library.store_mut().create_schedule_at(
        &ScheduleDraft {
            id: "sched-v59".into(),
            source_revision: "radio:v1".into(),
            zone: "UTC".into(),
            recurrence: "once".into(),
            civil_date: Some("2026-06-01".into()),
            weekday: None,
            hour: 12,
            minute: 0,
            second: 0,
            duration_seconds: 60,
            maximum_bytes: 1024 * 1024,
        },
        1_780_310_000_000,
    )?;

    // Provider route + price + unpaid/uncertain liability (paid dispatch stays off).
    let route = RouteDraft {
        id: "or-v59".into(),
        kind: ProviderKind::OpenRouter,
        origin: "https://openrouter.ai".into(),
        model: "vendor/model".into(),
        upstreams: vec!["provider-a".into()],
        task: Task::TranslateText,
        secret_env: Some("SIGY_V59_SECRET".into()),
        pairs: vec![LanguagePair {
            source: "es".into(),
            target: "en".into(),
        }],
    };
    library.store_mut().add_provider_route(&route, 310)?;
    library.store_mut().add_price_snapshot(
        &PriceDraft {
            id: "price-v59".into(),
            route_id: "or-v59".into(),
            retrieved_ms: 310,
            valid_until_ms: 310 + 24 * 3_600_000,
            rates: Rates::from_named(&[
                ("prompt".into(), "0.000001".into()),
                ("completion".into(), "0.000002".into()),
            ])?,
            note: "v59 backup fixture".into(),
        },
        311,
    )?;
    library
        .store_mut()
        .set_budget_limit("global", Usd::from_str("1.000000")?)?;
    library
        .store_mut()
        .set_budget_limit("provider:or-v59", Usd::from_str("0.500000")?)?;
    library.store_mut().reserve(
        "paid-uncertain-v59",
        "or-v59:fixture",
        Usd::from_str("0.250000")?,
        &["provider:or-v59"],
    )?;
    library.store_mut().mark_submitted("paid-uncertain-v59")?;

    // Private local diagnostics ring strictly outside catalog and backup contract (Decision 0133).
    let mut sink = DiagnosticSink::new(library.directory().to_path_buf());
    sink.record(DiagnosticRecord {
        component: DiagnosticComponent::Control,
        stage: "v59_seed",
        outcome: "ok",
        error: None,
        entity_id: Some("seed-v59"),
        duration_ms: Some(1),
        count: Some(1),
    });
    Ok(())
}

fn build_pre_v59_library(root: &Path) -> Result<Library> {
    let mut library = library(root)?;
    seed_places_and_stations(&mut library)?;
    seed_segments_and_readers(&mut library)?;
    let mt_id = seed_transcript_and_translations(&mut library)?;
    seed_monitor_and_claim(&mut library, mt_id)?;
    seed_maintenance_and_resources(&mut library)?;
    seed_schedules_providers_and_diagnostics(&mut library)?;
    Ok(library)
}

fn build_full_v59_library(root: &Path) -> Result<Library> {
    let mut library = build_pre_v59_library(root)?;
    seed_v59_planner(&mut library)?;
    Ok(library)
}

#[test]
fn v59_full_release_schema_backup_verify_restore_onto_clean_root() -> TestResult {
    let root = tempfile::tempdir()?;
    let primary_dir = root.path().join("primary");
    let backup_dir = root.path().join("backup-v59");
    let restored_dir = root.path().join("clean-host-restored");

    let original = build_full_v59_library(&primary_dir)?;
    assert!(primary_dir.join(DIAGNOSTICS_DIR).is_dir());
    assert_eq!(verify_library_media(&original)?, 3);

    let montreal = places::resolve("Montréal", "CA")?;
    let radius = GeoRadiusFilter::from_degrees(
        montreal.latitude,
        montreal.longitude,
        50,
        Some(montreal.id.clone()),
        Some(places::VERSION.to_owned()),
    )?;
    let filter = StationFilter {
        near: Some(radius),
        ..StationFilter::default()
    };
    let before_places = original
        .store()
        .ordered_stations_in_work(&filter, false, None, 16)?;
    assert_eq!(before_places.entries.len(), 1);
    assert_eq!(before_places.entries[0].name, "Radio Montreal");

    let manifest = backup(&original, &backup_dir)?;
    assert_eq!(manifest.schema_version, SCHEMA_VERSION);
    assert_eq!(manifest.media.len(), 3);
    assert_eq!(
        manifest.media_bytes,
        u64::try_from(SEG0_BYTES.len() + SEG1_BYTES.len() + EXCERPT_BYTES.len())?
    );
    // Private diagnostics ring must stay outside backup directory per Decision 0133.
    assert!(!backup_dir.join(DIAGNOSTICS_DIR).exists());
    assert_eq!(verify(&backup_dir)?, manifest);
    drop(original);

    // Restore onto a brand-new empty root with no prior state.
    let restored_manifest = restore(&backup_dir, &restored_dir)?;
    assert_eq!(restored_manifest, manifest);
    assert!(!restored_dir.join(DIAGNOSTICS_DIR).exists());

    let restored = Library::open(&restored_dir, false)?;
    assert!(restored.store().integrity_ok()?);
    assert_eq!(verify_library_media(&restored)?, 3);

    // Places + indexed coordinates.
    let after_places = restored
        .store()
        .ordered_stations_in_work(&filter, false, None, 16)?;
    assert_eq!(after_places.entries.len(), 1);
    assert_eq!(after_places.entries[0].name, "Radio Montreal");

    // Target-aware en + fr-CA translations both preserved without cross-target staleness.
    let en_rev = restored
        .store()
        .latest_translation_revision_for("pin-v59", 1, "en")?;
    let en_page = restored
        .store()
        .translation_page("pin-v59", 1, en_rev, None)?;
    assert_eq!(en_page.target, "en");
    assert_eq!(
        en_page.pairs[0].english.as_deref(),
        Some("Storm alert at the harbor")
    );
    let fr_rev = restored
        .store()
        .latest_translation_revision_for("pin-v59", 1, "fr-CA")?;
    let fr_page = restored
        .store()
        .translation_page("pin-v59", 1, fr_rev, None)?;
    assert_eq!(fr_page.target, "fr-CA");
    assert_eq!(
        fr_page.pairs[0].english.as_deref(),
        Some("Alerte de tempete au port")
    );

    // Source validations and immutable repairs.
    let validation = restored.store().source_validation("val-v59")?;
    assert_eq!(validation.state, "completed");
    assert_eq!(
        validation.final_origin.as_deref(),
        Some("https://repaired.example")
    );
    let repair = restored.store().source_repair("rep-v59")?;
    assert_eq!(repair.state, "accepted");
    assert_eq!(repair.child_revision.as_deref(), Some("repair:v2"));

    // Host resource policy and recovery-held claims.
    let resources = restored.store().host_resource_summary()?;
    assert_eq!(resources.policy.max_worker_slots, 6);
    assert_eq!(resources.recovery_held_claims, 2);

    // Task plan and append-only step history.
    let plan = restored.store().task_plan("plan-v59")?;
    assert_eq!(plan.state, "abstained");
    assert_eq!(plan.steps.len(), 1);

    // Segments, playheads, retained excerpts, and manual claims.
    let seg_rec = restored.store().recording("segmented-v59")?;
    assert_eq!(seg_rec.intervals.len(), 2);
    assert_eq!(restored.store().retained_readers()?.len(), 2);
    assert_eq!(restored.store().claim("claim-v59")?.status, "corroborated");

    // Schedules and unpaid provider liabilities preserved verbatim.
    assert_eq!(restored.store().schedule_occurrences("sched-v59")?.len(), 1);
    let liability = restored
        .store()
        .reservation("paid-uncertain-v59")?
        .ok_or("missing liability")?;
    assert_eq!(liability.state, RequestState::Submitted);
    assert_eq!(liability.maximum, Usd::from_str("0.250000")?);
    assert!(restored.store().provider_route("or-v59")?.is_some());
    assert!(restored.store().price_snapshot("price-v59")?.is_some());
    Ok(())
}

#[test]
fn missing_media_blocks_backup_restore_and_writable_media_verification() -> TestResult {
    let root = tempfile::tempdir()?;
    let primary_dir = root.path().join("primary");
    let backup_dir = root.path().join("backup");
    let restored_dir = root.path().join("restored");

    let original = build_full_v59_library(&primary_dir)?;
    let manifest = backup(&original, &backup_dir)?;
    drop(original);

    // Case 1: Restore into a writable library, then delete a retained media file.
    restore(&backup_dir, &restored_dir)?;
    let restored = Library::open(&restored_dir, false)?;
    assert_eq!(verify_library_media(&restored)?, 3);
    let victim = manifest.media.first().ok_or("media object")?;
    let victim_path = crate::recordings::media_path(&restored_dir, &victim.key)?;
    fs::remove_file(&victim_path)?;
    assert!(matches!(
        verify_library_media(&restored),
        Err(Error::Analysis("backup-media-unavailable"))
    ));
    assert!(matches!(
        backup(&restored, &root.path().join("second-backup")),
        Err(Error::Analysis("backup-media-unavailable"))
    ));
    drop(restored);

    // Case 2: Backup missing a media file cannot verify or restore a writable library.
    let damaged_backup = root.path().join("damaged-backup");
    copy_tree(&backup_dir, &damaged_backup)?;
    fs::remove_file(
        damaged_backup
            .join("media")
            .join(format!("{}.media", victim.key)),
    )?;
    assert!(verify(&damaged_backup).is_err());
    let refused_target = root.path().join("refused-missing-media");
    assert!(restore(&damaged_backup, &refused_target).is_err());
    assert!(!refused_target.exists());
    assert!(
        !root
            .path()
            .join(".refused-missing-media.restoring")
            .exists()
    );
    Ok(())
}

#[test]
fn restored_library_refuses_to_auto_resume_stale_schedules_or_paid_work() -> TestResult {
    let root = tempfile::tempdir()?;
    let primary_dir = root.path().join("primary");
    let backup_dir = root.path().join("backup");
    let restored_dir = root.path().join("restored");

    let mut original = build_full_v59_library(&primary_dir)?;
    // Also add an active (running) task plan so we verify recovery marks it interrupted.
    let _running_plan = original.store_mut().begin_task_plan(
        "plan-running-v59",
        "task-v59",
        "req-plan-running-v59",
        &PlanSpec {
            planner_profile_id: "planner-v59".into(),
            skill_id: MONITOR_OBSERVATION_SKILL_ID.into(),
            max_steps: 4,
            max_calls: 4,
            max_no_progress: 2,
        },
        320,
    )?;
    backup(&original, &backup_dir)?;
    drop(original);

    restore(&backup_dir, &restored_dir)?;
    let mut restored = Library::open(&restored_dir, false)?;

    // Run production startup recovery sequence on the restored library.
    let recovered_paid = restored.store_mut().recover_submitted()?;
    assert_eq!(recovered_paid, 1);
    restored.store_mut().recover_captures()?;
    restored.store_mut().recover_task_plans()?;

    // Paid liability transitions submitted -> uncertain, stays reserved, never auto-resumes.
    let req = restored
        .store()
        .reservation("paid-uncertain-v59")?
        .ok_or("missing paid request")?;
    assert_eq!(req.state, RequestState::Uncertain);
    assert_eq!(
        restored.store().budget("global")?.reserved(),
        Usd::from_str("0.250000")?
    );
    assert_eq!(
        restored.store().budget("provider:or-v59")?.reserved(),
        Usd::from_str("0.250000")?
    );
    let snap = crate::control::apply_library(&mut restored, crate::control::Operation::Status {})?;
    assert!(!snap.provider_dispatch_available);

    // Running task plan becomes interrupted and never auto-resumes.
    assert_eq!(
        restored.store().task_plan("plan-running-v59")?.state,
        "interrupted"
    );

    // Reconcile schedules AFTER the 2026-06-01 12:00:00Z + 60s window has elapsed:
    // must mark missed and launch zero captures (no backfill!).
    let after_window = 1_780_315_600_000_i64;
    let first = restored
        .store_mut()
        .reconcile_schedules_at(after_window, true)?;
    assert!(first.launches.is_empty());
    let occs = restored.store().schedule_occurrences("sched-v59")?;
    assert_eq!(occs.len(), 1);
    assert_eq!(occs[0].state, "missed");
    assert_eq!(occs[0].miss_reason.as_deref(), Some("elapsed"));

    let second = restored
        .store_mut()
        .reconcile_schedules_at(after_window + 60_000, true)?;
    assert!(second.launches.is_empty());
    Ok(())
}

#[test]
fn interrupted_migration_rolls_back_cleanly_and_reopen_upgrades_to_v59() -> TestResult {
    let root = tempfile::tempdir()?;
    let primary_dir = root.path().join("primary");
    let original = build_pre_v59_library(&primary_dir)?;
    let catalog = primary_dir.join(CATALOG);
    drop(original);

    // Downgrade populated catalog from v59 -> v58 and inject a conflicting table so
    // the v58 -> v59 migration fails partway and rolls back atomically.
    {
        let conn = rusqlite::Connection::open(&catalog)?;
        revert_059_for_tests(&conn)?;
        let ver: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        assert_eq!(ver, 58);
        conn.execute_batch("CREATE TABLE task_plans(conflict INTEGER);")?;
    }

    assert!(Library::open(&primary_dir, false).is_err());

    // Confirm SQLite IMMEDIATE transaction rolled back cleanly to v58.
    {
        let conn = rusqlite::Connection::open(&catalog)?;
        let ver: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        assert_eq!(ver, 58);
        conn.execute_batch("DROP TABLE task_plans;")?;
    }

    // Reopen migrates cleanly back to v59 and passes every Store::open invariant audit.
    let upgraded = Library::open(&primary_dir, false)?;
    assert!(upgraded.store().integrity_ok()?);
    let ver: u32 =
        rusqlite::Connection::open(&catalog)?
            .pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(ver, SCHEMA_VERSION);
    assert_eq!(verify_library_media(&upgraded)?, 3);

    // Also prove restoring a pre-v59 (v57) backup migrates cleanly to v59 during restore.
    let backup_v57 = root.path().join("backup-v57");
    let manifest = backup(&upgraded, &backup_v57)?;
    drop(upgraded);
    {
        let bcat = backup_v57.join(CATALOG);
        let conn = rusqlite::Connection::open(&bcat)?;
        crate::storage::source_maintenance::revert_058_for_tests(&conn)?;
        let ver: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        assert_eq!(ver, 57);
    }
    let mut updated = manifest;
    updated.schema_version = 57;
    updated.catalog = hash_file(&backup_v57.join(CATALOG), MAX_CATALOG_BYTES)?;
    fs::write(backup_v57.join(MANIFEST), serde_json::to_vec(&updated)?)?;
    assert_eq!(verify(&backup_v57)?, updated);

    let restored_from_v57 = root.path().join("restored-from-v57");
    restore(&backup_v57, &restored_from_v57)?;
    let migrated = Library::open(&restored_from_v57, false)?;
    let restored_ver: u32 = rusqlite::Connection::open(restored_from_v57.join(CATALOG))?
        .pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(restored_ver, SCHEMA_VERSION);
    assert!(migrated.store().integrity_ok()?);
    assert_eq!(verify_library_media(&migrated)?, 3);
    Ok(())
}

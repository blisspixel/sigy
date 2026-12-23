use super::*;
use crate::{
    claim::{ClaimEvidenceKind, ClaimStatus},
    monitor::{FindingCite, FindingOriginal, MonitorSpec, MonitorTerm},
    recognition::{
        LocalAsrOutcome, LocalAsrRequest, ReapedLocalAsr, RecognitionCoverage, RecognitionCue,
        RecognitionOutput,
    },
    sources::{HttpHop, HttpSource, NetworkScope},
    storage::{
        claims::{EvidenceRequest, StatusRequest},
        dvr::{Publication, Retention},
    },
    task::TaskSpec,
    translation::{
        HY_MT2_PLAIN, LLAMA_CPP_COMPLETION, TranslatedCue, TranslationOutcome, TranslationProfile,
        TranslationRequest, TranslationResult,
    },
};

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

fn setup_store(path: &std::path::Path) -> std::result::Result<Store, Box<dyn std::error::Error>> {
    let mut store = Store::open(path)?;
    let exe = std::env::current_exe()?
        .to_str()
        .ok_or("test exe")?
        .to_owned();
    store.configure_dvr(1 << 30, 64 * 1024 * 1024, 14, &exe)?;
    store.register_source(
        "radio:v1",
        &HttpSource::new(
            "Radio",
            "https://example.com/stream",
            NetworkScope::PublicInternet {},
        )?,
    )?;
    let mut mt = TranslationProfile {
        id: "mt".into(),
        engine: LLAMA_CPP_COMPLETION.into(),
        template: HY_MT2_PLAIN.into(),
        runtime_dir: std::env::temp_dir().join("rt").display().to_string(),
        executable: "llama-completion".into(),
        runtime_sha256: "4".repeat(64),
        runtime_files: 1,
        runtime_bytes: 10,
        model_path: std::env::temp_dir().join("m.gguf").display().to_string(),
        model_sha256: "5".repeat(64),
        model_bytes: 100,
        languages: "ar,es,fr,hi,zh".into(),
        targets: "en".into(),
        threads: 2,
        memory_bytes: 1 << 30,
        cue_deadline_ms: 60_000,
        profile_sha256: String::new(),
    };
    mt.profile_sha256 = mt.identity()?;
    store.add_translation_profile(&mt, 5)?;
    store.create_monitor(
        "topic-a",
        &MonitorSpec {
            name: "Dam Alert".into(),
            goal: "Track flood alerts".into(),
            terms: vec![MonitorTerm {
                language: "fr".into(),
                text: "barrage".into(),
            }],
            sources: vec!["radio:v1".into()],
            candidate_sources: Vec::new(),
            schedules: Vec::new(),
            daily_audio_seconds: 600,
            total_audio_seconds: 3600,
            recognition_profile: None,
            translation_profile: Some("mt".into()),
            translation_target: Some("en".into()),
            capture: None,
        },
        10,
    )?;
    Ok(store)
}

fn seed_passage(
    store: &mut Store,
    id: &str,
    script: &str,
    english: &str,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let job = store
        .admit_recording(id, "radio:v1", 60, 600, Retention::Temporary, false)?
        .ok_or("missing rec")?;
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
    store.admit_analysis(id, id, false, 20)?;
    store.publish_analysis(id, 1)?;
    let asr_req = LocalAsrRequest {
        id: format!("asr-{id}"),
        analysis_id: id.into(),
        analysis_revision: 1,
        profile: "fixture-asr".into(),
        profile_sha256: "b".repeat(64),
        parent_revision: 0,
    };
    let work = store
        .admit_local_asr(&asr_req, 30)?
        .1
        .ok_or("missing work")?;
    let chunk = &work.input.chunks[0];
    let output = RecognitionOutput {
        profile_sha256: "b".repeat(64),
        manifest_sha256: work.job.manifest_sha256.clone(),
        coverages: vec![RecognitionCoverage {
            ordinal: chunk.ordinal,
            interval_ordinal: chunk.interval_ordinal,
            start_us: chunk.start_us,
            end_us: chunk.end_us,
            source_sha256: chunk.source_sha256.clone(),
            decoded_sha256: "c".repeat(64),
            sample_rate: 16_000,
            sample_count: (chunk.end_us - chunk.start_us) * 16_000 / 1_000_000,
        }],
        cues: vec![RecognitionCue {
            ordinal: 0,
            start_us: chunk.start_us,
            end_us: chunk.end_us,
            script: script.into(),
        }],
    };
    store.finish_local_asr(
        &work,
        &ReapedLocalAsr::synthetic_fixture(&work, LocalAsrOutcome::Succeeded(output)),
        35,
    )?;
    let profile_sha = store.translation_profile("mt")?.profile_sha256;
    let req = TranslationRequest {
        id: format!("tr-{id}"),
        transcript_id: id.into(),
        transcript_revision: 1,
        target: "en".into(),
        profile: "mt".into(),
        profile_sha256: profile_sha.clone(),
    };
    let (admitted, tr_work) = store.admit_translation(&req, 40)?;
    let tr_work = tr_work.ok_or("missing tr work")?;
    store.finish_translation(
        &tr_work,
        &TranslationOutcome::synthetic_fixture(
            &admitted,
            TranslationResult::Succeeded(vec![TranslatedCue {
                ordinal: 0,
                state: "translated".into(),
                english: Some(english.into()),
                reason: None,
            }]),
        ),
        45,
    )?;
    Ok(())
}

fn seed_initial_and_late_topic_events(
    store: &mut Store,
) -> std::result::Result<u64, Box<dyn std::error::Error>> {
    seed_passage(
        store,
        "p1",
        "Barrage ouvert aujourd'hui",
        "Dam opened today",
    )?;
    seed_passage(
        store,
        "p2",
        "  barrage   ouvert aujourd'hui ",
        "Dam opened today",
    )?;

    // Finding 1 + Briefing + Claim before cutoff.
    store.publish_finding(
        "topic-a",
        "f1",
        &FindingCite {
            transcript_id: "p1".into(),
            transcript_revision: 1,
            translation_revision: 1,
            cue_ordinal: 0,
            original: FindingOriginal::Retained,
        },
        100,
    )?;
    store.publish_briefing("topic-a", "brief-1", 0, 100_000, 110)?;
    store.create_claim("claim-1", "Dam spillway opened", 120)?;
    store.add_sighting("claim-1", "s1", "topic-a", "f1", 125)?;
    store.add_evidence(
        EvidenceRequest {
            claim: "claim-1",
            evidence: "ev-1",
            sighting: "s1",
            kind: ClaimEvidenceKind::Context,
            note: "Initial broadcast report",
            relation: None,
        },
        130,
    )?;
    let cutoff_before_late = store
        .read_changes(None, 64, false)?
        .entries
        .last()
        .map(|e| e.seq)
        .ok_or("missing log")?;

    let synced1 = store.sync_topic_projection(Some("topic-a"), 135)?;
    assert_eq!(synced1.timeline.len(), 1);
    assert_eq!(synced1.lag_entries, 0);

    // Late-arriving correction + findings committed AFTER cutoff_before_late.
    store.correct_transcript("p2", 1, 0, "  barrage   ouvert aujourd'hui corrigé ", 140)?;
    let tr_sha = store.translation_profile("mt")?.profile_sha256;
    let (admitted2, tr_work2) = store.admit_translation(
        &TranslationRequest {
            id: "tr-p2-corr".into(),
            transcript_id: "p2".into(),
            transcript_revision: 2,
            target: "en".into(),
            profile: "mt".into(),
            profile_sha256: tr_sha,
        },
        145,
    )?;
    store.finish_translation(
        &tr_work2.ok_or("missing tr2")?,
        &TranslationOutcome::synthetic_fixture(
            &admitted2,
            TranslationResult::Succeeded(vec![TranslatedCue {
                ordinal: 0,
                state: "translated".into(),
                english: Some("Dam opened today corrected".into()),
                reason: None,
            }]),
        ),
        150,
    )?;
    store.publish_finding(
        "topic-a",
        "f2",
        &FindingCite {
            transcript_id: "p2".into(),
            transcript_revision: 2,
            translation_revision: 1,
            cue_ordinal: 0,
            original: FindingOriginal::Retained,
        },
        160,
    )?;
    store.publish_finding(
        "topic-a",
        "f1-dup",
        &FindingCite {
            transcript_id: "p1".into(),
            transcript_revision: 1,
            translation_revision: 1,
            cue_ordinal: 0,
            original: FindingOriginal::Retained,
        },
        170,
    )?;
    Ok(cutoff_before_late)
}

#[test]
fn topic_projection_tracks_edges_late_arrival_cutoffs_and_restore_reset() -> TestResult {
    let dir = tempfile::tempdir()?;
    let catalog = dir.path().join("catalog.sqlite3");
    let mut store = setup_store(&catalog)?;
    let cutoff_before_late = seed_initial_and_late_topic_events(&mut store)?;

    // As-of cutoff_before_late still returns ONLY f1 (late-arriving f2/f1-dup excluded).
    let as_of_early = store.topic_projection("topic-a", None, Some(cutoff_before_late))?;
    assert_eq!(as_of_early.timeline.len(), 1);
    assert_eq!(as_of_early.timeline[0].item_id, "f1");
    assert!(as_of_early.lag_entries > 0);

    // Current view + sync exposes correction supersede edge, mechanical repetition, briefing, and claim.
    let current = store.sync_topic_projection(Some("topic-a"), 180)?;
    assert_eq!(current.timeline.len(), 3);
    assert!(
        current
            .edges
            .iter()
            .any(|e| e.kind == TopicEdgeKind::SupersedesCorrection)
    );
    assert!(
        current
            .edges
            .iter()
            .any(|e| e.kind == TopicEdgeKind::MechanicalRepetition && e.unresolved)
    );
    assert!(
        current
            .edges
            .iter()
            .any(|e| e.kind == TopicEdgeKind::FindingBriefing)
    );
    assert!(
        current
            .edges
            .iter()
            .any(|e| e.kind == TopicEdgeKind::ClaimSighting && e.unresolved)
    );

    // Confirm corroborated claim flips ClaimSighting edge unresolved -> false.
    store.set_claim_status(
        StatusRequest {
            claim: "claim-1",
            expected_revision: 0,
            status: ClaimStatus::Corroborated,
            evidence: "ev-1",
        },
        185,
    )?;
    let resolved = store.topic_projection("topic-a", None, None)?;
    assert!(
        resolved
            .edges
            .iter()
            .any(|e| e.kind == TopicEdgeKind::ClaimSighting && !e.unresolved)
    );

    verify_frozen_context_versions(&mut store, cutoff_before_late, current.generation)?;
    drop(store);
    let reopened = Store::open(&catalog)?;
    assert_eq!(reopened.task_context("task-1", Some(1))?.version, 1);
    Ok(())
}

fn verify_frozen_context_versions(
    store: &mut Store,
    cutoff_before_late: u64,
    baseline_generation: u64,
) -> TestResult {
    store.create_task(
        "task-1",
        &TaskSpec {
            goal: "Track flood topic memory".into(),
            monitor_id: "topic-a".into(),
            monitor_version: 1,
            monitor_actions: 0,
            from_ms: 0,
            to_ms: 100_000,
        },
        190,
    )?;
    let scope = store.task("task-1")?;
    assert_eq!(scope.id, "task-1");

    let env1 = store.freeze_task_context(
        "task-1",
        "req-1",
        ContextEnvelopeLimits {
            max_passages: 2,
            max_edges: 16,
            max_bytes: 32 * 1024,
            depth: 2,
        },
        Some(cutoff_before_late),
        Some("snap-early"),
        Some(200),
    )?;
    assert_eq!(env1.version, 1);
    assert_eq!(env1.passages.len(), 1);

    // Replay same request_id + args returns identical frozen v1.
    let env1_replay = store.freeze_task_context(
        "task-1",
        "req-1",
        ContextEnvelopeLimits {
            max_passages: 2,
            max_edges: 16,
            max_bytes: 32 * 1024,
            depth: 2,
        },
        Some(cutoff_before_late),
        Some("snap-early"),
        Some(201),
    )?;
    assert_eq!(env1, env1_replay);

    // Conflicting request_id fails closed.
    assert!(
        store
            .freeze_task_context(
                "task-1",
                "req-1",
                ContextEnvelopeLimits {
                    max_passages: 1,
                    max_edges: 16,
                    max_bytes: 32 * 1024,
                    depth: 2,
                },
                Some(cutoff_before_late),
                Some("snap-early"),
                Some(202),
            )
            .is_err()
    );

    // Refresh creates v2 with bounded truncation (`max_passages: 1` truncates 3 -> 1 with `omitted_count: 2`).
    let env2 = store.freeze_task_context(
        "task-1",
        "req-2",
        ContextEnvelopeLimits {
            max_passages: 1,
            max_edges: 16,
            max_bytes: 32 * 1024,
            depth: 2,
        },
        None,
        None,
        Some(210),
    )?;
    assert_eq!(env2.version, 2);
    assert!(env2.truncated);
    assert_eq!(env2.omitted_count, 2);
    assert_eq!(store.task_context("task-1", Some(1))?, env1);
    assert_eq!(store.task_context("task-1", None)?, env2);

    // Restore reset bumps generation, sets stale_after_restore = true, and drops edges until synced.
    store.reset_topic_projection_on_restore(220)?;
    let post_restore = store.topic_projection("topic-a", None, None)?;
    assert!(post_restore.stale_after_restore);
    assert_eq!(post_restore.generation, baseline_generation + 1);
    let rebuilt = store.sync_topic_projection(Some("topic-a"), 225)?;
    assert!(!rebuilt.stale_after_restore);
    assert_eq!(rebuilt.generation, post_restore.generation);
    Ok(())
}

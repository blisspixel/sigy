use std::fs;

use super::*;
use crate::{
    claim::{ClaimEvidenceKind, ClaimStatus},
    monitor::{FindingCite, MonitorSpec, MonitorTerm},
    recognition::{
        LocalAsrOutcome, LocalAsrRequest, ReapedLocalAsr, RecognitionCoverage, RecognitionCue,
        RecognitionOutput,
    },
    sources::{HttpHop, HttpSource, NetworkScope},
    storage::{
        claims::{EvidenceRequest, StatusRequest},
        dvr::{Publication, Retention},
        revisions::CueDiffKind,
    },
    translation::{
        HY_MT2_PLAIN, LLAMA_CPP_COMPLETION, TranslatedCue, TranslationOutcome, TranslationProfile,
        TranslationRequest, TranslationResult,
    },
};

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

const URL_SECRET_CANARY: &str = "CANARY_BUNDLE_URL_SECRET_7741";
const PATH_SECRET_CANARY: &str = "CANARY_LOCAL_MODEL_PATH_8852";

fn setup_populated_library(
    root: &Path,
) -> std::result::Result<Library, Box<dyn std::error::Error>> {
    let mut library = Library::open(root, true)?;
    let media_sha = setup_recording_and_asr(root, library.store_mut())?;
    let _ = media_sha;
    setup_translations_and_monitor(root, library.store_mut())?;
    Ok(library)
}

fn setup_recording_and_asr(
    root: &Path,
    store: &mut crate::storage::Store,
) -> std::result::Result<String, Box<dyn std::error::Error>> {
    let media_bytes = b"RIFF-synthetic-retained-audio-bytes-for-bundle-verification";
    let media_sha = hex(&Sha256::digest(media_bytes));
    let source = HttpSource::new(
        "Radio Bundle",
        &format!("https://radio.example/private/{URL_SECRET_CANARY}?token=99"),
        NetworkScope::PublicInternet {},
    )?;
    let dummy_ffmpeg = root.join(PATH_SECRET_CANARY);
    fs::write(&dummy_ffmpeg, b"dummy-ffmpeg")?;
    store.configure_dvr(
        100 * 1024 * 1024,
        64 * 1024 * 1024,
        14,
        &dummy_ffmpeg.display().to_string(),
    )?;
    store.register_source("radio:v1", &source)?;
    let job = store
        .admit_recording(
            "rec-1",
            "radio:v1",
            60,
            1_000_000,
            Retention::Temporary,
            false,
        )?
        .ok_or("missing recording job")?;
    store.publish_recording(
        &job.version,
        &Publication {
            bytes: media_bytes.len() as u64,
            sha256: media_sha.clone(),
            format: "wav",
            decoded_microseconds: 2_000_000,
            end_reason: "end_of_body",
            http_route: vec![HttpHop {
                origin: "https://radio.example".into(),
                peer: ([8, 8, 8, 8], 443).into(),
                status: 200,
            }],
            observations: Vec::new(),
            segments_sealed: false,
            gap: None,
        },
    )?;
    let rec = store.recording("rec-1")?;
    crate::recordings::checked_directory(root, true)?;
    fs::write(
        crate::recordings::media_path(root, &rec.intervals[0].object_key)?,
        media_bytes,
    )?;
    store.admit_analysis("pin-1", "rec-1", false, 90)?;
    store.publish_analysis("pin-1", 1)?;

    let asr_req = LocalAsrRequest {
        id: "asr-1".into(),
        analysis_id: "pin-1".into(),
        analysis_revision: 1,
        profile: "synthetic-asr".into(),
        profile_sha256: "b".repeat(64),
        parent_revision: 0,
    };
    let (_, work) = store.admit_local_asr(&asr_req, 100)?;
    let work = work.ok_or("missing asr work")?;
    let asr_out = RecognitionOutput {
        profile_sha256: work.job.request.profile_sha256.clone(),
        manifest_sha256: work.job.manifest_sha256.clone(),
        coverages: vec![RecognitionCoverage {
            ordinal: 0,
            interval_ordinal: 0,
            start_us: 0,
            end_us: 2_000_000,
            source_sha256: media_sha.clone(),
            decoded_sha256: "c".repeat(64),
            sample_rate: 16_000,
            sample_count: 32_000,
        }],
        cues: vec![RecognitionCue {
            ordinal: 0,
            start_us: 0,
            end_us: 2_000_000,
            script: "Alerta de lluvia".into(),
        }],
    };
    let proof = ReapedLocalAsr::synthetic_fixture(&work, LocalAsrOutcome::Succeeded(asr_out));
    store.finish_local_asr(&work, &proof, 101)?;
    Ok(media_sha)
}

fn setup_translations_and_monitor(root: &Path, store: &mut crate::storage::Store) -> TestResult {
    let mut profile = TranslationProfile {
        id: "mt-en".into(),
        engine: LLAMA_CPP_COMPLETION.into(),
        template: HY_MT2_PLAIN.into(),
        runtime_dir: root
            .join(PATH_SECRET_CANARY)
            .join("bin")
            .display()
            .to_string(),
        executable: "llama-completion".into(),
        runtime_sha256: "4".repeat(64),
        runtime_files: 1,
        runtime_bytes: 100,
        model_path: root
            .join(PATH_SECRET_CANARY)
            .join("model.gguf")
            .display()
            .to_string(),
        model_sha256: "5".repeat(64),
        model_bytes: 200,
        languages: "en,es".into(),
        targets: "en".into(),
        threads: 2,
        memory_bytes: 1 << 30,
        cue_deadline_ms: 60_000,
        profile_sha256: String::new(),
    };
    profile.profile_sha256 = profile.identity()?;
    store.add_translation_profile(&profile, 102)?;

    for (job_id, text, ts) in [
        ("mt-1", "Rain alert reported", 110),
        ("mt-2", "Heavy rain alert confirmed", 120),
    ] {
        let req = TranslationRequest {
            id: job_id.into(),
            transcript_id: "pin-1".into(),
            transcript_revision: 1,
            profile: profile.id.clone(),
            profile_sha256: profile.profile_sha256.clone(),
            target: "en".into(),
        };
        let (job, work) = store.admit_translation(&req, ts)?;
        let work = work.ok_or("missing mt work")?;
        let outcome = TranslationOutcome::synthetic_fixture(
            &job,
            TranslationResult::Succeeded(vec![TranslatedCue {
                ordinal: 0,
                state: "translated".into(),
                english: Some(text.into()),
                reason: None,
            }]),
        );
        store.finish_translation(&work, &outcome, ts + 1)?;
    }

    let spec = MonitorSpec {
        name: "Weather Watch".into(),
        goal: "Track rain alerts".into(),
        terms: vec![MonitorTerm {
            text: "rain".into(),
            language: "en".into(),
        }],
        sources: vec!["radio:v1".into()],
        candidate_sources: Vec::new(),
        schedules: Vec::new(),
        daily_audio_seconds: 3600,
        total_audio_seconds: 7200,
        recognition_profile: None,
        translation_profile: Some(profile.id),
        translation_target: None,
        capture: None,
    };
    store.create_monitor("weather", &spec, 130)?;
    seed_finding_briefing_and_claim(store)
}

fn seed_finding_briefing_and_claim(store: &mut crate::storage::Store) -> TestResult {
    store.publish_finding(
        "weather",
        "find-1",
        &FindingCite {
            transcript_id: "pin-1".into(),
            transcript_revision: 1,
            translation_revision: 1,
            cue_ordinal: 0,
            original: FindingOriginal::Retained,
        },
        140,
    )?;
    let now = crate::storage::now_ms()?;
    let now_start = now.saturating_sub(60_000);
    let now_end = now.saturating_add(60_000);
    store.publish_briefing("weather", "brief-1", now_start, now_end, 150)?;

    store.create_claim("claim-1", "Rain alert issued", 160)?;
    store.add_sighting("claim-1", "s1", "weather", "find-1", 161)?;
    store.add_evidence(
        EvidenceRequest {
            claim: "claim-1",
            evidence: "ev-1",
            sighting: "s1",
            kind: ClaimEvidenceKind::Supports,
            relation: None,
            note: "Initial citation",
        },
        162,
    )?;
    store.set_claim_status(
        StatusRequest {
            claim: "claim-1",
            expected_revision: 0,
            status: ClaimStatus::Corroborated,
            evidence: "ev-1",
        },
        163,
    )?;
    store.correct_transcript("pin-1", 1, 0, "Alerta de lluvia intensa", 170)?;
    Ok(())
}

#[test]
fn revision_compare_and_dependencies_report_diffs_and_stale_citations() -> TestResult {
    let dir = tempfile::tempdir()?;
    let library = setup_populated_library(dir.path())?;
    let store = library.store();

    let tr_diff = store.compare_revisions("pin-1", 1, 2, None, None)?;
    assert_eq!(tr_diff.scope, "transcript");
    assert_eq!(tr_diff.changed_cues, 1);
    assert_eq!(tr_diff.unchanged_cues, 0);
    assert_eq!(tr_diff.diffs[0].kind, CueDiffKind::Changed);
    assert_eq!(
        tr_diff.diffs[0].left_text.as_deref(),
        Some("Alerta de lluvia")
    );
    assert_eq!(
        tr_diff.diffs[0].right_text.as_deref(),
        Some("Alerta de lluvia intensa")
    );
    assert_eq!(tr_diff.right.parent_revision, Some(1));

    let mt_diff = store.compare_revisions("pin-1", 1, 2, Some(1), Some("en"))?;
    assert_eq!(mt_diff.scope, "translation");
    assert_eq!(mt_diff.target.as_deref(), Some("en"));
    assert_eq!(mt_diff.changed_cues, 1);
    assert_eq!(
        mt_diff.diffs[0].right_text.as_deref(),
        Some("Heavy rain alert confirmed")
    );
    assert!(store.compare_revisions("pin-1", 1, 1, None, None).is_err());

    let deps = store.revision_dependencies("pin-1", Some(1))?;
    assert!(deps.stale);
    assert_eq!(deps.latest_transcript_revision, 2);
    assert_eq!(deps.translations.len(), 2);
    assert!(deps.translations[0].stale);
    assert!(!deps.translations[1].stale);
    assert_eq!(deps.findings.len(), 1);
    assert!(deps.findings[0].stale_transcript);
    assert_eq!(deps.briefings.len(), 1);
    assert!(deps.briefings[0].stale_transcript);
    assert_eq!(deps.claims.len(), 1);
    assert!(deps.claims[0].stale_transcript);
    Ok(())
}

#[test]
fn report_bundle_roundtrip_redacts_secrets_verifies_offline_and_rejects_tampering() -> TestResult {
    let dir = tempfile::tempdir()?;
    let library = setup_populated_library(dir.path())?;

    // 1. Metadata-only finding bundle.
    let meta_out = dir.path().join("finding-bundle");
    let meta_manifest = export_finding(&library, "weather", "find-1", &meta_out, false)?;
    assert_eq!(meta_manifest.format, REPORT_BUNDLE_FORMAT);
    assert!(meta_manifest.redacted);
    assert!(!meta_manifest.catalog);
    let verified_meta = verify(&meta_out)?;
    assert_eq!(verified_meta.verified_files, 1);
    assert_eq!(verified_meta.verified_findings, 1);
    assert_eq!(verified_meta.verified_audio_files, 0);

    // 2. Briefing bundle WITH verified cited audio.
    let audio_out = dir.path().join("briefing-audio-bundle");
    let audio_manifest = export_monitor_briefing(&library, "weather", "brief-1", &audio_out, true)?;
    assert_eq!(audio_manifest.files.len(), 2);
    // Drop the library completely to prove verify() needs zero catalog or network.
    drop(library);
    let verified = verify(&audio_out)?;
    assert_eq!(verified.verified_files, 2);
    assert_eq!(verified.verified_findings, 1);
    assert_eq!(verified.verified_audio_files, 1);
    assert!(verified.verified_media_bytes > 0);

    // 3. Redaction check: zero secret URL paths/queries or local filesystem paths.
    let prov_text = fs::read_to_string(audio_out.join(PROVENANCE_FILE))?;
    let manifest_text = fs::read_to_string(audio_out.join(MANIFEST_FILE))?;
    for body in [&prov_text, &manifest_text] {
        assert!(!body.contains(URL_SECRET_CANARY), "URL secret leaked");
        assert!(!body.contains(PATH_SECRET_CANARY), "local path leaked");
    }
    assert!(prov_text.contains("https://radio.example"));
    assert!(prov_text.contains("stale_transcript"));

    // 4. Tamper detection: extra unmanifested file must fail.
    let extra = audio_out.join("extra.txt");
    fs::write(&extra, b"unlisted")?;
    assert!(verify(&audio_out).is_err());
    fs::remove_file(&extra)?;
    assert!(verify(&audio_out).is_ok());

    // 5. Tamper detection: flipping one audio byte must fail.
    let audio_rel = verified
        .manifest
        .files
        .iter()
        .find(|f| f.path.starts_with("media/"))
        .map(|f| f.path.clone())
        .ok_or("missing audio entry")?;
    let audio_file = audio_out.join(&audio_rel);
    let mut bytes = fs::read(&audio_file)?;
    bytes[0] ^= 0xff;
    fs::write(&audio_file, &bytes)?;
    assert!(verify(&audio_out).is_err());
    Ok(())
}

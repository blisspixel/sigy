//! Process recovery around live settlement commit boundaries for recognition and translation.
//!
//! Covers three boundaries for each pipeline:
//! - Before hold commit (pre-hold): process death may lose the in-memory drained outcome;
//!   no phantom publication appears and the platform recovery branch runs.
//! - After hold commit, before finish commit: restart recovers and publishes the exact held
//!   outcome once without a second worker execution, attempt, or charge.
//! - After finish commit, before caller observation: restart exposes the already committed
//!   result; repeated reads and idempotent replay do not duplicate cues, attempts, or charges.

use std::{
    future::pending,
    io::Write as _,
    path::Path,
    process::{Child, Command},
    time::Duration,
};

use tokio::sync::watch;

use super::{
    super::super::settlement::{SettlementBoundary, SettlementRendezvous},
    super::super::{Actor, RecognitionWorker, TranslationWorker},
    TestResult, actor, claimed, claimed_translation, succeeded,
};
use crate::{
    control::{self, AnalysisOperation, Operation, RecognitionView, actor::Worker},
    library::Library,
    translation::{TranslatedCue, TranslationOutcome, TranslationPairView, TranslationResult},
};

const HELPER: &str = "control::actor::analysis::tests::settlement_tests::restart_process::child";
const ROOT: &str = "SIGY_TEST_RESTART_LIBRARY";
const MODE: &str = "SIGY_TEST_RESTART_MODE";
const INVOCATIONS: &str = "worker-invocations.log";
const MARKER: &str = "boundary-reached";
const DEADLINE: Duration = Duration::from_secs(20);

/// Independently frozen expected public observation for recognition recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ExpectedRecognition {
    job_id: &'static str,
    recording_id: &'static str,
    analysis_revision: i64,
    revision: i64,
    attempt: u32,
    amount_usd: &'static str,
    invocations: usize,
    cues: Vec<(u32, u64, u64, &'static str)>,
}

/// Independently frozen expected public observation for translation recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ExpectedTranslation {
    job_id: &'static str,
    transcript_revision: i64,
    revision: i64,
    attempt: u32,
    amount_usd: &'static str,
    invocations: usize,
    pairs: Vec<(u32, u64, u64, &'static str, Option<&'static str>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ObservedRecognition {
    job_id: Option<String>,
    recording_id: String,
    analysis_revision: i64,
    revision: i64,
    attempt: u32,
    amount_usd: String,
    invocations: usize,
    cues: Vec<(u32, u64, u64, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ObservedTranslation {
    job_id: String,
    transcript_revision: i64,
    revision: i64,
    attempt: u32,
    amount_usd: String,
    invocations: usize,
    pairs: Vec<(u32, u64, u64, String, Option<String>)>,
}

fn expected_recognition() -> ExpectedRecognition {
    ExpectedRecognition {
        job_id: "asr",
        recording_id: "one",
        analysis_revision: 1,
        revision: 1,
        attempt: 1,
        amount_usd: "0.000000",
        invocations: 1,
        cues: vec![(0, 0, 1_000_000, "eau")],
    }
}

fn expected_translation() -> ExpectedTranslation {
    ExpectedTranslation {
        job_id: "mt",
        transcript_revision: 1,
        revision: 1,
        attempt: 1,
        amount_usd: "0.000000",
        invocations: 1,
        pairs: vec![(0, 0, 1_000_000, "eau", Some("water"))],
    }
}

fn verify_recognition(
    expected: &ExpectedRecognition,
    observed: &ObservedRecognition,
) -> std::result::Result<(), String> {
    if observed.job_id.as_deref() != Some(expected.job_id) {
        return Err(format!("job_id mismatch: {:?}", observed.job_id));
    }
    if observed.recording_id != expected.recording_id {
        return Err(format!("recording_id mismatch: {}", observed.recording_id));
    }
    if observed.analysis_revision != expected.analysis_revision {
        return Err(format!(
            "analysis_revision mismatch: {}",
            observed.analysis_revision
        ));
    }
    if observed.revision != expected.revision {
        return Err(format!("revision mismatch: {}", observed.revision));
    }
    if observed.attempt != expected.attempt {
        return Err(format!("attempt mismatch: {}", observed.attempt));
    }
    if observed.amount_usd != expected.amount_usd {
        return Err(format!("amount_usd mismatch: {}", observed.amount_usd));
    }
    if observed.invocations != expected.invocations {
        return Err(format!("invocations mismatch: {}", observed.invocations));
    }
    let expected_cues: Vec<(u32, u64, u64, String)> = expected
        .cues
        .iter()
        .map(|&(ordinal, start, end, script)| (ordinal, start, end, script.to_owned()))
        .collect();
    if observed.cues != expected_cues {
        return Err(format!("cues mismatch: {:?}", observed.cues));
    }
    Ok(())
}

fn verify_translation(
    expected: &ExpectedTranslation,
    observed: &ObservedTranslation,
) -> std::result::Result<(), String> {
    if observed.job_id != expected.job_id {
        return Err(format!("job_id mismatch: {}", observed.job_id));
    }
    if observed.transcript_revision != expected.transcript_revision {
        return Err(format!(
            "transcript_revision mismatch: {}",
            observed.transcript_revision
        ));
    }
    if observed.revision != expected.revision {
        return Err(format!("revision mismatch: {}", observed.revision));
    }
    if observed.attempt != expected.attempt {
        return Err(format!("attempt mismatch: {}", observed.attempt));
    }
    if observed.amount_usd != expected.amount_usd {
        return Err(format!("amount_usd mismatch: {}", observed.amount_usd));
    }
    if observed.invocations != expected.invocations {
        return Err(format!("invocations mismatch: {}", observed.invocations));
    }
    let expected_pairs: Vec<(u32, u64, u64, String, Option<String>)> = expected
        .pairs
        .iter()
        .map(|&(ordinal, start, end, orig, eng)| {
            (ordinal, start, end, orig.to_owned(), eng.map(str::to_owned))
        })
        .collect();
    if observed.pairs != expected_pairs {
        return Err(format!("pairs mismatch: {:?}", observed.pairs));
    }
    Ok(())
}

struct ServiceChild(Child);

impl ServiceChild {
    fn spawn(root: &Path, mode: &str) -> std::io::Result<Self> {
        Command::new(std::env::current_exe()?)
            .args(["--exact", HELPER, "--ignored"])
            .env(ROOT, root)
            .env(MODE, mode)
            .spawn()
            .map(Self)
    }

    async fn stop(mut self, root: &Path) -> TestResult {
        control::request(root, Operation::Stop {}).await?;
        let status = tokio::time::timeout(DEADLINE, async {
            loop {
                if let Some(status) = self.0.try_wait()? {
                    return Ok::<_, std::io::Error>(status);
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await??;
        assert!(status.success(), "service exit status: {status}");
        Ok(())
    }
}

impl Drop for ServiceChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn record_invocation(root: &Path, kind: &str) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join(INVOCATIONS))?;
    writeln!(file, "{kind}")?;
    file.sync_all()
}

fn invocation_count(root: &Path) -> std::io::Result<usize> {
    let text = std::fs::read_to_string(root.join(INVOCATIONS))?;
    Ok(text.lines().filter(|line| !line.is_empty()).count())
}

fn dummy_worker() -> Worker {
    let (stop, _rx) = watch::channel(false);
    Worker {
        stop,
        task: tokio::spawn(async {}),
    }
}

fn arm_rendezvous(actor: &mut Actor, root: &Path, boundary: SettlementBoundary) {
    actor.settlement_rendezvous = Some(SettlementRendezvous {
        boundary,
        marker: root.join(MARKER),
    });
}

fn drive_recognition_boundary(root: &Path, boundary: SettlementBoundary) -> TestResult {
    let (sender, _receiver) = tokio::sync::mpsc::channel(4);
    let mut actor = actor(root, &sender)?;
    let work = claimed(&mut actor)?;
    let generation = work.job.generation;
    let outcome = succeeded(&work)?;
    record_invocation(root, "recognition")?;
    actor.pool.recognition.insert(
        work.job.request.id.clone(),
        RecognitionWorker {
            generation,
            worker: dummy_worker(),
            work,
        },
    );
    arm_rendezvous(&mut actor, root, boundary);
    actor.finish_recognition("asr", generation, Ok(outcome))?;
    Err("expected process to park at recognition settlement boundary".into())
}

fn drive_translation_boundary(root: &Path, boundary: SettlementBoundary) -> TestResult {
    let (sender, _receiver) = tokio::sync::mpsc::channel(4);
    let mut actor = actor(root, &sender)?;
    let work = claimed_translation(&mut actor)?;
    let generation = work.job.generation;
    let outcome = TranslationOutcome::synthetic_fixture(
        &work.job,
        TranslationResult::Succeeded(vec![TranslatedCue {
            ordinal: 0,
            state: "translated".into(),
            english: Some("water".into()),
            reason: None,
        }]),
    );
    record_invocation(root, "translation")?;
    actor.pool.translation.insert(
        work.job.request.id.clone(),
        TranslationWorker {
            generation,
            worker: dummy_worker(),
            work,
        },
    );
    arm_rendezvous(&mut actor, root, boundary);
    actor.finish_translation("mt", generation, Ok(outcome))?;
    Err("expected process to park at translation settlement boundary".into())
}

#[tokio::test]
#[ignore = "child entry point for publication restart tests"]
async fn child() -> TestResult {
    let Some(root) = std::env::var_os(ROOT) else {
        // Coverage also runs ignored tests directly.
        return Ok(());
    };
    let root = std::path::PathBuf::from(root);
    let mode = std::env::var(MODE)?;
    match mode.as_str() {
        "rec-before-hold" => drive_recognition_boundary(&root, SettlementBoundary::BeforeHold),
        "rec-hold" => drive_recognition_boundary(&root, SettlementBoundary::AfterHoldBeforeFinish),
        "rec-finish" => drive_recognition_boundary(&root, SettlementBoundary::AfterFinishBeforeAck),
        "mt-before-hold" => drive_translation_boundary(&root, SettlementBoundary::BeforeHold),
        "mt-hold" => drive_translation_boundary(&root, SettlementBoundary::AfterHoldBeforeFinish),
        "mt-finish" => drive_translation_boundary(&root, SettlementBoundary::AfterFinishBeforeAck),
        "serve" => Ok(control::run(Library::open(&root, false)?, pending()).await?),
        _ => Err("unknown restart test mode".into()),
    }
}

#[tokio::test]
async fn recognition_pre_hold_death_drops_outcome_and_follows_platform_recovery() -> TestResult {
    let root = tempfile::tempdir()?;
    kill_at_boundary(root.path(), "rec-before-hold").await?;
    assert_eq!(invocation_count(root.path())?, 1);
    let mut service = ServiceChild::spawn(root.path(), "serve")?;
    let job = wait_for_recognition_job(root.path(), &mut service, |job| {
        if cfg!(windows) {
            job.attempt == 2 && matches!(job.state.as_str(), "queued" | "failed")
        } else {
            job.state == "interrupted" && job.reason.as_deref() == Some("service-restarted")
        }
    })
    .await?;
    assert_ne!(job.state, "succeeded");
    assert_eq!(job.amount_usd, "0.000000");
    if cfg!(windows) {
        assert_eq!(job.attempt, 2);
    } else {
        assert_eq!(job.attempt, 1);
        assert_eq!(job.reason.as_deref(), Some("service-restarted"));
    }
    let transcript = control::request(
        root.path(),
        Operation::Analysis {
            command: AnalysisOperation::Transcript {
                id: "pin".into(),
                revision: None,
                after: None,
            },
        },
    )
    .await?;
    assert!(matches!(
        transcript.recognition.as_deref(),
        Some(RecognitionView::Empty { id }) if id == "pin"
    ));
    assert_eq!(invocation_count(root.path())?, 1);
    service.stop(root.path()).await?;
    Ok(())
}

#[tokio::test]
async fn committed_recognition_hold_survives_process_death() -> TestResult {
    assert_recognition_survives("rec-hold").await
}

#[tokio::test]
async fn committed_recognition_finish_survives_process_death() -> TestResult {
    assert_recognition_survives("rec-finish").await
}

#[tokio::test]
async fn translation_pre_hold_death_drops_outcome_and_follows_platform_recovery() -> TestResult {
    let root = tempfile::tempdir()?;
    kill_at_boundary(root.path(), "mt-before-hold").await?;
    assert_eq!(invocation_count(root.path())?, 1);
    let mut service = ServiceChild::spawn(root.path(), "serve")?;
    let job = wait_for_translation_job(root.path(), &mut service, |job| {
        if cfg!(windows) {
            job.attempt == 2 && matches!(job.state.as_str(), "queued" | "failed")
        } else {
            job.state == "interrupted" && job.reason.as_deref() == Some("service-restarted")
        }
    })
    .await?;
    assert_ne!(job.state, "succeeded");
    assert_eq!(job.amount_usd, "0.000000");
    if cfg!(windows) {
        assert_eq!(job.attempt, 2);
    } else {
        assert_eq!(job.attempt, 1);
        assert_eq!(job.reason.as_deref(), Some("service-restarted"));
    }
    let translation = control::request(
        root.path(),
        Operation::Analysis {
            command: AnalysisOperation::Translation {
                id: "pin".into(),
                transcript_revision: Some(1),
                revision: None,
                target: None,
                after: None,
            },
        },
    )
    .await?;
    assert!(
        matches!(
            translation.recognition.as_deref(),
            Some(RecognitionView::Empty { id }) if id == "pin"
        ),
        "pre-hold translation must not publish: {:?}",
        translation.recognition
    );
    assert_eq!(invocation_count(root.path())?, 1);
    service.stop(root.path()).await?;
    Ok(())
}

#[tokio::test]
async fn committed_translation_hold_survives_process_death() -> TestResult {
    assert_translation_survives("mt-hold").await
}

#[tokio::test]
async fn committed_translation_finish_survives_process_death() -> TestResult {
    assert_translation_survives("mt-finish").await
}

#[test]
fn verifier_rejects_wrong_evidence_and_duplicate_publication() {
    let rec_expected = expected_recognition();
    let rec_valid = ObservedRecognition {
        job_id: Some("asr".into()),
        recording_id: "one".into(),
        analysis_revision: 1,
        revision: 1,
        attempt: 1,
        amount_usd: "0.000000".into(),
        invocations: 1,
        cues: vec![(0, 0, 1_000_000, "eau".into())],
    };
    assert!(verify_recognition(&rec_expected, &rec_valid).is_ok());

    let mut wrong_ref = rec_valid.clone();
    wrong_ref.recording_id = "two".into();
    assert!(verify_recognition(&rec_expected, &wrong_ref).is_err());

    let mut wrong_range = rec_valid.clone();
    wrong_range.cues[0].2 = 500_000;
    assert!(verify_recognition(&rec_expected, &wrong_range).is_err());

    let mut duplicate_cue = rec_valid.clone();
    duplicate_cue.cues.push((1, 0, 1_000_000, "eau".into()));
    assert!(verify_recognition(&rec_expected, &duplicate_cue).is_err());

    let mut extra_invocation = rec_valid.clone();
    extra_invocation.invocations = 2;
    assert!(verify_recognition(&rec_expected, &extra_invocation).is_err());

    let mut nonzero_charge = rec_valid;
    nonzero_charge.amount_usd = "0.000001".into();
    assert!(verify_recognition(&rec_expected, &nonzero_charge).is_err());

    let mt_expected = expected_translation();
    let mt_valid = ObservedTranslation {
        job_id: "mt".into(),
        transcript_revision: 1,
        revision: 1,
        attempt: 1,
        amount_usd: "0.000000".into(),
        invocations: 1,
        pairs: vec![(0, 0, 1_000_000, "eau".into(), Some("water".into()))],
    };
    assert!(verify_translation(&mt_expected, &mt_valid).is_ok());

    let mut wrong_english = mt_valid.clone();
    wrong_english.pairs[0].4 = Some("fire".into());
    assert!(verify_translation(&mt_expected, &wrong_english).is_err());

    let mut duplicate_revision = mt_valid.clone();
    duplicate_revision.revision = 2;
    assert!(verify_translation(&mt_expected, &duplicate_revision).is_err());

    let mut duplicate_attempt = mt_valid;
    duplicate_attempt.attempt = 2;
    assert!(verify_translation(&mt_expected, &duplicate_attempt).is_err());
}

async fn assert_recognition_survives(mode: &str) -> TestResult {
    let root = tempfile::tempdir()?;
    kill_at_boundary(root.path(), mode).await?;
    let mut service = ServiceChild::spawn(root.path(), "serve")?;
    let job =
        wait_for_recognition_job(root.path(), &mut service, |job| job.state == "succeeded").await?;
    let expected = expected_recognition();
    // Repeated public reads must observe the exact same single publication.
    for revision in [None, Some(1), Some(1)] {
        let snapshot = control::request(
            root.path(),
            Operation::Analysis {
                command: AnalysisOperation::Transcript {
                    id: "pin".into(),
                    revision,
                    after: None,
                },
            },
        )
        .await?;
        let Some(RecognitionView::Transcript { page }) = snapshot.recognition.as_deref() else {
            return Err("recovered transcript missing".into());
        };
        assert_eq!(page.transcript.job_generation, Some(job.generation));
        assert_eq!(page.next_after_ordinal, None);
        let observed = ObservedRecognition {
            job_id: page.transcript.job_id.clone(),
            recording_id: page.transcript.recording_id.clone(),
            analysis_revision: page.transcript.analysis_revision,
            revision: page.transcript.revision,
            attempt: job.attempt,
            amount_usd: page.transcript.amount_usd.clone(),
            invocations: invocation_count(root.path())?,
            cues: page
                .cues
                .iter()
                .map(|cue| (cue.ordinal, cue.start_us, cue.end_us, cue.script.clone()))
                .collect(),
        };
        verify_recognition(&expected, &observed)?;
    }
    service.stop(root.path()).await?;
    let reopened = Library::open(root.path(), false)?;
    assert_eq!(reopened.store().completion_hold_count()?, 0);
    assert_eq!(reopened.store().ended_attempts("analysis", "asr")?, []);
    Ok(())
}

async fn assert_translation_survives(mode: &str) -> TestResult {
    let root = tempfile::tempdir()?;
    kill_at_boundary(root.path(), mode).await?;
    let mut service = ServiceChild::spawn(root.path(), "serve")?;
    let job =
        wait_for_translation_job(root.path(), &mut service, |job| job.state == "succeeded").await?;
    let expected = expected_translation();
    // Idempotent replay of the already committed translation job must not duplicate publication.
    let replay = control::request(
        root.path(),
        Operation::Analysis {
            command: AnalysisOperation::Translate {
                id: "mt".into(),
                input: "pin".into(),
                transcript_revision: Some(1),
                profile: "slot-mt".into(),
                target: None,
            },
        },
    )
    .await?;
    assert!(matches!(
        replay.recognition.as_deref(),
        Some(RecognitionView::TranslationJob { job: replayed })
            if replayed.state == "succeeded" && replayed.attempt == 1
    ));
    for revision in [None, Some(1)] {
        let snapshot = control::request(
            root.path(),
            Operation::Analysis {
                command: AnalysisOperation::Translation {
                    id: "pin".into(),
                    transcript_revision: Some(1),
                    revision,
                    target: None,
                    after: None,
                },
            },
        )
        .await?;
        let Some(RecognitionView::Translation { page }) = snapshot.recognition.as_deref() else {
            return Err("recovered translation missing".into());
        };
        assert_eq!(page.cue_count, 1);
        assert_eq!(page.translated_count, 1);
        assert_eq!(page.next_after_ordinal, None);
        let observed = ObservedTranslation {
            job_id: page.job_id.clone(),
            transcript_revision: page.transcript_revision,
            revision: page.revision,
            attempt: job.attempt,
            amount_usd: page.amount_usd.clone(),
            invocations: invocation_count(root.path())?,
            pairs: page
                .pairs
                .iter()
                .map(|pair: &TranslationPairView| {
                    (
                        pair.ordinal,
                        pair.start_us,
                        pair.end_us,
                        pair.original.clone(),
                        pair.english.clone(),
                    )
                })
                .collect(),
        };
        verify_translation(&expected, &observed)?;
    }
    service.stop(root.path()).await?;
    let reopened = Library::open(root.path(), false)?;
    assert_eq!(reopened.store().completion_hold_count()?, 0);
    assert_eq!(reopened.store().ended_attempts("translation", "mt")?, []);
    Ok(())
}

async fn kill_at_boundary(root: &Path, mode: &str) -> TestResult {
    let mut writer = ServiceChild::spawn(root, mode)?;
    tokio::time::timeout(DEADLINE, async {
        while !root.join(MARKER).exists() {
            if let Some(status) = writer.0.try_wait()? {
                return Err(std::io::Error::other(format!(
                    "publication child exited before boundary: {status}"
                )));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    })
    .await??;
    writer.0.kill()?;
    assert!(!writer.0.wait()?.success());
    Ok(())
}

async fn wait_for_recognition_job<F>(
    root: &Path,
    service: &mut ServiceChild,
    predicate: F,
) -> std::result::Result<crate::recognition::LocalAsrJob, Box<dyn std::error::Error>>
where
    F: Fn(&crate::recognition::LocalAsrJob) -> bool,
{
    let job = tokio::time::timeout(DEADLINE, async {
        loop {
            if let Some(status) = service.0.try_wait()? {
                return Err(std::io::Error::other(format!(
                    "recovery service exited: {status}"
                )));
            }
            let operation = Operation::Analysis {
                command: AnalysisOperation::Job { id: "asr".into() },
            };
            if let Ok(snapshot) = control::request(root, operation).await
                && let Some(RecognitionView::Job { job }) = snapshot.recognition.as_deref()
                && predicate(job)
            {
                return Ok(job.clone());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    Ok(job)
}

async fn wait_for_translation_job<F>(
    root: &Path,
    service: &mut ServiceChild,
    predicate: F,
) -> std::result::Result<crate::translation::TranslationJob, Box<dyn std::error::Error>>
where
    F: Fn(&crate::translation::TranslationJob) -> bool,
{
    let job = tokio::time::timeout(DEADLINE, async {
        loop {
            if let Some(status) = service.0.try_wait()? {
                return Err(std::io::Error::other(format!(
                    "recovery service exited: {status}"
                )));
            }
            let operation = Operation::Analysis {
                command: AnalysisOperation::Job { id: "mt".into() },
            };
            if let Ok(snapshot) = control::request(root, operation).await
                && let Some(RecognitionView::TranslationJob { job }) =
                    snapshot.recognition.as_deref()
                && predicate(job)
            {
                return Ok(job.clone());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    Ok(job)
}

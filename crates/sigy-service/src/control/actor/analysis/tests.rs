use std::{
    collections::HashMap,
    path::Path,
    time::{Duration, Instant},
};

use tokio::sync::{mpsc, oneshot, watch};

use super::super::{Actor, Message, dispatch};
use crate::{
    Error, Result,
    control::{AnalysisOperation, Operation, playback::PlaySessions},
    library::Library,
    sources::{HttpHop, HttpSource, NetworkScope, http::HttpAcquirer},
    storage::dvr::{Publication, Retention, hex},
};
use sha2::{Digest, Sha256};

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

#[path = "tests/signal_tests.rs"]
mod signal_tests;

#[path = "tests/monitor_admission_tests.rs"]
mod monitor_admission_tests;
#[path = "tests/retained_tests.rs"]
mod retained_tests;
#[path = "tests/schedule_launch_tests.rs"]
mod schedule_launch_tests;
#[path = "tests/settlement_tests.rs"]
mod settlement_tests;
#[path = "tests/task_processing_tests.rs"]
mod task_processing_tests;
#[path = "tests/task_tests.rs"]
mod task_tests;

fn actor(root: &Path, sender: &mpsc::Sender<Message>) -> Result<Actor> {
    let mut library = Library::open(root, true)?;
    let executable = std::env::current_exe()?;
    library.store_mut().configure_dvr(
        10_000,
        64 * 1024 * 1024,
        14,
        executable.to_str().ok_or(Error::StorageIntegrity)?,
    )?;
    library.store_mut().register_source(
        "radio:v1",
        &HttpSource::new(
            "Fixture",
            "https://example.com/audio",
            NetworkScope::PublicInternet {},
        )?,
    )?;
    let bytes = b"checksum fixture, not decoded speech";
    let job = library
        .store_mut()
        .admit_recording("one", "radio:v1", 60, 600, Retention::Temporary, false)?
        .ok_or(Error::StorageIntegrity)?;
    library.store_mut().publish_recording(
        &job.version,
        &Publication {
            bytes: bytes.len() as u64,
            sha256: hex(&Sha256::digest(bytes)),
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
    let recording = library.store().recording("one")?;
    crate::recordings::checked_directory(library.directory(), true)?;
    std::fs::write(
        crate::recordings::media_path(library.directory(), &recording.intervals[0].object_key)?,
        bytes,
    )?;
    library.store_mut().admit_analysis("pin", "one", false, 1)?;
    library.store_mut().publish_analysis("pin", 1)?;
    let diag_dir = library.directory().to_path_buf();
    Ok(Actor {
        library,
        runtime: tokio::runtime::Handle::current(),
        sender: sender.downgrade(),
        workers: HashMap::new(),
        directory_worker: None,
        playlist_worker: None,
        click_worker: None,
        podcast_worker: None,
        text_worker: None,
        news_worker: None,
        news_translation_worker: None,
        validation_worker: None,
        planner_worker: None,
        diagnostics: crate::diagnostics::DiagnosticSink::new(diag_dir),
        pool: super::Pool::new("local-test".into()),
        listen_workers: HashMap::new(),
        retained_workers: HashMap::new(),
        playback: PlaySessions::default(),
        events: crate::control::events::EventHub::new().0,
        acquirer: HttpAcquirer::default(),
        next_monitor_pass_ms: 0,
        task_cursor: None,
        task_processing: super::super::task::ProcessingPass::default(),
        settlement_clock: super::settlement::SettlementClock::system(),
        unrecorded_evidence_failures: std::collections::BTreeMap::new(),
        settlement_override: None,
        evidence_override: None,
        evidence_fallback_override: None,
        settlement_rendezvous: None,
        settlement_attempts: 0,
        evidence_attempts: 0,
    })
}

async fn completion(
    receiver: &mut mpsc::Receiver<Message>,
) -> std::result::Result<Message, Box<dyn std::error::Error>> {
    Ok(
        tokio::time::timeout(Duration::from_secs(5), receiver.recv())
            .await?
            .ok_or("worker did not deliver completion")?,
    )
}

fn deliver(actor: &mut Actor, message: Message) -> (bool, bool) {
    let (stopping, _) = watch::channel(false);
    let mut stopped = false;
    let mut shutdown = false;
    dispatch(
        actor,
        message,
        &stopping,
        &mut stopped,
        &mut shutdown,
        Instant::now(),
    );
    (stopped, *stopping.borrow())
}

#[tokio::test]
async fn stale_completion_cannot_clear_the_worker_and_replay_does_not_dispatch() -> TestResult {
    let root = tempfile::tempdir()?;
    let (sender, mut receiver) = mpsc::channel(8);
    let mut actor = actor(root.path(), &sender)?;
    actor.start_verification("verify", "pin", 1)?;
    assert!(!actor.idle());
    actor.finish_verification("verify", 2, Err(Error::Analysis("cancelled")))?;
    actor.finish_verification("other", 1, Err(Error::Analysis("cancelled")))?;
    assert_eq!(actor.pool.verification.len(), 1);
    actor.start_verification("verify", "pin", 1)?;
    // A second job on the same lineage queues behind the first instead of being refused.
    actor.start_verification("second", "pin", 1)?;
    assert_eq!(actor.pool.verification.len(), 1);
    assert_eq!(
        actor.library.store().analysis_job("second")?.state,
        "queued"
    );
    // A catalog read still works while the blocking checksum worker owns its slot.
    assert!(
        actor
            .apply(Operation::Analysis {
                command: AnalysisOperation::Show { id: "pin".into() }
            })?
            .analysis
            .is_some()
    );
    let message = completion(&mut receiver).await?;
    assert_eq!(deliver(&mut actor, message), (false, false));
    assert_eq!(
        actor.library.store().analysis_job("verify")?.state,
        "verified"
    );
    // Finishing the first job started the queued one.
    assert_eq!(
        actor.library.store().analysis_job("second")?.state,
        "running"
    );
    let message = completion(&mut receiver).await?;
    assert_eq!(deliver(&mut actor, message), (false, false));
    assert!(actor.idle());
    assert_eq!(
        actor.library.store().analysis_job("second")?.state,
        "verified"
    );
    actor.start_verification("verify", "pin", 1)?;
    assert!(actor.idle());
    assert!(receiver.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn accepted_cancel_is_durable_until_actual_completion() -> TestResult {
    let root = tempfile::tempdir()?;
    let (sender, mut receiver) = mpsc::channel(8);
    let mut actor = actor(root.path(), &sender)?;
    actor.start_verification("verify", "pin", 1)?;
    actor.cancel_verification("verify", 1)?;
    assert!(!actor.idle());
    assert_eq!(
        actor.library.store().analysis_job("verify")?.state,
        "cancelling"
    );
    assert!(
        actor
            .library
            .store_mut()
            .begin_delete("one", false)
            .is_err()
    );
    let message = completion(&mut receiver).await?;
    assert_eq!(deliver(&mut actor, message), (false, false));
    assert!(actor.idle());
    assert_eq!(
        actor.library.store().analysis_job("verify")?.state,
        "cancelled"
    );
    Ok(())
}

#[tokio::test]
async fn failed_spawn_compensates_the_admitted_lease() -> TestResult {
    let root = tempfile::tempdir()?;
    let (sender, _receiver) = mpsc::channel(8);
    let mut actor = actor(root.path(), &sender)?;
    drop(sender);
    assert!(matches!(
        actor.start_verification("verify", "pin", 1),
        Err(Error::ServiceStopped)
    ));
    let job = actor.library.store().analysis_job("verify")?;
    assert_eq!(job.state, "failed");
    assert_eq!(job.reason.as_deref(), Some("worker-start-failed"));
    assert!(actor.idle());
    Ok(())
}

#[tokio::test]
async fn terminal_commit_failure_stops_admission_and_drains_shutdown() -> TestResult {
    let root = tempfile::tempdir()?;
    let (sender, mut receiver) = mpsc::channel(8);
    let mut actor = actor(root.path(), &sender)?;
    let fault = rusqlite::Connection::open(root.path().join("catalog.sqlite3"))?;
    fault.execute_batch(
        "CREATE TRIGGER reject_finish BEFORE UPDATE ON analysis_jobs
        WHEN NEW.state = 'verified' BEGIN SELECT RAISE(ABORT, 'injected terminal failure'); END;",
    )?;
    actor.start_verification("verify", "pin", 1)?;
    let message = completion(&mut receiver).await?;
    assert_eq!(deliver(&mut actor, message), (true, true));
    assert!(actor.idle());
    assert_eq!(
        actor.library.store().analysis_job("verify")?.state,
        "running"
    );
    assert!(
        actor
            .library
            .store_mut()
            .begin_delete("one", false)
            .is_err()
    );
    let (reply, response) = oneshot::channel();
    let (stopping, _) = watch::channel(false);
    let mut stopped = true;
    let mut shutdown = false;
    dispatch(
        &mut actor,
        Message::Request {
            operation: Operation::Analysis {
                command: AnalysisOperation::Verify {
                    id: "second".into(),
                    input: "pin".into(),
                    revision: 1,
                },
            },
            reply,
        },
        &stopping,
        &mut stopped,
        &mut shutdown,
        Instant::now(),
    );
    assert!(response.await?.result.is_err());
    dispatch(
        &mut actor,
        Message::Shutdown,
        &stopping,
        &mut stopped,
        &mut shutdown,
        Instant::now(),
    );
    assert!(shutdown && actor.idle());
    fault.execute_batch("DROP TRIGGER reject_finish;")?;
    drop(fault);
    drop(actor);
    let mut reopened = Library::open(root.path(), false)?;
    reopened.store_mut().recover_analysis_jobs()?;
    // Zero-cost local work returns to the queue under a new generation and attempt.
    let job = reopened.store().analysis_job("verify")?;
    assert_eq!(job.state, "queued");
    assert_eq!((job.generation, job.attempt), (2, 2));
    assert_eq!(
        reopened.store().ended_attempts("analysis", "verify")?,
        vec![(1, 1)]
    );
    assert!(
        reopened
            .store_mut()
            .admit_verification("verify", "pin", 1, 2)?
            .1
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn five_queued_jobs_run_one_at_a_time_in_admission_order() -> TestResult {
    let root = tempfile::tempdir()?;
    let (sender, mut receiver) = mpsc::channel(8);
    let mut actor = actor(root.path(), &sender)?;
    let names = ["v1", "v2", "v3", "v4", "v5"];
    for (index, name) in names.iter().enumerate() {
        let pin = format!("pin-{index}");
        actor
            .library
            .store_mut()
            .admit_analysis(&pin, "one", false, 1)?;
        actor.library.store_mut().publish_analysis(&pin, 1)?;
        actor.start_verification(name, &pin, 1)?;
    }
    let mut finished = Vec::new();
    for _ in names {
        let running: Vec<String> = names
            .iter()
            .filter(|name| {
                actor
                    .library
                    .store()
                    .analysis_job(name)
                    .is_ok_and(|job| job.state == "running")
            })
            .map(|name| (*name).to_owned())
            .collect();
        assert_eq!(running.len(), 1, "{running:?}");
        assert_eq!(actor.pool.verification.len(), 1);
        finished.push(running[0].clone());
        let message = completion(&mut receiver).await?;
        assert_eq!(deliver(&mut actor, message), (false, false));
    }
    assert_eq!(finished, names);
    assert!(actor.idle());
    let mut previous = 0;
    for name in names {
        let job = actor.library.store().analysis_job(name)?;
        assert_eq!(job.state, "verified");
        let started = job.started_ms.ok_or("started")?;
        assert!(
            started >= previous,
            "{name} started before its predecessor ended"
        );
        previous = job.finished_ms.ok_or("finished")?;
    }
    Ok(())
}

#[tokio::test]
async fn a_queued_job_cancels_at_once_and_never_starts() -> TestResult {
    let root = tempfile::tempdir()?;
    let (sender, mut receiver) = mpsc::channel(8);
    let mut actor = actor(root.path(), &sender)?;
    actor.start_verification("first", "pin", 1)?;
    actor.start_verification("waiting", "pin", 1)?;
    assert!(matches!(
        actor.cancel_verification("waiting", 2),
        Err(Error::Analysis("stale-worker"))
    ));
    actor.cancel_verification("waiting", 1)?;
    let job = actor.library.store().analysis_job("waiting")?;
    assert_eq!(job.state, "cancelled");
    assert!(job.started_ms.is_none());
    let message = completion(&mut receiver).await?;
    assert_eq!(deliver(&mut actor, message), (false, false));
    assert!(actor.idle());
    assert!(receiver.try_recv().is_err());
    Ok(())
}

fn recognition_profile() -> Result<crate::recognition::RecognitionProfile> {
    let root = std::env::temp_dir();
    let mut profile = crate::recognition::RecognitionProfile {
        id: "asr".into(),
        engine: crate::recognition::WHISPER_CPP_CLI.into(),
        runtime_dir: root.join("sigy-absent-runtime").display().to_string(),
        executable: "whisper-cli.exe".into(),
        runtime_sha256: "1".repeat(64),
        runtime_files: 3,
        runtime_bytes: 300,
        model_path: root.join("sigy-absent-model.bin").display().to_string(),
        model_sha256: "2".repeat(64),
        model_bytes: 1000,
        vad_path: root.join("sigy-absent-vad.bin").display().to_string(),
        vad_sha256: "3".repeat(64),
        vad_bytes: 10,
        threads: 1,
        memory_bytes: 1 << 30,
        deadline_ms: 60_000,
        profile_sha256: String::new(),
    };
    profile.profile_sha256 = profile.identity()?;
    Ok(profile)
}

fn monitor_spec(recognition: Option<&str>) -> crate::monitor::MonitorSpec {
    crate::monitor::MonitorSpec {
        name: "Fixture".into(),
        goal: "Follow the fixture station.".into(),
        terms: vec![crate::monitor::MonitorTerm {
            language: "und".into(),
            text: "fixture".into(),
        }],
        sources: vec!["radio:v1".into()],
        candidate_sources: Vec::new(),
        schedules: Vec::new(),
        daily_audio_seconds: 3600,
        total_audio_seconds: 7200,
        recognition_profile: recognition.map(str::to_owned),
        translation_profile: None,
        translation_target: None,
        capture: None,
    }
}

fn count(actor: &Actor, sql: &str) -> Result<u32> {
    crate::storage::monitors::count_for_tests(actor.library.store(), sql)
}

#[tokio::test]
async fn a_monitor_pass_queues_one_shared_recognition_and_repeats_nothing() -> TestResult {
    let root = tempfile::tempdir()?;
    let (sender, _receiver) = mpsc::channel(8);
    let mut actor = actor(root.path(), &sender)?;
    let profile = recognition_profile()?;
    actor
        .library
        .store_mut()
        .add_recognition_profile(&profile, 1)?;
    // Without a recognition profile a monitor takes no steps.
    actor
        .library
        .store_mut()
        .create_monitor("idle", &monitor_spec(None), 1)?;
    actor.reconcile_monitors()?;
    assert_eq!(count(&actor, "SELECT count(*) FROM monitor_steps")?, 0);

    actor
        .library
        .store_mut()
        .create_monitor("a", &monitor_spec(Some("asr")), 1)?;
    actor
        .library
        .store_mut()
        .create_monitor("b", &monitor_spec(Some("asr")), 1)?;
    // Passes are throttled; this one follows immediately.
    actor.reconcile_monitors()?;
    assert_eq!(count(&actor, "SELECT count(*) FROM monitor_steps")?, 0);
    actor.next_monitor_pass_ms = 0;
    actor.reconcile_monitors()?;
    let job = crate::monitor::pipeline::recognition_job_id("one", &profile.profile_sha256);
    let pin = crate::monitor::pipeline::pin_id("one");
    assert_eq!(
        count(
            &actor,
            "SELECT count(*) FROM monitor_steps WHERE stage = 'recognition' AND decision = 'queued'"
        )?,
        2
    );
    assert_eq!(
        count(
            &actor,
            "SELECT count(*) FROM analysis_jobs WHERE kind = 'local_asr'"
        )?,
        1
    );
    assert_eq!(
        actor
            .library
            .store()
            .local_asr_job(&job)?
            .request
            .analysis_id,
        pin
    );
    for monitor in ["a", "b"] {
        let view = actor.library.store().monitor(monitor)?;
        assert_eq!(view.processing.used_total_us, 1_000_000, "{monitor}");
    }
    // A later pass is level-triggered and finds nothing missing.
    actor.next_monitor_pass_ms = 0;
    actor.reconcile_monitors()?;
    assert_eq!(count(&actor, "SELECT count(*) FROM monitor_steps")?, 2);
    assert_eq!(
        count(
            &actor,
            "SELECT count(*) FROM analysis_jobs WHERE kind = 'local_asr'"
        )?,
        1
    );
    // A pause stops new steps; nothing already queued is undone.
    actor.library.store_mut().propose_monitor_action(
        "a",
        "pause",
        crate::monitor::ActionOrigin::User,
        &crate::monitor::Proposal::Pause,
        2,
    )?;
    let facts = actor
        .library
        .store()
        .monitor_facts("a", crate::storage::now_ms()?)?;
    assert_eq!(
        crate::monitor::pipeline::plan(&facts).1,
        crate::monitor::pipeline::Hold::Paused
    );
    Ok(())
}

#[test]
fn host_resource_deferral_preserves_fair_turn_and_wakes_on_release() -> TestResult {
    use crate::storage::resources::{
        CAPTURE_CPU_MILLI, CAPTURE_MEMORY_BYTES, HostResourcePolicy, LISTEN_MEMORY_BYTES,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let _entered = runtime.enter();
    let root = tempfile::tempdir()?;
    let (sender, mut receiver) = mpsc::channel(16);
    let mut actor = actor(root.path(), &sender)?;
    actor.library.store_mut().register_source(
        "radio:listen",
        &HttpSource::new(
            "Listen",
            "https://example.com/listen",
            NetworkScope::PublicInternet {},
        )?,
    )?;

    // Allow exactly one listen in non-capture headroom while keeping 2 capture slots reserved.
    let tight = HostResourcePolicy {
        max_memory_bytes: 2 * CAPTURE_MEMORY_BYTES + LISTEN_MEMORY_BYTES,
        max_cpu_milli: 2 * CAPTURE_CPU_MILLI + 500,
        max_worker_slots: 3,
        max_device_slots: 1,
        capture_headroom_memory_bytes: 2 * CAPTURE_MEMORY_BYTES,
        capture_headroom_cpu_milli: 2 * CAPTURE_CPU_MILLI,
        capture_headroom_worker_slots: 2,
    };
    actor.library.store_mut().configure_host_resources(&tight)?;

    // Hold the sole non-capture slot with an active listen.
    assert!(
        actor
            .library
            .store_mut()
            .begin_listen("hold-listen", "radio:listen")?
    );

    // Enqueue a verification job: schedule must defer cleanly without losing the job or failing.
    actor.library.store_mut().enqueue_verification(
        "v-deferred",
        "pin",
        1,
        crate::storage::now_ms()?,
    )?;
    actor.schedule()?;
    assert_eq!(
        actor.library.store().analysis_job("v-deferred")?.state,
        "queued"
    );
    assert!(actor.pool.verification.is_empty());

    // Completing the listen frees non-capture headroom and immediately wakes the deferred job.
    actor.finish_listen("hold-listen", Ok("wav".into()))?;
    assert_eq!(
        actor.library.store().analysis_job("v-deferred")?.state,
        "running"
    );
    assert!(actor.pool.verification.contains_key("v-deferred"));

    // Drain the verification worker cleanly to completion.
    let (stopping, _) = watch::channel(false);
    let mut stopped = false;
    let mut shutdown = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !actor.pool.is_empty() && Instant::now() < deadline {
        if let Ok(Some(message)) = runtime.block_on(async {
            tokio::time::timeout(Duration::from_millis(50), receiver.recv()).await
        }) {
            dispatch(
                &mut actor,
                message,
                &stopping,
                &mut stopped,
                &mut shutdown,
                Instant::now(),
            );
        }
    }
    assert_eq!(
        actor.library.store().analysis_job("v-deferred")?.state,
        "verified"
    );
    assert_eq!(
        actor.library.store().host_resource_summary()?.active_claims,
        0
    );
    Ok(())
}

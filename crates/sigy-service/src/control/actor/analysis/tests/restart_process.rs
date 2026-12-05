//! Process recovery around synthetic recognition and translation publication commits.

use std::{
    future::pending,
    path::Path,
    process::{Child, Command},
    time::Duration,
};

use super::{Step, TestResult, actor, claimed, claimed_translation, succeeded};
use crate::{
    control::{self, AnalysisOperation, Operation, RecognitionView},
    library::Library,
    translation::{TranslatedCue, TranslationOutcome, TranslationResult},
};

const HELPER: &str = "control::actor::analysis::tests::settlement_tests::restart_process::child";
const ROOT: &str = "SIGY_TEST_RESTART_LIBRARY";
const MODE: &str = "SIGY_TEST_RESTART_MODE";
const DEADLINE: Duration = Duration::from_secs(20);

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
}

impl Drop for ServiceChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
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
        "translation-hold" => {
            let (sender, _receiver) = tokio::sync::mpsc::channel(4);
            let mut actor = actor(&root, &sender)?;
            let work = claimed_translation(&mut actor)?;
            let outcome = TranslationOutcome::synthetic_fixture(
                &work.job,
                TranslationResult::Succeeded(vec![TranslatedCue {
                    ordinal: 0,
                    state: "translated".into(),
                    english: Some("water".into()),
                    reason: None,
                }]),
            );
            actor
                .library
                .store_mut()
                .put_translation_hold(&work, &outcome)?;
            std::fs::File::create_new(root.join("boundary-reached"))?;
            pending::<()>().await;
            Ok(())
        }
        "before-hold" | "hold" | "finish" => {
            let (sender, _receiver) = tokio::sync::mpsc::channel(4);
            let mut actor = actor(&root, &sender)?;
            let work = claimed(&mut actor)?;
            let outcome = succeeded(&work)?;
            match mode.as_str() {
                "hold" => actor
                    .library
                    .store_mut()
                    .put_recognition_hold(&work, &outcome)?,
                "finish" => {
                    assert_eq!(actor.park_recognition(work, outcome)?, Step::Committed);
                    assert_eq!(actor.library.store().completion_hold_count()?, 0);
                }
                _ => {
                    assert_eq!(actor.library.store().completion_hold_count()?, 0);
                    std::fs::File::create_new(root.join("boundary-reached"))?;
                    pending::<()>().await;
                    drop(outcome);
                    return Ok(());
                }
            }
            std::fs::File::create_new(root.join("boundary-reached"))?;
            pending::<()>().await;
            Ok(())
        }
        "serve" => Ok(control::run(Library::open(&root, false)?, pending()).await?),
        _ => Err("unknown restart test mode".into()),
    }
}

#[tokio::test]
async fn committed_hold_survives_process_death() -> TestResult {
    assert_recognition_survives("hold").await
}

#[tokio::test]
async fn committed_finish_survives_process_death() -> TestResult {
    assert_recognition_survives("finish").await
}

#[tokio::test]
async fn committed_translation_hold_survives_process_death() -> TestResult {
    let root = tempfile::tempdir()?;
    kill_at_boundary(root.path(), "translation-hold").await?;
    let mut service = ServiceChild::spawn(root.path(), "serve")?;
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
            if let Ok(snapshot) = control::request(root.path(), operation).await
                && let Some(RecognitionView::TranslationJob { job }) =
                    snapshot.recognition.as_deref()
                && job.state == "succeeded"
            {
                return Ok(job.clone());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    assert_eq!(job.attempt, 1);
    assert_eq!(job.amount_usd, "0.000000");
    let snapshot = control::request(
        root.path(),
        Operation::Analysis {
            command: AnalysisOperation::Translation {
                id: "pin".into(),
                transcript_revision: Some(1),
                revision: None,
                after: None,
            },
        },
    )
    .await?;
    let Some(RecognitionView::Translation { page }) = snapshot.recognition.as_deref() else {
        return Err("recovered translation missing".into());
    };
    assert_eq!(
        (
            page.transcript_revision,
            page.revision,
            page.job_id.as_str()
        ),
        (1, 1, "mt")
    );
    assert_eq!(
        (
            page.cue_count,
            page.translated_count,
            page.next_after_ordinal
        ),
        (1, 1, None)
    );
    assert_eq!(page.amount_usd, "0.000000");
    let [pair] = page.pairs.as_slice() else {
        return Err("expected one recovered translation pair".into());
    };
    assert_eq!(
        (pair.ordinal, pair.start_us, pair.end_us),
        (0, 0, 1_000_000)
    );
    assert_eq!(
        (pair.original.as_str(), pair.english.as_deref()),
        ("eau", Some("water"))
    );
    control::request(root.path(), Operation::Stop {}).await?;
    Ok(())
}

#[tokio::test]
async fn death_before_hold_does_not_publish_the_outcome() -> TestResult {
    let root = tempfile::tempdir()?;
    kill_at_boundary(root.path(), "before-hold").await?;
    let _service = ServiceChild::spawn(root.path(), "serve")?;
    let snapshot = tokio::time::timeout(DEADLINE, async {
        loop {
            let operation = Operation::Analysis {
                command: AnalysisOperation::Transcript {
                    id: "pin".into(),
                    revision: None,
                    after: None,
                },
            };
            if let Ok(snapshot) = control::request(root.path(), operation).await {
                break snapshot;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert!(matches!(
        snapshot.recognition.as_deref(),
        Some(RecognitionView::Empty { id }) if id == "pin"
    ));
    control::request(root.path(), Operation::Stop {}).await?;
    Ok(())
}

async fn assert_recognition_survives(mode: &str) -> TestResult {
    let root = tempfile::tempdir()?;
    kill_at_boundary(root.path(), mode).await?;
    assert_published(root.path()).await
}

async fn kill_at_boundary(root: &Path, mode: &str) -> TestResult {
    let mut writer = ServiceChild::spawn(root, mode)?;
    tokio::time::timeout(DEADLINE, async {
        while !root.join("boundary-reached").exists() {
            if let Some(status) = writer.0.try_wait()? {
                return Err(std::io::Error::other(format!(
                    "publication child exited: {status}"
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

async fn assert_published(root: &Path) -> TestResult {
    let mut service = ServiceChild::spawn(root, "serve")?;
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
                && job.state == "succeeded"
            {
                return Ok(job.clone());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    assert_eq!(job.attempt, 1);
    for revision in [None, Some(1)] {
        let snapshot = control::request(
            root,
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
        assert_eq!(page.transcript.revision, 1);
        assert_eq!(page.transcript.recording_id, "one");
        assert_eq!(page.transcript.analysis_revision, 1);
        assert_eq!(page.transcript.job_id.as_deref(), Some("asr"));
        assert_eq!(page.transcript.job_generation, Some(job.generation));
        assert_eq!(page.transcript.amount_usd, "0.000000");
        assert_eq!(page.cues.len(), 1);
        let cue = &page.cues[0];
        assert_eq!(
            (cue.ordinal, cue.start_us, cue.end_us, cue.script.as_str()),
            (0, 0, 1_000_000, "eau")
        );
        assert_eq!(page.next_after_ordinal, None);
    }
    control::request(root, Operation::Stop {}).await?;
    Ok(())
}

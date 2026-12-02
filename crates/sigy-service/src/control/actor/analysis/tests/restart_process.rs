//! Process recovery of a committed synthetic recognition hold.

use std::{
    future::pending,
    path::Path,
    process::{Child, Command},
    time::Duration,
};

use super::{TestResult, actor, claimed, succeeded};
use crate::{
    control::{self, AnalysisOperation, Operation, RecognitionView},
    library::Library,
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
#[ignore = "child entry point for committed_hold_survives_process_death"]
async fn child() -> TestResult {
    let Some(root) = std::env::var_os(ROOT) else {
        // Coverage also runs ignored tests directly.
        return Ok(());
    };
    let root = std::path::PathBuf::from(root);
    match std::env::var(MODE)?.as_str() {
        "hold" => {
            let (sender, _receiver) = tokio::sync::mpsc::channel(4);
            let mut actor = actor(&root, &sender)?;
            let work = claimed(&mut actor)?;
            let outcome = succeeded(&work)?;
            actor
                .library
                .store_mut()
                .put_recognition_hold(&work, &outcome)?;
            std::fs::File::create_new(root.join("hold-committed"))?;
            pending::<()>().await;
            Ok(())
        }
        "serve" => Ok(control::run(Library::open(&root, false)?, pending()).await?),
        _ => Err("unknown restart test mode".into()),
    }
}

#[tokio::test]
async fn committed_hold_survives_process_death() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut writer = ServiceChild::spawn(root.path(), "hold")?;
    tokio::time::timeout(DEADLINE, async {
        while !root.path().join("hold-committed").exists() {
            if let Some(status) = writer.0.try_wait()? {
                return Err(std::io::Error::other(format!(
                    "hold child exited: {status}"
                )));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    })
    .await??;
    writer.0.kill()?;
    assert!(!writer.0.wait()?.success());
    let mut service = ServiceChild::spawn(root.path(), "serve")?;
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
            if let Ok(snapshot) = control::request(root.path(), operation).await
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
    control::request(root.path(), Operation::Stop {}).await?;
    Ok(())
}

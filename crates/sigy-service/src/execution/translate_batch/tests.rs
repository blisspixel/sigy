use super::*;

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

#[test]
fn per_job_spec_rejects_tcp_ports_and_urls() {
    let base = PerJobTranslationSpec {
        job_id: "job-1".to_owned(),
        executable: PathBuf::from("/usr/local/bin/llama-server"),
        args: vec!["--offline".to_owned()],
        scratch_dir: std::env::temp_dir().join("sigy-batch-unit"),
        env_overrides: Vec::new(),
        memory_bytes: 512 * 1024 * 1024,
        cpu_rate: 2,
        cue_deadline_ms: 5_000,
        output_bytes: 4_096,
        cues: vec![BatchCueRequest {
            ordinal: 0,
            prompt: "Bonjour".to_owned(),
        }],
    };
    assert!(base.validate().is_ok());

    let bad_port = PerJobTranslationSpec {
        args: vec!["--port".to_owned(), "8080".to_owned()],
        ..base.clone()
    };
    assert!(bad_port.validate().is_err());

    let bad_url = PerJobTranslationSpec {
        args: vec!["http://127.0.0.1:8080".to_owned()],
        ..base
    };
    assert!(bad_url.validate().is_err());
}

fn can_run_contained_tests() -> bool {
    if cfg!(windows) || cfg!(target_os = "macos") {
        return true;
    }
    contained(&ProcessGroupOptions::default().max_processes(1)).is_ok()
}

fn batch_spec(
    root: &std::path::Path,
    name: &str,
    unix_body: &str,
    win_lines: &str,
    deadline_ms: u64,
    cues: Vec<BatchCueRequest>,
) -> Result<PerJobTranslationSpec> {
    let (executable, args) = if cfg!(windows) {
        let cmd_path = root.join(format!("{name}.cmd"));
        std::fs::write(&cmd_path, format!("@echo off\r\n{win_lines}\r\n"))?;
        (
            PathBuf::from("cmd.exe"),
            vec![
                "/d".to_owned(),
                "/q".to_owned(),
                "/c".to_owned(),
                cmd_path.to_string_lossy().into_owned(),
            ],
        )
    } else {
        let _ = win_lines;
        (
            PathBuf::from("/bin/sh"),
            vec!["-c".to_owned(), unix_body.to_owned()],
        )
    };
    Ok(PerJobTranslationSpec {
        job_id: format!("batch-{name}"),
        executable,
        args,
        scratch_dir: root.join(format!("scratch-{name}")),
        env_overrides: Vec::new(),
        memory_bytes: 256 * 1024 * 1024,
        cpu_rate: 1,
        cue_deadline_ms: deadline_ms,
        output_bytes: 4_096,
        cues,
    })
}

#[tokio::test]
async fn single_process_batch_translates_all_cues_and_enforces_deadlines() -> TestResult {
    if !can_run_contained_tests() {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let (_tx, rx) = watch::channel(false);

    let spec_ok = batch_spec(
        dir.path(),
        "ok",
        "IFS= read -r _; printf '{\"ordinal\":0,\"text\":\"EN un\"}\\n'; IFS= read -r _; printf '{\"ordinal\":1,\"text\":\"EN deux\"}\\n'",
        "set /p _l0=\r\necho {\"ordinal\":0,\"text\":\"EN un\"}\r\nset /p _l1=\r\necho {\"ordinal\":1,\"text\":\"EN deux\"}",
        5_000,
        vec![
            BatchCueRequest {
                ordinal: 0,
                prompt: "un".to_owned(),
            },
            BatchCueRequest {
                ordinal: 1,
                prompt: "deux".to_owned(),
            },
        ],
    )?;
    let res = run_per_job_contained_translation(&spec_ok, rx.clone()).await?;
    let BatchTranslationOutcome::Succeeded(cues) = res else {
        return Err(format!("expected Succeeded, got {res:?}").into());
    };
    assert_eq!(cues.len(), 2);
    assert_eq!(cues[0].english.as_deref(), Some("EN un"));
    assert_eq!(cues[1].english.as_deref(), Some("EN deux"));

    let spec_timeout = batch_spec(
        dir.path(),
        "timeout",
        "IFS= read -r _; printf '{\"ordinal\":0,\"text\":\"EN first\"}\\n'; IFS= read -r _; IFS= read -r _",
        "set /p _l0=\r\necho {\"ordinal\":0,\"text\":\"EN first\"}\r\nset /p _l1=\r\nset /p _hang=",
        150,
        vec![
            BatchCueRequest {
                ordinal: 0,
                prompt: "first".to_owned(),
            },
            BatchCueRequest {
                ordinal: 1,
                prompt: "second".to_owned(),
            },
        ],
    )?;
    let timeout_res = run_per_job_contained_translation(&spec_timeout, rx).await?;
    let BatchTranslationOutcome::Succeeded(timeout_cues) = timeout_res else {
        return Err(format!("expected Succeeded with deadline cue, got {timeout_res:?}").into());
    };
    assert_eq!(timeout_cues[0].english.as_deref(), Some("EN first"));
    assert_eq!(timeout_cues[1].reason.as_deref(), Some("deadline"));
    Ok(())
}

#[tokio::test]
async fn single_process_batch_cancels_cleanly_and_drains_group() -> TestResult {
    if !can_run_contained_tests() {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let spec_cancel = batch_spec(
        dir.path(),
        "cancel",
        "IFS= read -r _; printf '{\"ordinal\":0,\"text\":\"EN first\"}\\n'; IFS= read -r _; IFS= read -r _",
        "set /p _l0=\r\necho {\"ordinal\":0,\"text\":\"EN first\"}\r\nset /p _l1=\r\nset /p _hang=",
        10_000,
        vec![
            BatchCueRequest {
                ordinal: 0,
                prompt: "first".to_owned(),
            },
            BatchCueRequest {
                ordinal: 1,
                prompt: "hang".to_owned(),
            },
        ],
    )?;
    let stopper = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let _ = cancel_tx.send(true);
    });
    let cancel_res = run_per_job_contained_translation(&spec_cancel, cancel_rx).await?;
    stopper.await?;
    assert_eq!(cancel_res, BatchTranslationOutcome::Cancelled);
    Ok(())
}

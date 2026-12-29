use super::{
    eval::{
        EvidenceOrigin, GateVerdict, Lever1BenchmarkInput, Lever1GateFailure, Lever2GateFailure,
        Lever2PairInput, PairModelMetrics, PairedCueObservation, evaluate_lever1,
        evaluate_lever2_pair, required_nmt_coverage_gaps,
    },
    nmt::{NmtProfileDraft, NmtQualityDiagnostic, describe_nmt_profile, sanitize_line_cue},
    *,
};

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

    for bad_args in [
        vec!["--port".to_owned(), "8080".to_owned()],
        vec!["--port=8080".to_owned()],
        vec!["-p".to_owned(), "8080".to_owned()],
        vec!["--host".to_owned(), "127.0.0.1".to_owned()],
        vec!["--host=0.0.0.0".to_owned()],
        vec!["--listen".to_owned(), "127.0.0.1:8080".to_owned()],
        vec!["--bind=127.0.0.1".to_owned()],
        vec!["http://127.0.0.1:8080".to_owned()],
        vec!["bad\0arg".to_owned()],
        vec!["bad\narg".to_owned()],
    ] {
        let bad = PerJobTranslationSpec {
            args: bad_args,
            ..base.clone()
        };
        assert!(bad.validate().is_err());
    }

    let bad_prompt_nul = PerJobTranslationSpec {
        cues: vec![BatchCueRequest {
            ordinal: 0,
            prompt: "hello\0world".to_owned(),
        }],
        ..base.clone()
    };
    assert!(bad_prompt_nul.validate().is_err());

    let bad_env = PerJobTranslationSpec {
        env_overrides: vec![("BAD=KEY".to_owned(), "1".to_owned())],
        ..base
    };
    assert!(bad_env.validate().is_err());
}

#[test]
fn per_job_options_validate_bounds() {
    assert!(PerJobRunOptions::legacy().validate().is_ok());
    assert!(PerJobRunOptions::strict_per_job(2).validate().is_ok());

    let mut bad_startup = PerJobRunOptions::strict_per_job(1);
    bad_startup.startup_deadline_ms = 0;
    assert!(bad_startup.validate().is_err());

    let mut bad_restarts = PerJobRunOptions::strict_per_job(1);
    bad_restarts.recovery = CrashRecoveryPolicy::RestartBounded {
        max_restarts: MAX_JOB_RESTARTS + 1,
    };
    assert!(bad_restarts.validate().is_err());
}

#[tokio::test]
async fn read_bounded_line_enforces_cap_before_allocation() -> TestResult {
    let mut normal = BufReader::new(&b"{\"ordinal\":0,\"text\":\"ok\"}\n"[..]);
    let line = read_bounded_line(&mut normal, 128).await?;
    assert!(matches!(line, BoundedLine::Line(ref bytes) if bytes.ends_with(b"\n")));

    let flood = vec![b'x'; 8192];
    let mut flooded = BufReader::new(&flood[..]);
    let limited = read_bounded_line(&mut flooded, 64).await?;
    assert!(matches!(limited, BoundedLine::OverLimit));

    let mut empty = BufReader::new(&b""[..]);
    assert!(matches!(
        read_bounded_line(&mut empty, 64).await?,
        BoundedLine::Eof
    ));
    Ok(())
}

#[test]
fn ready_signal_and_cue_reply_enforce_isolation_rules() {
    assert!(
        validate_ready_signal(
            br#"{"ready":true,"engine":"llama-server","slot_count":1,"prompt_cache":false,"load_ms":1200}"#
        )
        .is_ok()
    );
    assert!(validate_ready_signal(br#"{"ready":false}"#).is_err());
    assert!(
        validate_ready_signal(br#"{"ready":true,"slot_count":2,"prompt_cache":false}"#).is_err()
    );
    assert!(
        validate_ready_signal(br#"{"ready":true,"slot_count":1,"prompt_cache":true}"#).is_err()
    );

    let ok = parse_cue_reply(
        br#"{"ordinal":1,"request_id":"job:inc1:cue1:abc","text":"\u001b[33mHello [end of text]"}"#,
        1,
        Some("job:inc1:cue1:abc"),
        1,
    );
    assert!(matches!(ok, Ok(ref cue) if cue.english.as_deref() == Some("Hello")));

    let wrong_ord = parse_cue_reply(
        br#"{"ordinal":0,"request_id":"job:inc1:cue1:abc","text":"Hello"}"#,
        1,
        Some("job:inc1:cue1:abc"),
        1,
    );
    assert!(matches!(
        wrong_ord,
        Err((
            "invalid-output",
            Some(BleedViolation {
                kind: BleedViolationKind::OrdinalMismatch,
                ..
            })
        ))
    ));

    let wrong_id = parse_cue_reply(
        br#"{"ordinal":1,"request_id":"job:inc1:cue0:old","text":"Hello"}"#,
        1,
        Some("job:inc1:cue1:abc"),
        1,
    );
    assert!(matches!(
        wrong_id,
        Err((
            "invalid-output",
            Some(BleedViolation {
                kind: BleedViolationKind::RequestIdMismatch,
                ..
            })
        ))
    ));

    let missing_id = parse_cue_reply(
        br#"{"ordinal":1,"text":"Hello"}"#,
        1,
        Some("job:inc1:cue1:abc"),
        1,
    );
    assert!(matches!(
        missing_id,
        Err((
            "invalid-output",
            Some(BleedViolation {
                kind: BleedViolationKind::MissingRequestId,
                ..
            })
        ))
    ));
}

#[test]
#[allow(clippy::too_many_lines)]
fn nmt_profile_hashes_full_bundle_checks_registry_hash_and_enforces_x_to_en() -> TestResult {
    let dir = tempfile::tempdir()?;
    let runtime_dir = dir.path().join("runtime");
    std::fs::create_dir(&runtime_dir)?;
    std::fs::write(runtime_dir.join("translator-cli"), b"mock-nmt-bin")?;
    let model = dir.path().join("model.fren.intgemm.alphas.bin");
    let vocab = dir.path().join("vocab.fren.spm");
    let shortlist = dir.path().join("lex.50.50.fren.s2t.bin");
    let qe = dir.path().join("qualityModel.fren.bin");
    std::fs::write(&model, b"model-weights-bytes")?;
    std::fs::write(&vocab, b"vocab-bytes")?;
    std::fs::write(&shortlist, b"shortlist-bytes")?;
    std::fs::write(&qe, b"qe-weights-bytes")?;

    let model_hash = sha256_hex(b"model-weights-bytes");
    let profile = describe_nmt_profile(&NmtProfileDraft {
        id: "fx-fr-en",
        runtime_dir: &runtime_dir,
        executable: "translator-cli",
        source_language: "FR",
        model_path: &model,
        expected_registry_model_sha256: Some(&model_hash),
        vocab_paths: vec![&vocab],
        shortlist_path: Some(&shortlist),
        quality_estimator_path: Some(&qe),
        engine_commit: Some("69c16b7"),
        license_notice: "MPL-2.0",
        threads: 2,
        memory_bytes: 512 * 1024 * 1024,
        cue_deadline_ms: 5_000,
    })?;
    assert_eq!(profile.source_language, "fr");
    assert_eq!(profile.target, "en");
    assert!(profile.registry_model_hash_verified);
    assert!(profile.verify_assets(&AtomicBool::new(false))?);

    // Profile identity does not depend on file location.
    let other_dir = tempfile::tempdir()?;
    let other_rt = other_dir.path().join("rt");
    std::fs::create_dir(&other_rt)?;
    std::fs::write(other_rt.join("translator-cli"), b"mock-nmt-bin")?;
    let other_model = other_dir.path().join("m.bin");
    let other_vocab = other_dir.path().join("v.spm");
    let other_shortlist = other_dir.path().join("s.bin");
    let other_qe = other_dir.path().join("q.bin");
    std::fs::write(&other_model, b"model-weights-bytes")?;
    std::fs::write(&other_vocab, b"vocab-bytes")?;
    std::fs::write(&other_shortlist, b"shortlist-bytes")?;
    std::fs::write(&other_qe, b"qe-weights-bytes")?;
    let moved = describe_nmt_profile(&NmtProfileDraft {
        id: "fx-fr-en-moved",
        runtime_dir: &other_rt,
        executable: "translator-cli",
        source_language: "fr",
        model_path: &other_model,
        expected_registry_model_sha256: Some(&model_hash),
        vocab_paths: vec![&other_vocab],
        shortlist_path: Some(&other_shortlist),
        quality_estimator_path: Some(&other_qe),
        engine_commit: Some("69c16b7"),
        license_notice: "MPL-2.0",
        threads: 2,
        memory_bytes: 512 * 1024 * 1024,
        cue_deadline_ms: 5_000,
    })?;
    assert_eq!(profile.profile_sha256, moved.profile_sha256);

    // Mismatched registry model hash is refused.
    let bad_reg = "0".repeat(64);
    assert!(
        describe_nmt_profile(&NmtProfileDraft {
            id: "fx-bad-reg",
            runtime_dir: &runtime_dir,
            executable: "translator-cli",
            source_language: "fr",
            model_path: &model,
            expected_registry_model_sha256: Some(&bad_reg),
            vocab_paths: vec![&vocab],
            shortlist_path: None,
            quality_estimator_path: None,
            engine_commit: None,
            license_notice: "MPL-2.0",
            threads: 2,
            memory_bytes: 512 * 1024 * 1024,
            cue_deadline_ms: 5_000,
        })
        .is_err()
    );

    // Source language "en" is refused for X-to-English NMT.
    assert!(
        describe_nmt_profile(&NmtProfileDraft {
            id: "fx-en-en",
            runtime_dir: &runtime_dir,
            executable: "translator-cli",
            source_language: "en",
            model_path: &model,
            expected_registry_model_sha256: None,
            vocab_paths: vec![&vocab],
            shortlist_path: None,
            quality_estimator_path: None,
            engine_commit: None,
            license_notice: "MPL-2.0",
            threads: 2,
            memory_bytes: 512 * 1024 * 1024,
            cue_deadline_ms: 5_000,
        })
        .is_err()
    );

    // Non-en target fails validation even with recomputed identity.
    let mut non_en = profile.clone();
    non_en.target = "fr-CA".to_owned();
    non_en.profile_sha256 = non_en.identity()?;
    assert!(non_en.validate().is_err());

    // Tampering with vocab fails asset re-verification.
    std::fs::write(&vocab, b"vocab-tampered")?;
    assert!(!profile.verify_assets(&AtomicBool::new(false))?);

    // QE diagnostics reject NaN/inf and always carry not_a_quality_claim = true.
    assert!(NmtQualityDiagnostic::new(0, f64::NAN).is_err());
    assert!(NmtQualityDiagnostic::new(0, f64::INFINITY).is_err());
    let qe_diag = NmtQualityDiagnostic::new(0, 0.88)?;
    assert!(qe_diag.not_a_quality_claim);
    assert_eq!(
        sanitize_line_cue("line one\r\nline two\n"),
        "line one line two"
    );
    Ok(())
}

#[test]
#[allow(clippy::too_many_lines)]
fn lever1_and_lever2_evaluators_enforce_decision_rules_and_negative_controls() -> TestResult {
    let pairs = vec![
        PairedCueObservation {
            ordinal: 0,
            language: "fr".to_owned(),
            per_cue_state: "translated".to_owned(),
            per_cue_text: Some("Good morning".to_owned()),
            per_cue_wall_ms: 4_450,
            per_job_state: "translated".to_owned(),
            per_job_text: Some("Good morning".to_owned()),
            per_job_wall_ms: 2_600,
        },
        PairedCueObservation {
            ordinal: 1,
            language: "es".to_owned(),
            per_cue_state: "translated".to_owned(),
            per_cue_text: Some("Good evening".to_owned()),
            per_cue_wall_ms: 4_550,
            per_job_state: "translated".to_owned(),
            per_job_text: Some("Good evening".to_owned()),
            per_job_wall_ms: 2_400,
        },
    ];
    let base_l1 = Lever1BenchmarkInput {
        origin: EvidenceOrigin::RealHostBenchmark,
        pairs: pairs.clone(),
        per_job_spawn_count: 1,
        per_job_drained_groups: 1,
        per_job_startup_load_ms: 1_670,
        per_job_total_wall_ms: 5_000,
        per_cue_total_wall_ms: 9_000,
        bleed_violation_count: 0,
        zero_listening_tcp_ports: true,
        worker_sandbox_unchanged: true,
    };
    let go = evaluate_lever1(&base_l1)?;
    assert_eq!(go.verdict, GateVerdict::Go);
    assert!(go.wall_speedup_ratio >= 1.5);
    assert_eq!(go.byte_identical_count, 2);

    // Negative control: synthetic-only cannot produce Go.
    let synth = evaluate_lever1(&Lever1BenchmarkInput {
        origin: EvidenceOrigin::SyntheticFixture,
        ..base_l1.clone()
    })?;
    assert_eq!(synth.verdict, GateVerdict::InsufficientEvidence);
    assert!(
        synth
            .failures
            .contains(&Lever1GateFailure::SyntheticOnlyEvidence)
    );

    // Negative control: single byte diff rejects Go.
    let mut diff_pairs = pairs;
    diff_pairs[1].per_job_text = Some("Good evening.".to_owned());
    let diff_res = evaluate_lever1(&Lever1BenchmarkInput {
        pairs: diff_pairs,
        ..base_l1.clone()
    })?;
    assert_eq!(diff_res.verdict, GateVerdict::NoGo);
    assert_eq!(diff_res.diffs.len(), 1);
    assert!(
        diff_res
            .failures
            .contains(&Lever1GateFailure::OutputMismatch)
    );

    // Negative control: speedup below 1.5x or listening TCP port rejects Go.
    let slow_res = evaluate_lever1(&Lever1BenchmarkInput {
        per_job_total_wall_ms: 7_000,
        zero_listening_tcp_ports: false,
        ..base_l1
    })?;
    assert_eq!(slow_res.verdict, GateVerdict::NoGo);
    assert!(
        slow_res
            .failures
            .contains(&Lever1GateFailure::SpeedupBelowThreshold)
    );
    assert!(
        slow_res
            .failures
            .contains(&Lever1GateFailure::ListeningTcpPortDetected)
    );

    // Lever 2: passing pair with real host data + owner approval -> Go.
    let base_l2 = Lever2PairInput {
        origin: EvidenceOrigin::RealHostBenchmark,
        source_language: "fr".to_owned(),
        target: "en".to_owned(),
        item_count: 24,
        llm_baseline: PairModelMetrics {
            chrf_pp: 57.7,
            chrf_ci_low: 53.0,
            chrf_ci_high: 62.4,
            cues_per_sec: 0.25,
            peak_memory_bytes: 1_500 * 1024 * 1024,
        },
        small_nmt: PairModelMetrics {
            chrf_pp: 55.2,
            chrf_ci_low: 51.0,
            chrf_ci_high: 59.4,
            cues_per_sec: 4.0,
            peak_memory_bytes: 180 * 1024 * 1024,
        },
        qe_diagnostics: vec![NmtQualityDiagnostic::new(0, 0.99)?],
        owner_accepts_second_engine: true,
    };
    let l2_go = evaluate_lever2_pair(&base_l2)?;
    assert_eq!(l2_go.verdict, GateVerdict::Go);
    assert!(!l2_go.qe_used_in_gate);
    assert!(l2_go.unqualified_machine_translation);

    // Negative control: chrF++ below Hy-MT2 lower CI fails even with high QE score.
    let l2_low_chrf = evaluate_lever2_pair(&Lever2PairInput {
        small_nmt: PairModelMetrics {
            chrf_pp: 52.5,
            chrf_ci_low: 49.0,
            chrf_ci_high: 56.0,
            ..base_l2.small_nmt.clone()
        },
        ..base_l2.clone()
    })?;
    assert_eq!(l2_low_chrf.verdict, GateVerdict::NoGo);
    assert!(
        l2_low_chrf
            .failures
            .contains(&Lever2GateFailure::ChrfBelowBaselineInterval)
    );

    // Negative control: throughput < 5x fails.
    let l2_slow = evaluate_lever2_pair(&Lever2PairInput {
        small_nmt: PairModelMetrics {
            cues_per_sec: 1.0,
            ..base_l2.small_nmt.clone()
        },
        ..base_l2.clone()
    })?;
    assert_eq!(l2_slow.verdict, GateVerdict::NoGo);
    assert!(
        l2_slow
            .failures
            .contains(&Lever2GateFailure::ThroughputBelow5x)
    );

    // Negative control: without owner approval for second engine or with 4-item screen -> InsufficientEvidence.
    let l2_unapproved = evaluate_lever2_pair(&Lever2PairInput {
        item_count: 4,
        owner_accepts_second_engine: false,
        ..base_l2
    })?;
    assert_eq!(l2_unapproved.verdict, GateVerdict::InsufficientEvidence);
    assert!(
        l2_unapproved
            .failures
            .contains(&Lever2GateFailure::ScreeningSampleTooSmall)
    );
    assert!(
        l2_unapproved
            .failures
            .contains(&Lever2GateFailure::SecondEngineNotApproved)
    );

    // Required-case honesty gaps include sw, nv, tlh, and fr-CA.
    let gaps = required_nmt_coverage_gaps();
    assert!(gaps.iter().any(|(k, _)| *k == "sw"));
    assert!(gaps.iter().any(|(k, _)| *k == "nv"));
    assert!(gaps.iter().any(|(k, _)| *k == "tlh"));
    assert!(gaps.iter().any(|(k, _)| *k == "fr-CA"));
    Ok(())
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

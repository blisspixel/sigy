use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn time_span_and_window_offset_validation_fail_closed() -> TestResult {
    assert!(matches!(
        TimeSpanMs::new(100, 100),
        Err(QuoteStabilityError::InvalidSpan {
            start_ms: 100,
            end_ms: 100
        })
    ));
    assert!(matches!(
        TimeSpanMs::new(200, 100),
        Err(QuoteStabilityError::InvalidSpan {
            start_ms: 200,
            end_ms: 100
        })
    ));
    assert_eq!(
        TimeSpanMs::covering_us(12_000_000, 15_000_500)?,
        TimeSpanMs::new(12_000, 15_001)?
    );
    assert!(matches!(
        TimeSpanMs::covering_us(5_000, 5_000),
        Err(QuoteStabilityError::InvalidSpan { .. })
    ));

    assert!(matches!(
        WindowOffsetPair::from_padding_and_shift(0, 500),
        Err(QuoteStabilityError::InvalidWindowOffsets(_))
    ));
    assert!(matches!(
        WindowOffsetPair::from_padding_and_shift(1_000, 0),
        Err(QuoteStabilityError::InvalidWindowOffsets(_))
    ));
    assert!(matches!(
        WindowOffsetPair::from_padding_and_shift(1_000, 1_500),
        Err(QuoteStabilityError::InvalidWindowOffsets(_))
    ));
    assert!(matches!(
        WindowOffsetPair {
            baseline_pre_ms: 2_000,
            baseline_post_ms: 2_000,
            shifted_pre_ms: 2_000,
            shifted_post_ms: 2_000,
        }
        .validate(),
        Err(QuoteStabilityError::InvalidWindowOffsets(_))
    ));
    assert!(matches!(
        WindowOffsetPair {
            baseline_pre_ms: MAX_CONTEXT_OFFSET_MS + 1,
            baseline_post_ms: 2_000,
            shifted_pre_ms: 1_500,
            shifted_post_ms: 2_500,
        }
        .validate(),
        Err(QuoteStabilityError::InvalidWindowOffsets(_))
    ));
    Ok(())
}

#[test]
fn word_straddling_quote_boundary_records_timing_ambiguity() -> TestResult {
    let rec = RecordingContext {
        recording_id: "rec-word-straddle".to_owned(),
        revision: 1,
        duration_ms: 40_000,
        missing_audio_gaps: Vec::new(),
        model_id: "model-v1".to_owned(),
        decoder_profile: "profile-v1".to_owned(),
    };
    let quote = CandidateQuote {
        quote_id: "q-word".to_owned(),
        span: TimeSpanMs::new(12_000, 15_000)?,
        published_text: "bridge closed".to_owned(),
    };
    let WindowPlanOutcome::Planned(plan) =
        plan_single_quote(&rec, WindowOffsetPair::protocol_default(), &quote)?
    else {
        return Err("expected planned pair".into());
    };

    let baseline = PassTranscript {
        window: plan.baseline_window,
        model_id: plan.model_id.clone(),
        decoder_profile: plan.decoder_profile.clone(),
        raw_output: "bridge closed".to_owned(),
        cues: vec![WindowCue {
            start_offset_ms: 1_800,
            end_offset_ms: 4_800,
            raw_text: "bridge closed".to_owned(),
            words: vec![
                // Recording span [11800, 12400) straddles quote start 12000.
                TimedWord {
                    start_offset_ms: 1_800,
                    end_offset_ms: 2_400,
                    raw_text: "bridge".to_owned(),
                },
                TimedWord {
                    start_offset_ms: 2_600,
                    end_offset_ms: 4_800,
                    raw_text: "closed".to_owned(),
                },
            ],
        }],
        inference_ms: 90,
    };
    let shifted = PassTranscript {
        window: plan.shifted_window,
        model_id: plan.model_id.clone(),
        decoder_profile: plan.decoder_profile.clone(),
        raw_output: "bridge closed".to_owned(),
        cues: vec![WindowCue {
            start_offset_ms: 1_500,
            end_offset_ms: 4_500,
            raw_text: "bridge closed".to_owned(),
            words: Vec::new(),
        }],
        inference_ms: 95,
    };

    let comparison = compare_paired_passes(
        &PairedPassInput {
            plan,
            baseline,
            shifted,
        },
        ComparisonNormalization::NfcWhitespaceExact,
    )?;
    assert_eq!(comparison.signal, StabilitySignal::Ambiguous);
    assert!(!comparison.instability_flagged);
    assert!(matches!(
        comparison.timing_ambiguities.as_slice(),
        [TimingAmbiguity::WordStraddlesQuoteBoundary {
            pass: WindowPassLabel::Baseline,
            raw_text,
            ..
        }] if raw_text == "bridge"
    ));
    Ok(())
}

#[test]
fn evaluator_rejects_bad_config_duplicates_and_unplayable_spans() -> TestResult {
    let bad_configs = [
        EvalConfig {
            budget_per_mille: 0,
            ..EvalConfig::default()
        },
        EvalConfig {
            target_recall_bps: 0,
            ..EvalConfig::default()
        },
        EvalConfig {
            min_reduction_factor: 0,
            ..EvalConfig::default()
        },
        EvalConfig {
            bootstrap_samples: 50,
            ..EvalConfig::default()
        },
    ];
    for cfg in bad_configs {
        assert!(matches!(
            evaluate_decision_rule(&[], cfg),
            Err(QuoteStabilityError::InvalidEvaluationConfig(_))
        ));
    }

    assert_eq!(
        evaluate_decision_rule(&[], EvalConfig::default()),
        Err(QuoteStabilityError::MissingHoldoutRecordings)
    );

    let rec = EvaluatedRecording {
        recording_id: "rec-dup".to_owned(),
        revision: 1,
        language: "en".to_owned(),
        split: SplitKind::Holdout,
        material: MaterialKind::AuthorizedSpeech,
        duration_ms: 100_000,
        missing_audio_gaps: Vec::new(),
        labels: Vec::new(),
        candidates: Vec::new(),
    };
    assert_eq!(
        evaluate_decision_rule(&[rec.clone(), rec], EvalConfig::default()),
        Err(QuoteStabilityError::DuplicateRecording {
            recording_id: "rec-dup".to_owned()
        })
    );

    let bad_label_rec = EvaluatedRecording {
        recording_id: "rec-bad-label".to_owned(),
        revision: 1,
        language: "en".to_owned(),
        split: SplitKind::Holdout,
        material: MaterialKind::AuthorizedSpeech,
        duration_ms: 30_000,
        missing_audio_gaps: vec![TimeSpanMs::new(5_000, 8_000)?],
        labels: vec![ListenerLabel {
            span: TimeSpanMs::new(6_000, 7_000)?,
            listener_a: ListenerRating::Unsupported,
            listener_b: ListenerRating::Unsupported,
        }],
        candidates: Vec::new(),
    };
    assert!(matches!(
        evaluate_decision_rule(&[bad_label_rec], EvalConfig::default()),
        Err(QuoteStabilityError::UnplayableListenerSpan { .. })
    ));
    Ok(())
}

#[test]
fn evaluator_rejects_no_random_advantage_and_roundtrips_skipped_json() -> TestResult {
    // Single Changed quote equals random ordering -> NoAdvantageOverRandom.
    let single_rec = EvaluatedRecording {
        recording_id: "rec-no-adv".to_owned(),
        revision: 1,
        language: "en".to_owned(),
        split: SplitKind::Holdout,
        material: MaterialKind::AuthorizedSpeech,
        duration_ms: 100_000,
        missing_audio_gaps: Vec::new(),
        labels: vec![ListenerLabel {
            span: TimeSpanMs::new(10_000, 12_000)?,
            listener_a: ListenerRating::Unsupported,
            listener_b: ListenerRating::Unsupported,
        }],
        candidates: vec![EvaluatedCandidate {
            quote_id: "only-quote".to_owned(),
            quote_span: TimeSpanMs::new(10_000, 12_000)?,
            signal: CandidateSignal::Changed,
            extra_inference_ms: 50,
            replay_link: ReplayLink::new("rec-no-adv", 1, TimeSpanMs::new(10_000, 12_000)?),
        }],
    };
    let report = evaluate_decision_rule(&[single_rec], EvalConfig::default())?;
    assert!(matches!(
        report.groups[0].matched_recall.consensus_unsupported,
        MatchedRecallOutcome::NoAdvantageOverRandom {
            ranked_ms: 2_000,
            random_ms: 2_000
        }
    ));
    assert!(matches!(
        report.decision,
        CandidateDecision::Rejected { ref reasons }
        if reasons.iter().any(|r| matches!(r, RejectionReason::NoAdvantageOverSeededRandom { .. }))
    ));

    // Skipped pair converts cleanly into Incomplete EvaluatedCandidate and round-trips JSON.
    let rec_ctx = RecordingContext {
        recording_id: "rec-skip-json".to_owned(),
        revision: 2,
        duration_ms: 10_000,
        missing_audio_gaps: Vec::new(),
        model_id: "m1".to_owned(),
        decoder_profile: "p1".to_owned(),
    };
    let edge_quote = CandidateQuote {
        quote_id: "edge-q".to_owned(),
        span: TimeSpanMs::new(500, 1_500)?,
        published_text: "hello".to_owned(),
    };
    let WindowPlanOutcome::Skipped(skipped) =
        plan_single_quote(&rec_ctx, WindowOffsetPair::protocol_default(), &edge_quote)?
    else {
        return Err("expected skipped pair".into());
    };
    let cand = EvaluatedCandidate::from_skipped(&skipped);
    let json = serde_json::to_string(&cand)?;
    let decoded: EvaluatedCandidate = serde_json::from_str(&json)?;
    assert_eq!(decoded, cand);
    Ok(())
}

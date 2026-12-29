//! Offline integration tests for issue #104 paired-window quote boundary stability
//! planning, common-interval comparison, negative controls, and decision-rule evaluation.

use sigy_service::{
    monitor::{MonitorSpec, MonitorTerm, term_matches},
    recognition::{
        RecognitionCue,
        quote_stability::{
            AGREEMENT_DOES_NOT_VERIFY_NOTICE, CandidateDecision, CandidateQuote, CandidateSignal,
            ComparisonNormalization, EvalConfig, EvaluatedCandidate, EvaluatedRecording,
            IncompletePairReason, IncompleteReasonKind, ListenerLabel, ListenerRating,
            MatchedRecallOutcome, MaterialKind, PairedPassInput, PassTranscript, PlannedWindowPair,
            QuoteStabilityError, RecordingContext, RejectionReason, ReplayLink, SplitKind,
            StabilitySignal, TimeSpanMs, TimedWord, TimingAmbiguity, WindowCue, WindowOffsetPair,
            WindowPassLabel, WindowPlanOutcome, compare_paired_passes, evaluate_decision_rule,
            interval_covered_by_merged, merge_intervals, plan_paired_windows, plan_single_quote,
        },
    },
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn sample_recording(duration_ms: u64, gaps: Vec<TimeSpanMs>) -> RecordingContext {
    RecordingContext {
        recording_id: "rec-radio-001".to_owned(),
        revision: 3,
        duration_ms,
        missing_audio_gaps: gaps,
        model_id: "whisper-small-q5_1-sha256-deadbeef".to_owned(),
        decoder_profile: "language=auto;translate=off;vad=on;gpu=off;processors=1".to_owned(),
    }
}

fn plan_quote(
    recording: &RecordingContext,
    quote_id: &str,
    start_ms: u64,
    end_ms: u64,
    published_text: &str,
) -> Result<PlannedWindowPair, Box<dyn std::error::Error>> {
    let quote = CandidateQuote {
        quote_id: quote_id.to_owned(),
        span: TimeSpanMs::new(start_ms, end_ms)?,
        published_text: published_text.to_owned(),
    };
    match plan_single_quote(recording, WindowOffsetPair::protocol_default(), &quote)? {
        WindowPlanOutcome::Planned(pair) => Ok(pair),
        WindowPlanOutcome::Skipped(skip) => Err(format!("unexpectedly skipped: {skip:?}").into()),
    }
}

fn pass(
    plan: &PlannedWindowPair,
    label: WindowPassLabel,
    raw_output: &str,
    cues: Vec<WindowCue>,
    inference_ms: u64,
) -> PassTranscript {
    let window = match label {
        WindowPassLabel::Baseline => plan.baseline_window,
        WindowPassLabel::Shifted => plan.shifted_window,
    };
    PassTranscript {
        window,
        model_id: plan.model_id.clone(),
        decoder_profile: plan.decoder_profile.clone(),
        raw_output: raw_output.to_owned(),
        cues,
        inference_ms,
    }
}

fn simple_cue(start_offset_ms: u64, end_offset_ms: u64, raw_text: &str) -> WindowCue {
    WindowCue {
        start_offset_ms,
        end_offset_ms,
        raw_text: raw_text.to_owned(),
        words: Vec::new(),
    }
}

fn label(
    start_ms: u64,
    end_ms: u64,
    listener_a: ListenerRating,
    listener_b: ListenerRating,
) -> Result<ListenerLabel, QuoteStabilityError> {
    Ok(ListenerLabel {
        span: TimeSpanMs::new(start_ms, end_ms)?,
        listener_a,
        listener_b,
    })
}

fn compare_cue_pair(
    recording: &RecordingContext,
    quote_id: &str,
    cue: &RecognitionCue,
    baseline_text: &str,
    shifted_text: &str,
    inference_ms: u64,
) -> Result<
    sigy_service::recognition::quote_stability::PairedQuoteComparison,
    Box<dyn std::error::Error>,
> {
    let span = TimeSpanMs::covering_us(cue.start_us, cue.end_us)?;
    let plan = plan_quote(recording, quote_id, span.start_ms, span.end_ms, &cue.script)?;
    let baseline = pass(
        &plan,
        WindowPassLabel::Baseline,
        baseline_text,
        vec![simple_cue(2_000, 5_000, baseline_text)],
        inference_ms,
    );
    let shifted = pass(
        &plan,
        WindowPassLabel::Shifted,
        shifted_text,
        vec![simple_cue(1_500, 4_500, shifted_text)],
        inference_ms + 10,
    );
    Ok(compare_paired_passes(
        &PairedPassInput {
            plan,
            baseline,
            shifted,
        },
        ComparisonNormalization::NfcWhitespaceExact,
    )?)
}

fn candidate(
    rec_id: &str,
    revision: i64,
    quote_id: &str,
    span: TimeSpanMs,
    signal: CandidateSignal,
    extra_inference_ms: u64,
) -> EvaluatedCandidate {
    EvaluatedCandidate {
        quote_id: quote_id.to_owned(),
        quote_span: span,
        signal,
        extra_inference_ms,
        replay_link: ReplayLink::new(rec_id, revision, span),
    }
}

#[test]
fn protocol_example_plans_exact_shifted_windows_and_preserves_provenance() -> TestResult {
    let recording = sample_recording(60_000, Vec::new());
    let plan = plan_quote(
        &recording,
        "q-12-15",
        12_000,
        15_000,
        "council approved budget",
    )?;

    // Protocol example: 12..15s -> 10..17s vs 10.5..17.5s.
    assert_eq!(plan.baseline_window.span, TimeSpanMs::new(10_000, 17_000)?);
    assert_eq!(plan.shifted_window.span, TimeSpanMs::new(10_500, 17_500)?);
    assert_eq!(plan.common_window, TimeSpanMs::new(10_500, 17_000)?);
    assert_eq!(plan.recording_id, "rec-radio-001");
    assert_eq!(plan.revision, 3);
    assert_eq!(plan.model_id, recording.model_id);
    assert_eq!(plan.decoder_profile, recording.decoder_profile);
    assert_eq!(plan.published_text, "council approved budget");
    assert_eq!(plan.replay_link.range_ms, TimeSpanMs::new(12_000, 15_000)?);
    assert!(
        !plan
            .replay_link
            .verification_policy
            .agreement_verifies_quote
    );
    assert_eq!(
        plan.replay_link.verification_policy.notice,
        AGREEMENT_DOES_NOT_VERIFY_NOTICE
    );
    assert_eq!(
        WindowOffsetPair::from_padding_and_shift(2_000, 500)?,
        WindowOffsetPair::protocol_default()
    );
    Ok(())
}

#[test]
fn incomplete_pairs_at_recording_edges_and_missing_audio_gaps_are_reported_by_reason() -> TestResult
{
    let recording = sample_recording(30_000, vec![TimeSpanMs::new(18_000, 19_000)?]);
    let quotes = vec![
        CandidateQuote {
            quote_id: "near-start".to_owned(),
            span: TimeSpanMs::new(1_000, 3_000)?,
            published_text: "opening line".to_owned(),
        },
        CandidateQuote {
            quote_id: "near-end".to_owned(),
            span: TimeSpanMs::new(26_000, 28_000)?,
            published_text: "closing line".to_owned(),
        },
        CandidateQuote {
            quote_id: "window-hits-gap".to_owned(),
            span: TimeSpanMs::new(15_000, 16_500)?,
            published_text: "before dropout".to_owned(),
        },
        CandidateQuote {
            quote_id: "quote-in-gap".to_owned(),
            span: TimeSpanMs::new(17_500, 18_500)?,
            published_text: "inside dropout".to_owned(),
        },
        CandidateQuote {
            quote_id: "complete-interior".to_owned(),
            span: TimeSpanMs::new(5_000, 7_000)?,
            published_text: "valid interior quote".to_owned(),
        },
    ];

    let batch = plan_paired_windows(&recording, WindowOffsetPair::protocol_default(), &quotes)?;
    assert_eq!(batch.planned.len(), 1);
    assert_eq!(batch.planned[0].quote_id, "complete-interior");
    assert_eq!(batch.skipped.len(), 4);

    assert_eq!(
        batch
            .skip_counts_by_reason
            .get(&IncompleteReasonKind::ExceedsRecordingStart),
        Some(&1)
    );
    assert_eq!(
        batch
            .skip_counts_by_reason
            .get(&IncompleteReasonKind::ExceedsRecordingEnd),
        Some(&1)
    );
    assert_eq!(
        batch
            .skip_counts_by_reason
            .get(&IncompleteReasonKind::OverlapsMissingAudioGap),
        Some(&2)
    );
    assert_eq!(
        batch
            .skip_counts_by_reason
            .get(&IncompleteReasonKind::QuoteOverlapsMissingAudio),
        Some(&1)
    );

    let near_start = &batch.skipped[0];
    assert!(near_start.reasons.iter().any(|reason| matches!(
        reason,
        IncompletePairReason::ExceedsRecordingStart {
            pass: WindowPassLabel::Baseline,
            shortfall_ms: 1_000
        }
    )));
    assert!(near_start.reasons.iter().any(|reason| matches!(
        reason,
        IncompletePairReason::ExceedsRecordingStart {
            pass: WindowPassLabel::Shifted,
            shortfall_ms: 500
        }
    )));
    assert_eq!(
        near_start.replay_link.range_ms,
        TimeSpanMs::new(1_000, 3_000)?
    );
    Ok(())
}

#[test]
fn outside_interval_difference_is_negative_control_and_never_flags_instability() -> TestResult {
    let recording = sample_recording(60_000, Vec::new());
    let plan = plan_quote(
        &recording,
        "q-neg-ctrl",
        12_000,
        15_000,
        "the harbor stays open",
    )?;

    let baseline = pass(
        &plan,
        WindowPassLabel::Baseline,
        "[raw-baseline] earlier chatter | the harbor stays open | trailing noise",
        vec![
            simple_cue(200, 1_800, "earlier chatter"),
            simple_cue(2_000, 5_000, "the harbor stays open"),
            simple_cue(5_200, 6_800, "trailing noise"),
        ],
        210,
    );
    let shifted = pass(
        &plan,
        WindowPassLabel::Shifted,
        "[raw-shifted] totally different lead | the harbor stays open | different tail",
        vec![
            simple_cue(0, 1_300, "totally different lead"),
            simple_cue(1_500, 4_500, "the harbor stays open"),
            simple_cue(4_800, 6_900, "different tail"),
        ],
        235,
    );

    let comparison = compare_paired_passes(
        &PairedPassInput {
            plan,
            baseline,
            shifted,
        },
        ComparisonNormalization::NfcWhitespaceExact,
    )?;

    assert!(!comparison.inside_interval_differs);
    assert!(comparison.outside_interval_differs);
    assert_eq!(comparison.timing_ambiguities, Vec::<TimingAmbiguity>::new());
    assert_eq!(
        comparison.signal,
        StabilitySignal::OutsideOnlyNegativeControl
    );
    assert!(!comparison.instability_flagged);
    assert_eq!(comparison.extra_inference_ms, 235);
    assert!(comparison.baseline_raw_output.starts_with("[raw-baseline]"));
    assert!(comparison.shifted_raw_output.starts_with("[raw-shifted]"));
    assert_eq!(
        comparison.replay_link.range_ms,
        TimeSpanMs::new(12_000, 15_000)?
    );
    assert!(!comparison.agreement_policy.agreement_verifies_quote);
    Ok(())
}

#[test]
fn quiet_gap_hallucination_and_code_switching_are_classified_honestly() -> TestResult {
    let recording = sample_recording(60_000, Vec::new());

    // 1. Quiet gap (playable silence): baseline hears nothing, shifted hallucinates text.
    let quiet_plan = plan_quote(&recording, "q-quiet-gap", 12_000, 15_000, "")?;
    let quiet_cmp = compare_paired_passes(
        &PairedPassInput {
            baseline: pass(&quiet_plan, WindowPassLabel::Baseline, "", Vec::new(), 120),
            shifted: pass(
                &quiet_plan,
                WindowPassLabel::Shifted,
                "thank you for watching",
                vec![simple_cue(1_700, 4_100, "thank you for watching")],
                140,
            ),
            plan: quiet_plan,
        },
        ComparisonNormalization::NfcWhitespaceExact,
    )?;
    assert_eq!(quiet_cmp.signal, StabilitySignal::Changed);
    assert!(quiet_cmp.instability_flagged);
    assert_eq!(quiet_cmp.baseline_inside_tokens, Vec::<String>::new());
    assert_eq!(
        quiet_cmp.shifted_inside_tokens,
        vec!["thank", "you", "for", "watching"]
    );

    // 2. Code switching (Swahili + Spanish + English with combining accent NFC equivalence).
    let cs_plan = plan_quote(
        &recording,
        "q-code-switch",
        20_000,
        23_000,
        "habari estación North",
    )?;
    let cs_cmp = compare_paired_passes(
        &PairedPassInput {
            baseline: pass(
                &cs_plan,
                WindowPassLabel::Baseline,
                "habari estacio\u{0301}n North",
                vec![simple_cue(2_000, 5_000, "habari estacio\u{0301}n North")],
                180,
            ),
            shifted: pass(
                &cs_plan,
                WindowPassLabel::Shifted,
                "habari estaci\u{00f3}n North",
                vec![simple_cue(1_500, 4_500, "habari estaci\u{00f3}n North")],
                190,
            ),
            plan: cs_plan,
        },
        ComparisonNormalization::NfcWhitespaceExact,
    )?;
    assert_eq!(cs_cmp.signal, StabilitySignal::Stable);
    assert!(!cs_cmp.instability_flagged);
    assert!(!cs_cmp.agreement_policy.agreement_verifies_quote);
    assert!(cs_cmp.baseline_raw_output.contains("estacio\u{0301}n"));
    assert!(cs_cmp.shifted_raw_output.contains("estaci\u{00f3}n"));
    Ok(())
}

#[test]
fn short_overlapping_turns_produce_explicit_timing_ambiguity() -> TestResult {
    let recording = sample_recording(60_000, Vec::new());
    let overlap_plan = plan_quote(&recording, "q-overlap-turns", 30_000, 33_000, "wait no yes")?;
    let overlap_cmp = compare_paired_passes(
        &PairedPassInput {
            baseline: pass(
                &overlap_plan,
                WindowPassLabel::Baseline,
                "wait / no yes",
                vec![
                    simple_cue(2_000, 3_600, "wait"),
                    simple_cue(3_100, 4_900, "no yes"),
                ],
                200,
            ),
            shifted: pass(
                &overlap_plan,
                WindowPassLabel::Shifted,
                "wait no yes",
                vec![simple_cue(1_500, 4_500, "wait no yes")],
                210,
            ),
            plan: overlap_plan,
        },
        ComparisonNormalization::NfcWhitespaceExact,
    )?;
    assert_eq!(overlap_cmp.signal, StabilitySignal::Ambiguous);
    assert!(!overlap_cmp.instability_flagged);
    assert!(overlap_cmp.timing_ambiguities.iter().any(|item| matches!(
        item,
        TimingAmbiguity::OverlappingCuesInPass {
            pass: WindowPassLabel::Baseline,
            ..
        }
    )));
    Ok(())
}

#[test]
fn straddling_cue_without_word_timings_is_ambiguous_and_profile_mismatch_fails_closed() -> TestResult
{
    let recording = sample_recording(60_000, Vec::new());
    let plan = plan_quote(&recording, "q-straddle", 12_000, 15_000, "port authority")?;

    let ambiguous = compare_paired_passes(
        &PairedPassInput {
            baseline: pass(
                &plan,
                WindowPassLabel::Baseline,
                "said port authority",
                vec![simple_cue(1_000, 4_000, "said port authority")],
                150,
            ),
            shifted: pass(
                &plan,
                WindowPassLabel::Shifted,
                "port authority",
                vec![simple_cue(1_500, 4_500, "port authority")],
                160,
            ),
            plan: plan.clone(),
        },
        ComparisonNormalization::NfcWhitespaceExact,
    )?;
    assert_eq!(ambiguous.signal, StabilitySignal::Ambiguous);
    assert!(matches!(
        ambiguous.timing_ambiguities.as_slice(),
        [
            TimingAmbiguity::CueStraddlesQuoteBoundaryWithoutWordTimings {
                pass: WindowPassLabel::Baseline,
                ..
            }
        ]
    ));

    let mut mismatched = pass(&plan, WindowPassLabel::Shifted, "", Vec::new(), 100);
    mismatched.decoder_profile = "language=en;vad=off".to_owned();
    let err = compare_paired_passes(
        &PairedPassInput {
            baseline: pass(&plan, WindowPassLabel::Baseline, "", Vec::new(), 100),
            shifted: mismatched,
            plan,
        },
        ComparisonNormalization::NfcWhitespaceExact,
    );
    assert!(matches!(err, Err(QuoteStabilityError::PassMismatch(_))));
    Ok(())
}

#[test]
fn word_level_timings_isolate_quote_words_from_outside_negative_control() -> TestResult {
    let recording = sample_recording(60_000, Vec::new());
    let plan = plan_quote(&recording, "q-word-iso", 12_000, 15_000, "port authority")?;
    let baseline = pass(
        &plan,
        WindowPassLabel::Baseline,
        "said port authority",
        vec![WindowCue {
            start_offset_ms: 1_000,
            end_offset_ms: 4_500,
            raw_text: "said port authority".to_owned(),
            words: vec![
                TimedWord {
                    start_offset_ms: 1_000,
                    end_offset_ms: 1_900,
                    raw_text: "said".to_owned(),
                },
                TimedWord {
                    start_offset_ms: 2_000,
                    end_offset_ms: 3_000,
                    raw_text: "port".to_owned(),
                },
                TimedWord {
                    start_offset_ms: 3_100,
                    end_offset_ms: 4_500,
                    raw_text: "authority".to_owned(),
                },
            ],
        }],
        150,
    );
    let shifted = pass(
        &plan,
        WindowPassLabel::Shifted,
        "noted port authority",
        vec![WindowCue {
            start_offset_ms: 500,
            end_offset_ms: 4_000,
            raw_text: "noted port authority".to_owned(),
            words: vec![
                TimedWord {
                    start_offset_ms: 500,
                    end_offset_ms: 1_400,
                    raw_text: "noted".to_owned(),
                },
                TimedWord {
                    start_offset_ms: 1_500,
                    end_offset_ms: 2_500,
                    raw_text: "port".to_owned(),
                },
                TimedWord {
                    start_offset_ms: 2_600,
                    end_offset_ms: 4_000,
                    raw_text: "authority".to_owned(),
                },
            ],
        }],
        160,
    );

    let isolated = compare_paired_passes(
        &PairedPassInput {
            plan,
            baseline,
            shifted,
        },
        ComparisonNormalization::NfcWhitespaceExact,
    )?;
    assert_eq!(isolated.timing_ambiguities, Vec::<TimingAmbiguity>::new());
    assert_eq!(isolated.signal, StabilitySignal::OutsideOnlyNegativeControl);
    assert!(!isolated.instability_flagged);
    assert_eq!(isolated.baseline_inside_tokens, vec!["port", "authority"]);
    assert_eq!(isolated.shifted_inside_tokens, vec!["port", "authority"]);
    Ok(())
}

#[test]
fn merged_overlapping_replay_intervals_charge_once_and_require_full_span_coverage() -> TestResult {
    let merged = merge_intervals(&[
        TimeSpanMs::new(10_000, 14_000)?,
        TimeSpanMs::new(12_000, 16_000)?,
        TimeSpanMs::new(20_000, 22_000)?,
    ]);
    assert_eq!(
        merged,
        vec![
            TimeSpanMs::new(10_000, 16_000)?,
            TimeSpanMs::new(20_000, 22_000)?
        ]
    );
    assert!(interval_covered_by_merged(
        TimeSpanMs::new(11_000, 15_000)?,
        &merged
    ));
    assert!(!interval_covered_by_merged(
        TimeSpanMs::new(15_000, 21_000)?,
        &merged
    ));

    let rec = EvaluatedRecording {
        recording_id: "rec-overlap-01".to_owned(),
        revision: 1,
        language: "en".to_owned(),
        split: SplitKind::Holdout,
        material: MaterialKind::AuthorizedSpeech,
        duration_ms: 100_000,
        missing_audio_gaps: Vec::new(),
        labels: vec![ListenerLabel {
            span: TimeSpanMs::new(11_000, 15_000)?,
            listener_a: ListenerRating::Unsupported,
            listener_b: ListenerRating::Unsupported,
        }],
        candidates: vec![
            candidate(
                "rec-overlap-01",
                1,
                "ov-a",
                TimeSpanMs::new(10_000, 14_000)?,
                CandidateSignal::Changed,
                100,
            ),
            candidate(
                "rec-overlap-01",
                1,
                "ov-b",
                TimeSpanMs::new(12_000, 16_000)?,
                CandidateSignal::Changed,
                100,
            ),
        ],
    };

    let partial = evaluate_decision_rule(
        std::slice::from_ref(&rec),
        EvalConfig {
            budget_per_mille: 40,
            ..EvalConfig::default()
        },
    )?;
    assert_eq!(
        partial.groups[0].equal_budget.ranked_targeted.heard_ms,
        4_000
    );
    assert_eq!(
        partial.groups[0]
            .equal_budget
            .ranked_targeted
            .consensus_unsupported
            .spans
            .reviewed,
        0
    );

    let full_merged = evaluate_decision_rule(
        &[rec],
        EvalConfig {
            budget_per_mille: 60,
            ..EvalConfig::default()
        },
    )?;
    let ranked = &full_merged.groups[0].equal_budget.ranked_targeted;
    assert_eq!(ranked.heard_ms, 6_000);
    assert_eq!(ranked.merged_interval_count, 1);
    assert_eq!(ranked.consensus_unsupported.spans.reviewed, 1);
    assert_eq!(ranked.consensus_unsupported.spans.recall, Some(1.0));
    Ok(())
}

fn speech_audit_recording() -> Result<EvaluatedRecording, QuoteStabilityError> {
    Ok(EvaluatedRecording {
        recording_id: "rec-speech-audit".to_owned(),
        revision: 2,
        language: "es".to_owned(),
        split: SplitKind::Holdout,
        material: MaterialKind::AuthorizedSpeech,
        duration_ms: 60_000,
        missing_audio_gaps: Vec::new(),
        labels: vec![
            label(
                12_000,
                15_000,
                ListenerRating::Unsupported,
                ListenerRating::Unsupported,
            )?,
            label(
                20_000,
                22_000,
                ListenerRating::Supported,
                ListenerRating::Supported,
            )?,
            label(
                30_000,
                33_000,
                ListenerRating::Supported,
                ListenerRating::Unsupported,
            )?,
            label(
                40_000,
                43_000,
                ListenerRating::Unsupported,
                ListenerRating::Unsupported,
            )?,
        ],
        candidates: vec![
            candidate(
                "rec-speech-audit",
                2,
                "q-changed-err",
                TimeSpanMs::new(12_000, 15_000)?,
                CandidateSignal::Changed,
                400,
            ),
            candidate(
                "rec-speech-audit",
                2,
                "q-edge-name-fa",
                TimeSpanMs::new(20_000, 22_000)?,
                CandidateSignal::Changed,
                350,
            ),
            candidate(
                "rec-speech-audit",
                2,
                "q-stable-disagree",
                TimeSpanMs::new(30_000, 33_000)?,
                CandidateSignal::Stable,
                300,
            ),
            candidate(
                "rec-speech-audit",
                2,
                "q-stable-consensus-err",
                TimeSpanMs::new(40_000, 43_000)?,
                CandidateSignal::Stable,
                310,
            ),
            candidate(
                "rec-speech-audit",
                2,
                "q-outside-ctrl",
                TimeSpanMs::new(50_000, 52_000)?,
                CandidateSignal::OutsideOnlyNegativeControl,
                200,
            ),
        ],
    })
}

#[test]
fn stable_wrong_words_legitimate_names_near_edges_and_listener_disagreement_stratum() -> TestResult
{
    let rec = speech_audit_recording()?;

    let report = evaluate_decision_rule(
        &[rec],
        EvalConfig {
            budget_per_mille: 84,
            ..EvalConfig::default()
        },
    )?;

    let group = &report.groups[0];
    assert_eq!(group.extra_inference_ms, 1_560);
    let ranked = &group.equal_budget.ranked_targeted;
    assert_eq!(ranked.listener_a.spans.total, 2);
    assert_eq!(ranked.listener_b.spans.total, 3);
    assert_eq!(ranked.consensus_unsupported.spans.total, 2);
    assert_eq!(ranked.disagreement_stratum.total, 1);
    assert_eq!(ranked.disagreement_stratum.reviewed, 0);
    assert_eq!(ranked.consensus_unsupported.spans.reviewed, 1);
    assert_eq!(ranked.consensus_unsupported.spans.missed, 1);
    assert_eq!(ranked.consensus_unsupported.missed_stable_errors, 1);
    assert_eq!(ranked.listener_b.missed_stable_errors, 2);
    assert_eq!(ranked.consensus_unsupported.false_alarm_windows, 1);
    assert!((ranked.listening_minutes_per_recorded_hour - 5.04).abs() < 0.05);
    assert!(matches!(
        group.matched_recall.consensus_unsupported,
        MatchedRecallOutcome::FailedTenfoldReduction { .. }
    ));
    assert!(matches!(
        report.decision,
        CandidateDecision::Rejected { .. }
    ));
    Ok(())
}

#[test]
fn recording_split_leakage_is_rejected_fail_closed() {
    let train = EvaluatedRecording {
        recording_id: "shared-rec-99".to_owned(),
        revision: 1,
        language: "fr".to_owned(),
        split: SplitKind::Train,
        material: MaterialKind::AuthorizedSpeech,
        duration_ms: 30_000,
        missing_audio_gaps: Vec::new(),
        labels: Vec::new(),
        candidates: Vec::new(),
    };
    let holdout = EvaluatedRecording {
        split: SplitKind::Holdout,
        ..train.clone()
    };

    let err = evaluate_decision_rule(&[train, holdout], EvalConfig::default());
    assert_eq!(
        err,
        Err(QuoteStabilityError::RecordingSplitLeakage {
            recording_id: "shared-rec-99".to_owned()
        })
    );
}

#[test]
fn unattainable_recall_is_surfaced_explicitly_when_target_is_outside_complete_pairs() -> TestResult
{
    let rec = EvaluatedRecording {
        recording_id: "rec-unattainable".to_owned(),
        revision: 1,
        language: "ar".to_owned(),
        split: SplitKind::Holdout,
        material: MaterialKind::AuthorizedSpeech,
        duration_ms: 60_000,
        missing_audio_gaps: Vec::new(),
        labels: vec![
            ListenerLabel {
                span: TimeSpanMs::new(12_000, 15_000)?,
                listener_a: ListenerRating::Unsupported,
                listener_b: ListenerRating::Unsupported,
            },
            ListenerLabel {
                span: TimeSpanMs::new(500, 1_500)?,
                listener_a: ListenerRating::Unsupported,
                listener_b: ListenerRating::Unsupported,
            },
        ],
        candidates: vec![
            candidate(
                "rec-unattainable",
                1,
                "q-ok",
                TimeSpanMs::new(12_000, 15_000)?,
                CandidateSignal::Changed,
                250,
            ),
            candidate(
                "rec-unattainable",
                1,
                "q-edge-incomplete",
                TimeSpanMs::new(500, 1_500)?,
                CandidateSignal::Incomplete {
                    reasons: vec![IncompletePairReason::ExceedsRecordingStart {
                        pass: WindowPassLabel::Baseline,
                        shortfall_ms: 1_500,
                    }],
                },
                0,
            ),
        ],
    };

    let report = evaluate_decision_rule(&[rec], EvalConfig::default())?;
    let group = &report.groups[0];
    assert_eq!(group.incomplete_candidates, 1);
    assert!(matches!(
        group.matched_recall.consensus_unsupported,
        MatchedRecallOutcome::UnattainableRecall {
            target_recall_bps: 10_000,
            ranked_max_recall,
            full_max_recall,
            ..
        } if (ranked_max_recall - 0.5).abs() < 1e-12 && (full_max_recall - 1.0).abs() < 1e-12
    ));
    assert!(matches!(
        report.decision,
        CandidateDecision::Rejected { ref reasons }
        if reasons.iter().any(|r| matches!(r, RejectionReason::UnattainableRecall { .. }))
    ));
    Ok(())
}

#[test]
fn synthetic_silence_only_gain_is_rejected_even_when_exceeding_tenfold_reduction() -> TestResult {
    let mut synthetic_only = Vec::new();
    for idx in 0..3_u64 {
        let id = format!("synth-silence-{idx}");
        let mut candidates = vec![candidate(
            &id,
            1,
            &format!("q-hit-{idx}"),
            TimeSpanMs::new(10_000, 12_000)?,
            CandidateSignal::Changed,
            80,
        )];
        for filler in 0..10_u64 {
            let start = 20_000 + filler * 5_000;
            candidates.push(candidate(
                &id,
                1,
                &format!("q-stable-{idx}-{filler}"),
                TimeSpanMs::new(start, start + 3_000)?,
                CandidateSignal::Stable,
                80,
            ));
        }
        synthetic_only.push(EvaluatedRecording {
            recording_id: id,
            revision: 1,
            language: "en".to_owned(),
            split: SplitKind::Holdout,
            material: MaterialKind::SyntheticSilence,
            duration_ms: 100_000,
            missing_audio_gaps: Vec::new(),
            labels: vec![ListenerLabel {
                span: TimeSpanMs::new(10_000, 12_000)?,
                listener_a: ListenerRating::Unsupported,
                listener_b: ListenerRating::Unsupported,
            }],
            candidates,
        });
    }

    let report = evaluate_decision_rule(&synthetic_only, EvalConfig::default())?;
    assert!(matches!(
        report.groups[0].matched_recall.consensus_unsupported,
        MatchedRecallOutcome::MeetsThreshold { .. }
    ));
    assert_eq!(
        report.decision,
        CandidateDecision::Rejected {
            reasons: vec![RejectionReason::GainConfinedToSyntheticSilence]
        }
    );

    let mut mixed = synthetic_only;
    mixed.push(EvaluatedRecording {
        recording_id: "real-speech-fail".to_owned(),
        revision: 1,
        language: "en".to_owned(),
        split: SplitKind::Holdout,
        material: MaterialKind::AuthorizedSpeech,
        duration_ms: 30_000,
        missing_audio_gaps: Vec::new(),
        labels: vec![ListenerLabel {
            span: TimeSpanMs::new(10_000, 15_000)?,
            listener_a: ListenerRating::Unsupported,
            listener_b: ListenerRating::Unsupported,
        }],
        candidates: vec![candidate(
            "real-speech-fail",
            1,
            "q-slow",
            TimeSpanMs::new(10_000, 15_000)?,
            CandidateSignal::Changed,
            200,
        )],
    });
    let mixed_report = evaluate_decision_rule(&mixed, EvalConfig::default())?;
    assert!(matches!(
        mixed_report.decision,
        CandidateDecision::Rejected { ref reasons }
        if reasons.contains(&RejectionReason::GainConfinedToSyntheticSilence)
    ));
    Ok(())
}

#[test]
fn authorized_speech_meeting_tenfold_and_random_advantage_passes_with_recording_bootstrap_ci()
-> TestResult {
    let mut recordings = vec![EvaluatedRecording {
        recording_id: "train-001".to_owned(),
        revision: 1,
        language: "sw".to_owned(),
        split: SplitKind::Train,
        material: MaterialKind::AuthorizedSpeech,
        duration_ms: 60_000,
        missing_audio_gaps: Vec::new(),
        labels: Vec::new(),
        candidates: Vec::new(),
    }];

    for (lang, count) in [("sw", 3_u64), ("hi", 2_u64)] {
        for idx in 0..count {
            let id = format!("holdout-{lang}-{idx}");
            let mut candidates = vec![candidate(
                &id,
                1,
                &format!("q-hit-{lang}-{idx}"),
                TimeSpanMs::new(10_000, 12_000)?,
                CandidateSignal::Changed,
                150,
            )];
            for filler in 0..10_u64 {
                let start = 20_000 + filler * 6_000;
                candidates.push(candidate(
                    &id,
                    1,
                    &format!("q-stable-{lang}-{idx}-{filler}"),
                    TimeSpanMs::new(start, start + 3_000)?,
                    CandidateSignal::Stable,
                    120,
                ));
            }
            recordings.push(EvaluatedRecording {
                recording_id: id,
                revision: 1,
                language: lang.to_owned(),
                split: SplitKind::Holdout,
                material: MaterialKind::AuthorizedSpeech,
                duration_ms: 120_000,
                missing_audio_gaps: Vec::new(),
                labels: vec![ListenerLabel {
                    span: TimeSpanMs::new(10_000, 12_000)?,
                    listener_a: ListenerRating::Unsupported,
                    listener_b: ListenerRating::Unsupported,
                }],
                candidates,
            });
        }
    }

    let config = EvalConfig {
        budget_per_mille: 50,
        target_recall_bps: 10_000,
        min_reduction_factor: 10,
        seed: 42,
        bootstrap_samples: 500,
    };
    let first = evaluate_decision_rule(&recordings, config)?;
    let second = evaluate_decision_rule(&recordings, config)?;
    assert_eq!(first, second);
    assert_eq!(first.train_recordings_excluded, 1);
    assert_eq!(first.holdout_recordings_evaluated, 5);
    assert_eq!(first.decision, CandidateDecision::PassesOfflineDecisionRule);
    assert!(!first.agreement_policy.agreement_verifies_quote);

    for group in &first.groups {
        assert!(matches!(
            group.matched_recall.consensus_unsupported,
            MatchedRecallOutcome::MeetsThreshold {
                achieved_reduction_factor,
                ..
            } if achieved_reduction_factor >= 10.0
        ));
        let ci = group
            .equal_budget
            .ranked_targeted
            .consensus_unsupported
            .spans
            .recording_recall_ci_95
            .as_ref();
        assert!(ci.is_some());
        if let Some(interval) = ci {
            assert!(interval.lower <= interval.upper);
            assert_eq!(interval.samples, 500);
            assert_eq!(interval.seed, 42);
        }
    }
    Ok(())
}

#[test]
fn stability_harness_never_alters_published_transcript_cues_or_suppresses_monitor_hits()
-> TestResult {
    let published_cues = vec![
        RecognitionCue {
            ordinal: 0,
            start_us: 12_000_000,
            end_us: 15_000_000,
            script: "Minister announced emergency port closure".to_owned(),
        },
        RecognitionCue {
            ordinal: 1,
            start_us: 20_000_000,
            end_us: 23_000_000,
            script: "Port ferry resumes tomorrow morning".to_owned(),
        },
    ];
    let snapshot_before = published_cues.clone();
    let monitor = MonitorSpec {
        name: "Port watch".to_owned(),
        goal: "Track port disruption mentions".to_owned(),
        terms: vec![MonitorTerm {
            language: "en".to_owned(),
            text: "port".to_owned(),
        }],
        sources: vec!["src-01".to_owned()],
        candidate_sources: Vec::new(),
        schedules: Vec::new(),
        daily_audio_seconds: 600,
        total_audio_seconds: 3_600,
        recognition_profile: None,
        translation_profile: None,
        translation_target: None,
        capture: None,
    };
    monitor.validate()?;

    let find_hits = |cues: &[RecognitionCue]| -> Vec<u32> {
        cues.iter()
            .filter(|cue| {
                monitor
                    .terms
                    .iter()
                    .any(|t| term_matches(&t.text, &cue.script))
            })
            .map(|cue| cue.ordinal)
            .collect()
    };
    let hits_before = find_hits(&published_cues);
    assert_eq!(hits_before, vec![0, 1]);

    let recording = sample_recording(60_000, Vec::new());
    let cmp0 = compare_cue_pair(
        &recording,
        "cue-0",
        &published_cues[0],
        "Minister announced emergency port closure",
        "Minister announced emergency court closure",
        180,
    )?;
    assert_eq!(cmp0.signal, StabilitySignal::Changed);

    let cmp1 = compare_cue_pair(
        &recording,
        "cue-1",
        &published_cues[1],
        "Port ferry resumes tomorrow morning",
        "Port ferry resumes tomorrow morning",
        170,
    )?;
    assert_eq!(cmp1.signal, StabilitySignal::Stable);
    assert!(!cmp1.agreement_policy.agreement_verifies_quote);

    let eval_rec = EvaluatedRecording {
        recording_id: recording.recording_id.clone(),
        revision: recording.revision,
        language: "en".to_owned(),
        split: SplitKind::Holdout,
        material: MaterialKind::AuthorizedSpeech,
        duration_ms: recording.duration_ms,
        missing_audio_gaps: Vec::new(),
        labels: vec![label(
            12_000,
            15_000,
            ListenerRating::Unsupported,
            ListenerRating::Unsupported,
        )?],
        candidates: vec![
            EvaluatedCandidate::from_comparison(&cmp0),
            EvaluatedCandidate::from_comparison(&cmp1),
        ],
    };
    let _eval_report = evaluate_decision_rule(&[eval_rec], EvalConfig::default())?;

    assert_eq!(published_cues, snapshot_before);
    assert_eq!(find_hits(&published_cues), hits_before);
    Ok(())
}

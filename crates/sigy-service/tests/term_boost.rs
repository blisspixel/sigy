//! Integration tests and planted negative controls for offline monitor term recall
//! and term-boosted candidate pass evaluation (#87).

use sigy_service::monitor::term_matches;
use sigy_service::recognition::quote_stability::{MaterialKind, SplitKind, TimeSpanMs};
use sigy_service::recognition::term_boost::{
    BoostDecision, BoostRejectionReason, BoostedCandidateRecord, CANDIDATE_NOT_THE_RECORD_NOTICE,
    CandidateIsolationInput, CandidateIsolationViolation, DEFAULT_HOTWORD_WEIGHT,
    HotwordSkipReason, McpCandidatePolicy, ModelHotwordCapabilities, MonitorTermSpec,
    PairedTermClip, TERM_MATCHER_ID, TermBoostError, TermBoostEvalConfig, TermScanCoverage,
    check_candidate_isolation, compile_hotwords, evaluate_term_boost_pass,
};

fn term(id: &str, lang: &str, literal: &str, neg: bool) -> MonitorTermSpec {
    MonitorTermSpec {
        id: id.to_owned(),
        language: lang.to_owned(),
        term: literal.to_owned(),
        weight: DEFAULT_HOTWORD_WEIGHT,
        negative_control: neg,
    }
}

fn make_holdout_batch(
    count: usize,
    baseline_hits: usize,
    boosted_hits: usize,
    boosted_false_insertions: usize,
    boosted_cpu_ms: u64,
    material: MaterialKind,
) -> (Vec<PairedTermClip>, Vec<MonitorTermSpec>) {
    let terms = vec![
        term("en-target", "en", "Aurelia Maritime", false),
        term("en-neg", "en", "Zephyr Holdings", true),
    ];
    let mut clips = Vec::with_capacity(count + 2);

    // Tuning split clips must be excluded from holdout scoring.
    clips.push(PairedTermClip {
        clip_id: "tune-0".to_owned(),
        recording_id: "rec-tune-0".to_owned(),
        language: "en".to_owned(),
        split: SplitKind::Train,
        material,
        audio_duration_ms: 120_000,
        baseline_cpu_ms: 12_000,
        boosted_cpu_ms: 14_000,
        reference_text: "Aurelia Maritime filed notice".to_owned(),
        baseline_text: "aurora maritime filed notice".to_owned(),
        boosted_text: "Aurelia Maritime filed notice".to_owned(),
    });

    for idx in 0..count {
        let base_text = if idx < baseline_hits {
            "Report from Aurelia Maritime on port capacity."
        } else {
            "Report from aurora maritime on port capacity."
        };
        let mut boost_text = if idx < boosted_hits {
            "Report from Aurelia Maritime on port capacity.".to_owned()
        } else {
            "Report from aurora maritime on port capacity.".to_owned()
        };
        if idx < boosted_false_insertions {
            boost_text.push_str(" Zephyr Holdings also mentioned.");
        }
        clips.push(PairedTermClip {
            clip_id: format!("hold-{idx}"),
            recording_id: format!("rec-hold-{idx}"),
            language: "en".to_owned(),
            split: SplitKind::Holdout,
            material,
            // 120s per clip -> 30 clips = 1.0 audio hour.
            audio_duration_ms: 120_000,
            baseline_cpu_ms: 12_000,
            boosted_cpu_ms,
            reference_text: "Report from Aurelia Maritime on port capacity.".to_owned(),
            baseline_text: base_text.to_owned(),
            boosted_text: boost_text,
        });
    }
    (clips, terms)
}

#[test]
fn qualified_holdout_boost_meets_all_thresholds_and_emits_go() {
    // 30 holdout instances (1.0h audio): baseline 30% (9/30) -> boosted 70% (21/30) = +40 pp gain,
    // 0 false insertions on unspoken negative control, +0.05 RTF overhead.
    let (clips, terms) = make_holdout_batch(30, 9, 21, 0, 18_000, MaterialKind::AuthorizedSpeech);
    let config = TermBoostEvalConfig {
        bootstrap_samples: 200,
        ..TermBoostEvalConfig::default()
    };
    let Ok(report) = evaluate_term_boost_pass(&clips, &terms, &config) else {
        panic!("expected valid evaluation report");
    };

    assert_eq!(report.matcher_id, TERM_MATCHER_ID);
    assert_eq!(report.notice, CANDIDATE_NOT_THE_RECORD_NOTICE);
    assert_eq!(report.decision, BoostDecision::Go);
    assert_eq!(report.rejection_reasons, Vec::<BoostRejectionReason>::new());
    assert_eq!(report.design_clips_excluded, 1);
    assert_eq!(report.holdout_clips_evaluated, 30);
    assert_eq!(report.overall.reference_hits, 30);
    assert_eq!(report.overall.baseline_tp, 9);
    assert_eq!(report.overall.boosted_tp, 21);
    assert_eq!(report.overall.boosted_only_hits, 12);
    assert_eq!(report.overall.baseline_only_hits, 0);
    assert_eq!(report.overall.boosted_negative_control_hits, 0);

    let Some(gain) = report.overall.recall_gain_pp else {
        panic!("expected recall_gain_pp");
    };
    assert!((gain - 40.0).abs() < 1e-6);

    let Some(ref ci) = report.paired_recall_gain_pp_ci else {
        panic!("expected paired bootstrap CI");
    };
    assert!(ci.lower > 0.0 && ci.upper >= ci.lower);

    // Deterministic repeatability across runs.
    let Ok(repeat) = evaluate_term_boost_pass(&clips, &terms, &config) else {
        panic!("expected repeatable evaluation");
    };
    assert_eq!(report, repeat);
}

#[test]
fn negative_control_uncalibrated_boost_with_false_insertions_is_rejected() {
    // Boost raises recall (+40 pp) but injects unspoken negative control 6 times in 1 audio hour
    // -> false insertions/hr/term = 6.0 > 0.5 and precision drops > 10 pp -> NoGo.
    let (clips, terms) = make_holdout_batch(30, 9, 21, 6, 18_000, MaterialKind::AuthorizedSpeech);
    let config = TermBoostEvalConfig {
        bootstrap_samples: 100,
        ..TermBoostEvalConfig::default()
    };
    let Ok(report) = evaluate_term_boost_pass(&clips, &terms, &config) else {
        panic!("expected evaluation report");
    };
    assert_eq!(report.decision, BoostDecision::NoGo);
    assert!(
        report
            .rejection_reasons
            .contains(&BoostRejectionReason::FalseInsertionsExceeded)
    );
    assert!(
        report
            .rejection_reasons
            .contains(&BoostRejectionReason::PrecisionDropExceeded)
    );
    assert_eq!(report.overall.boosted_negative_control_hits, 6);
}

#[test]
fn negative_control_small_recall_gain_high_rtf_underpowered_and_synthetic_fail_closed() {
    let config = TermBoostEvalConfig {
        bootstrap_samples: 100,
        ..TermBoostEvalConfig::default()
    };

    // 1. Recall gain below 20 pp (+10 pp: 12/30 -> 15/30) -> NoGo.
    let (low_gain_clips, terms) =
        make_holdout_batch(30, 12, 15, 0, 18_000, MaterialKind::AuthorizedSpeech);
    let Ok(low_gain) = evaluate_term_boost_pass(&low_gain_clips, &terms, &config) else {
        panic!("low gain eval");
    };
    assert_eq!(low_gain.decision, BoostDecision::NoGo);
    assert!(
        low_gain
            .rejection_reasons
            .contains(&BoostRejectionReason::RecallGainBelowThreshold)
    );

    // 2. Excessive CPU RTF overhead (baseline 0.10 -> boosted 0.90 = +0.80 > 0.50) -> NoGo.
    let (slow_clips, terms) =
        make_holdout_batch(30, 9, 21, 0, 108_000, MaterialKind::AuthorizedSpeech);
    let Ok(slow) = evaluate_term_boost_pass(&slow_clips, &terms, &config) else {
        panic!("slow eval");
    };
    assert_eq!(slow.decision, BoostDecision::NoGo);
    assert!(
        slow.rejection_reasons
            .contains(&BoostRejectionReason::RtfOverheadExceeded)
    );

    // 3. Underpowered sample (10 < 30 instances) -> InsufficientEvidence.
    let (small_clips, terms) =
        make_holdout_batch(10, 3, 8, 0, 18_000, MaterialKind::AuthorizedSpeech);
    let Ok(small) = evaluate_term_boost_pass(&small_clips, &terms, &config) else {
        panic!("small eval");
    };
    assert_eq!(small.decision, BoostDecision::InsufficientEvidence);
    assert!(
        small
            .rejection_reasons
            .contains(&BoostRejectionReason::InsufficientTermInstances)
    );

    // 4. Synthetic-only clips cannot earn Go -> NoGo(SyntheticOnlyData).
    let (synth_clips, terms) =
        make_holdout_batch(30, 9, 21, 0, 18_000, MaterialKind::SyntheticSilence);
    let Ok(synth) = evaluate_term_boost_pass(&synth_clips, &terms, &config) else {
        panic!("synth eval");
    };
    assert_eq!(synth.decision, BoostDecision::NoGo);
    assert!(
        synth
            .rejection_reasons
            .contains(&BoostRejectionReason::SyntheticOnlyData)
    );
}

#[test]
fn candidate_isolation_blocks_leaks_to_record_readers_and_mcp_corrections() {
    let Ok(span) = TimeSpanMs::new(4_000, 7_000) else {
        panic!("span");
    };
    let Ok(c1) = BoostedCandidateRecord::new(
        "rec-1",
        "rev-1",
        "t-1",
        "Aurelia Maritime",
        "en",
        span,
        "Aurelia Maritime statement",
        "parakeet-tdt-0.6b-v3-int8",
        1.5,
        true,
    ) else {
        panic!("candidate");
    };
    let Ok(c2) = BoostedCandidateRecord::new(
        "rec-2",
        "rev-2",
        "t-1",
        "Aurelia Maritime",
        "en",
        span,
        "Aurelia Maritime second clip",
        "parakeet-tdt-0.6b-v3-int8",
        1.5,
        true,
    ) else {
        panic!("candidate 2");
    };

    // Clean state: c1 unpromoted & absent from all readers; c2 explicitly promoted by listener.
    let clean = CandidateIsolationInput {
        mcp_policy: McpCandidatePolicy::Denied,
        candidate_ids: vec![c1.candidate_id.clone(), c2.candidate_id.clone()],
        promoted_correction_candidate_ids: vec![c2.candidate_id.clone()],
        monitor_match_ids: vec![c2.candidate_id.clone()],
        analysis_search_ids: vec![c2.candidate_id.clone()],
        task_evidence_ids: vec![c2.candidate_id.clone()],
        report_bundle_ids: vec![c2.candidate_id.clone()],
        mcp_exposed_candidate_ids: Vec::new(),
        mcp_auto_promoted_candidate_ids: Vec::new(),
    };
    let clean_audit = check_candidate_isolation(&clean);
    assert!(clean_audit.isolated);
    assert_eq!(
        clean_audit.violations,
        Vec::<CandidateIsolationViolation>::new()
    );

    // Planted leak across every reader surface + MCP Denied exposure + MCP auto-promotion.
    let leaked = CandidateIsolationInput {
        mcp_policy: McpCandidatePolicy::Denied,
        candidate_ids: vec![c1.candidate_id.clone()],
        promoted_correction_candidate_ids: Vec::new(),
        monitor_match_ids: vec![c1.candidate_id.clone()],
        analysis_search_ids: vec![c1.candidate_id.clone()],
        task_evidence_ids: vec![c1.candidate_id.clone()],
        report_bundle_ids: vec![c1.candidate_id.clone()],
        mcp_exposed_candidate_ids: vec![c1.candidate_id.clone()],
        mcp_auto_promoted_candidate_ids: vec![c1.candidate_id.clone()],
    };
    let leak_audit = check_candidate_isolation(&leaked);
    assert!(!leak_audit.isolated);
    assert_eq!(leak_audit.violations.len(), 6);
    assert!(matches!(
        leak_audit.violations[0],
        CandidateIsolationViolation::MonitorMatchesLeak { .. }
    ));
    assert!(matches!(
        leak_audit.violations[4],
        CandidateIsolationViolation::McpReadPolicyViolation { .. }
    ));
    assert!(matches!(
        leak_audit.violations[5],
        CandidateIsolationViolation::McpUnconfirmedPromotion { .. }
    ));
}

#[test]
fn hotword_compilation_and_matcher_preserve_exact_monitor_semantics() {
    // Monitor comparator is case-insensitive literal containment with no diacritic folding.
    assert!(term_matches("San José", "report from san josé port"));
    assert!(!term_matches("San José", "report from san jose port"));

    let caps = ModelHotwordCapabilities::european_latin_only("test-latin-tdt");
    let specs = vec![
        term("t-en", "en", "Port Authority", false),
        term("t-pt", "pt", "São Paulo", false),
        term("t-ar", "ar", "القاهرة", false),
        term("t-en-nonlatin", "en", "Port 東京", false),
    ];
    let Ok(plan) = compile_hotwords(&caps, &specs) else {
        panic!("expected latin plan");
    };
    assert_eq!(plan.boostable.len(), 2);
    assert_eq!(plan.skipped.len(), 2);
    assert_eq!(
        plan.skipped[0].reason,
        HotwordSkipReason::UnsupportedLanguage
    );
    assert_eq!(
        plan.skipped[1].reason,
        HotwordSkipReason::UnencodableCharacter
    );

    // Invalid control-character term fails closed rather than writing broken hotwords file.
    let bad = vec![term("t-bad", "en", "Bad\nTerm", false)];
    assert!(matches!(
        compile_hotwords(&caps, &bad),
        Err(TermBoostError::InvalidField {
            field: "term.term",
            ..
        })
    ));

    // Separate scan coverage tracks boosted vs unboosted clips cleanly.
    let mut cov = TermScanCoverage::default();
    cov.record_clip(60_000_000, true, 3);
    cov.record_clip(60_000_000, false, 0);
    assert_eq!(cov.term_scanned_us, 60_000_000);
    assert_eq!(cov.boosted_clips, 1);
    assert_eq!(cov.unboosted_clips, 1);
    assert_eq!(cov.candidate_hits, 3);
}

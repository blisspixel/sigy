use super::*;
use crate::monitor::SourceCoverage;
use crate::recognition::quote_stability::{MaterialKind, SplitKind, TimeSpanMs};

fn term(id: &str, lang: &str, literal: &str, neg: bool) -> MonitorTermSpec {
    MonitorTermSpec {
        id: id.to_owned(),
        language: lang.to_owned(),
        term: literal.to_owned(),
        weight: DEFAULT_HOTWORD_WEIGHT,
        negative_control: neg,
    }
}

#[test]
fn hotword_filter_isolates_unencodable_terms_without_poisoning_list() {
    let caps = ModelHotwordCapabilities::parakeet_tdt_v3_european_25();
    let specs = vec![
        term("en-1", "en", "North Coast", false),
        term("es-1", "es", "San José", false),
        term("sw-1", "sw", "Nairobi", false),
        term("fr-bad", "fr", "Paris 東京", false),
        term("en-dup", "en", "north coast", false),
    ];
    let Ok(plan) = compile_hotwords(&caps, &specs) else {
        panic!("expected valid hotword plan");
    };
    assert_eq!(plan.boostable.len(), 2);
    assert_eq!(plan.skipped.len(), 3);
    assert_eq!(
        plan.skipped[0].reason,
        HotwordSkipReason::UnsupportedLanguage
    );
    assert_eq!(
        plan.skipped[1].reason,
        HotwordSkipReason::UnencodableCharacter
    );
    assert_eq!(
        plan.skipped[2].reason,
        HotwordSkipReason::DuplicateNormalizedTerm
    );
    let rendered = plan.render_hotwords_lines();
    assert!(rendered.contains("North Coast :1.50\n"));
    assert!(rendered.contains("San José :1.50\n"));
    assert_eq!(plan.hotword_list_sha256.len(), 64);
}

#[test]
fn candidate_record_and_coverage_stay_separate_from_transcribed_record() {
    let Ok(span) = TimeSpanMs::new(12_000, 15_500) else {
        panic!("valid span");
    };
    let Ok(rec) = BoostedCandidateRecord::new(
        "rec-1",
        "rev-1",
        "t-1",
        "Kenyatta",
        "sw",
        span,
        "minister Kenyatta addressed",
        "parakeet-tdt-0.6b-v3-int8",
        1.5,
        true,
    ) else {
        panic!("valid candidate record");
    };
    assert!(rec.candidate_id.starts_with("cand-"));
    assert!(!rec.promoted_by_correction);
    assert_eq!(rec.notice, CANDIDATE_NOT_THE_RECORD_NOTICE);

    let source_cov = SourceCoverage {
        source: "src-1".to_owned(),
        transcribed: 1,
        transcribed_us: 30_000_000,
        ..SourceCoverage::default()
    };
    let mut scan_cov = TermScanCoverage::default();
    scan_cov.record_clip(15_000_000, true, 2);
    scan_cov.record_clip(10_000_000, false, 0);
    assert_eq!(source_cov.transcribed_us, 30_000_000);
    assert_eq!(scan_cov.term_scanned_us, 15_000_000);
    assert_eq!(scan_cov.boosted_clips, 1);
    assert_eq!(scan_cov.unboosted_clips, 1);
    assert_eq!(scan_cov.candidate_hits, 2);
}

#[test]
fn split_leakage_and_negative_control_in_reference_fail_closed() {
    let terms = vec![
        term("en-1", "en", "Harbor Authority", false),
        term("en-neg", "en", "Phantom Corp", true),
    ];
    let leaky = vec![
        PairedTermClip {
            clip_id: "c-tune".to_owned(),
            recording_id: "rec-shared".to_owned(),
            language: "en".to_owned(),
            split: SplitKind::Train,
            material: MaterialKind::AuthorizedSpeech,
            audio_duration_ms: 10_000,
            baseline_cpu_ms: 1_000,
            boosted_cpu_ms: 1_200,
            reference_text: "Harbor Authority update".to_owned(),
            baseline_text: "harbor update".to_owned(),
            boosted_text: "Harbor Authority update".to_owned(),
        },
        PairedTermClip {
            clip_id: "c-hold".to_owned(),
            recording_id: "rec-shared".to_owned(),
            language: "en".to_owned(),
            split: SplitKind::Holdout,
            material: MaterialKind::AuthorizedSpeech,
            audio_duration_ms: 10_000,
            baseline_cpu_ms: 1_000,
            boosted_cpu_ms: 1_200,
            reference_text: "Harbor Authority update".to_owned(),
            baseline_text: "harbor update".to_owned(),
            boosted_text: "Harbor Authority update".to_owned(),
        },
    ];
    let err = evaluate_term_boost_pass(&leaky, &terms, &TermBoostEvalConfig::default());
    assert!(matches!(err, Err(TermBoostError::SplitLeakage { .. })));

    let bad_neg = vec![PairedTermClip {
        clip_id: "c-bad-neg".to_owned(),
        recording_id: "rec-2".to_owned(),
        language: "en".to_owned(),
        split: SplitKind::Holdout,
        material: MaterialKind::AuthorizedSpeech,
        audio_duration_ms: 10_000,
        baseline_cpu_ms: 1_000,
        boosted_cpu_ms: 1_200,
        reference_text: "Phantom Corp actually spoke here".to_owned(),
        baseline_text: "Phantom Corp".to_owned(),
        boosted_text: "Phantom Corp".to_owned(),
    }];
    let neg_err = evaluate_term_boost_pass(&bad_neg, &terms, &TermBoostEvalConfig::default());
    assert!(matches!(
        neg_err,
        Err(TermBoostError::NegativeControlInReference { .. })
    ));
}

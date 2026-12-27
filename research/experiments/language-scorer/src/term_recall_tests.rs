use crate::metrics::NORMALIZATION_ID;
use crate::records::{Candidate, Candidates, Language, Outcome, Reference, References, validate};
use crate::scoring::source_bundle_digest;
use crate::selection::{MANIFEST_SHA256, Partition, sha256, synthetic_selection};
use crate::term_recall::{
    MATCHER_ID, TermCompareDigests, TermEntry, TermScoreDigests, TermSet, compare_terms,
    score_terms, term_matches, validate_terms,
};

#[test]
fn term_matches_ports_monitor_unicode_lowercase_substring_semantics() {
    assert!(term_matches("CAFÉ", "café bar"));
    assert!(!term_matches("cafe", "café bar"));
    assert!(term_matches("أخبار", "نشرة أخبار القاهرة"));
    assert!(term_matches("नमस्ते", "नमस्ते दुनिया"));
    assert!(term_matches("東京", "本日の東京放送"));
    assert!(term_matches("fair", "World FAIR News"));
}

fn base_fixtures(
    partition: Partition,
    cand_overrides: &[(&str, Outcome)],
) -> Result<(crate::selection::Selection, References, Candidates), String> {
    let mut selection = synthetic_selection()?;
    let mut references = Vec::new();
    let mut candidates = Vec::new();
    for (id, asset) in &mut selection.by_id {
        if asset.partition != partition {
            continue;
        }
        let ref_text = match asset.config.as_str() {
            "fr_fr" => "Nouvelles du Café Paris",
            "ar_eg" => "أخبار القاهرة اليوم",
            "hi_in" => "आज की नमस्ते खबर",
            "cmn_hans_cn" => "東京放送新闻",
            _ => "general synthetic speech",
        };
        asset.raw_transcription_sha256 = sha256(ref_text.as_bytes());
        references.push(Reference {
            clip_id: id.clone(),
            text: ref_text.into(),
        });
        let override_outcome = cand_overrides
            .iter()
            .find(|(cid, _)| cid == id)
            .map(|(_, o)| o.clone());
        let outcome = override_outcome.unwrap_or_else(|| Outcome::Recognized {
            text: ref_text.into(),
            language: Language::Unknown {},
        });
        candidates.push(Candidate {
            clip_id: id.clone(),
            outcome,
        });
    }
    Ok((
        selection,
        References {
            schema_version: 1,
            manifest_sha256: MANIFEST_SHA256.into(),
            partition,
            records: references,
        },
        Candidates {
            schema_version: 1,
            manifest_sha256: MANIFEST_SHA256.into(),
            partition,
            normalization_id: NORMALIZATION_ID.into(),
            profile_sha256: sha256(b"synthetic"),
            declared_tuning_partition: Partition::Calibration,
            records: candidates,
        },
    ))
}

#[test]
fn named_term_recall_scores_tps_fns_fps_and_abstentions() -> Result<(), String> {
    let partition = Partition::Calibration;
    let selection = synthetic_selection()?;
    let fr_ids: Vec<String> = selection
        .by_id
        .iter()
        .filter(|(_, a)| a.partition == partition && a.config == "fr_fr")
        .map(|(id, _)| id.clone())
        .collect();
    assert_eq!(fr_ids.len(), 4);

    // One abstention (counts FN for café) and one false positive on fr_fr.
    let overrides = [
        (
            fr_ids[0].clone(),
            Outcome::Abstained {
                reason: "quiet".into(),
            },
        ),
        (
            fr_ids[1].clone(),
            Outcome::Recognized {
                text: "bonjour monde café missing? no, Paris without c-acute".into(),
                language: Language::Unknown {},
            },
        ),
    ];
    let borrowed: Vec<(&str, Outcome)> = overrides
        .iter()
        .map(|(id, o)| (id.as_str(), o.clone()))
        .collect();
    let (sel, refs, cands) = base_fixtures(partition, &borrowed)?;
    let validated = validate(&sel, partition, refs, cands)?;

    let term_set = validate_terms(
        partition,
        TermSet {
            schema_version: 1,
            manifest_sha256: MANIFEST_SHA256.into(),
            partition,
            terms: vec![
                TermEntry {
                    id: "t-fr-cafe".into(),
                    config: Some("fr_fr".into()),
                    term: "CAFÉ".into(),
                    negative_control: false,
                },
                TermEntry {
                    id: "t-fr-falsepos".into(),
                    config: Some("fr_fr".into()),
                    term: "monde".into(),
                    negative_control: true,
                },
                TermEntry {
                    id: "t-ar".into(),
                    config: Some("ar_eg".into()),
                    term: "أخبار".into(),
                    negative_control: false,
                },
                TermEntry {
                    id: "t-hi".into(),
                    config: Some("hi_in".into()),
                    term: "नमस्ते".into(),
                    negative_control: false,
                },
                TermEntry {
                    id: "t-zh".into(),
                    config: Some("cmn_hans_cn".into()),
                    term: "東京".into(),
                    negative_control: false,
                },
            ],
        },
    )?;

    let report = score_terms(
        &sel,
        partition,
        &validated,
        &term_set,
        TermScoreDigests {
            references: sha256(b"refs"),
            candidates: sha256(b"cands"),
            terms: sha256(b"terms"),
        },
    )?;
    assert_eq!(report.matcher_id, MATCHER_ID);
    // 4 configs * 4 clips true reference hits except fr_fr has 4-1 TP + 1 FN + monde 1 FP:
    // t-fr-cafe: 3 TP, 1 FN; t-fr-falsepos: 0 ref hits, 1 FP; t-ar: 4 TP; t-hi: 4 TP; t-zh: 4 TP.
    assert_eq!(report.total.reference_hits, 16);
    assert_eq!(report.total.true_positives, 15);
    assert_eq!(report.total.false_negatives, 1);
    assert_eq!(report.total.false_positives, 1);
    assert_eq!(report.total.negative_control_pairs, 4);
    assert_eq!(report.total.negative_control_hits, 1);
    assert_eq!(report.by_language["fr_fr"].negative_control_hits, 1);
    assert_eq!(report.by_language["ar_eg"].negative_control_pairs, 0);
    assert_eq!(report.by_language["fr_fr"].terms_with_reference_hits, 1);
    assert_eq!(report.by_language["fr_fr"].macro_term_recall, Some(0.75));
    assert_eq!(report.by_language["en_us"].macro_term_recall, None);
    assert!(report.total.recall_ci.is_some());
    assert!(report.total.precision_ci.is_some());
    assert_eq!(source_bundle_digest().len(), 64);
    Ok(())
}

#[test]
fn paired_term_compare_tracks_mcnemar_discordant_hits_and_positive_delta() -> Result<(), String> {
    let partition = Partition::Calibration;
    let selection = synthetic_selection()?;
    let en_ids: Vec<String> = selection
        .by_id
        .iter()
        .filter(|(_, a)| a.partition == partition && a.config == "en_us")
        .map(|(id, _)| id.clone())
        .collect();

    let (sel, refs, mut cands_a) = base_fixtures(partition, &[])?;
    let (_, _, cands_b) = base_fixtures(partition, &[])?;
    for c in &mut cands_a.records {
        if c.clip_id == en_ids[0] || c.clip_id == en_ids[1] || c.clip_id == en_ids[2] {
            c.outcome = Outcome::Recognized {
                text: "omitted target".into(),
                language: Language::Unknown {},
            };
        }
    }
    let val_a = validate(&sel, partition, refs.clone(), cands_a)?;
    let val_b = validate(&sel, partition, refs, cands_b)?;
    let terms = validate_terms(
        partition,
        TermSet {
            schema_version: 1,
            manifest_sha256: MANIFEST_SHA256.into(),
            partition,
            terms: vec![
                TermEntry {
                    id: "en-speech".into(),
                    config: Some("en_us".into()),
                    term: "SYNTHETIC".into(),
                    negative_control: false,
                },
                TermEntry {
                    id: "en-control".into(),
                    config: Some("en_us".into()),
                    term: "target".into(),
                    negative_control: true,
                },
            ],
        },
    )?;

    let report = compare_terms(
        &sel,
        partition,
        &val_a,
        &val_b,
        &terms,
        TermCompareDigests {
            references: sha256(b"refs"),
            first_candidate: sha256(b"a"),
            second_candidate: sha256(b"b"),
            terms: sha256(b"terms"),
        },
        123,
    )?;
    assert_eq!(report.total.reference_hits, 4);
    assert_eq!(report.total.evaluated_pairs, 8);
    assert_eq!(report.total.evaluated_clips, 4);
    assert_eq!(report.total.clips_with_reference_hits, 4);
    assert_eq!(report.total.negative_control_pairs, 4);
    assert_eq!(report.total.negative_control_hits_a, 3);
    assert_eq!(report.total.negative_control_hits_b, 0);
    assert_eq!(report.by_language["fr_fr"].evaluated_clips, 0);
    assert_eq!(report.by_language["en_us"].negative_control_hits_a, 3);
    assert_eq!(report.total.true_positives_a, 1);
    assert_eq!(report.total.true_positives_b, 4);
    assert_eq!(report.total.a_only_hits, 0);
    assert_eq!(report.total.b_only_hits, 3);
    assert_eq!(report.total.both_hit, 1);
    assert!(
        report
            .total
            .recall_delta
            .is_some_and(|d| (d - 0.75).abs() < 1e-12)
    );
    assert!(
        report
            .total
            .paired_recall_ci
            .is_some_and(|ci| ci.lower > 0.0 && ci.upper <= 1.0)
    );
    Ok(())
}

#[test]
fn overlapping_literal_scopes_cannot_inflate_support() -> Result<(), String> {
    let entry: TermEntry = serde_json::from_str(r#"{"id":"a","term":"CAFÉ","config":"fr_fr"}"#)
        .map_err(|err| err.to_string())?;
    assert!(!entry.negative_control);
    let check = |term: &str, config: Option<&str>| {
        validate_terms(
            Partition::Calibration,
            TermSet {
                schema_version: 1,
                manifest_sha256: MANIFEST_SHA256.into(),
                partition: Partition::Calibration,
                terms: vec![
                    entry.clone(),
                    TermEntry {
                        id: "b".into(),
                        config: config.map(str::to_owned),
                        term: term.into(),
                        negative_control: true,
                    },
                ],
            },
        )
    };
    assert!(check("café", None).is_err());
    assert!(check("café", Some("fr_fr")).is_err());
    assert!(check("café", Some("es_419")).is_ok());
    assert!(check("cafe\u{301}", None).is_ok());
    assert!(check("  ", None).is_err());
    Ok(())
}

#[test]
fn both_paths_reject_control_present_in_reference() -> Result<(), String> {
    let partition = Partition::Calibration;
    let (sel, refs, cands) = base_fixtures(partition, &[])?;
    let val = validate(&sel, partition, refs, cands)?;
    let terms = validate_terms(
        partition,
        TermSet {
            schema_version: 1,
            manifest_sha256: MANIFEST_SHA256.into(),
            partition,
            terms: vec![TermEntry {
                id: "control".into(),
                config: None,
                term: "PARIS".into(),
                negative_control: true,
            }],
        },
    )?;
    assert!(
        score_terms(
            &sel,
            partition,
            &val,
            &terms,
            TermScoreDigests {
                references: sha256(b"refs"),
                candidates: sha256(b"cands"),
                terms: sha256(b"terms"),
            }
        )
        .is_err_and(|e| e.contains("negative control"))
    );
    assert!(
        compare_terms(
            &sel,
            partition,
            &val,
            &val,
            &terms,
            TermCompareDigests {
                references: sha256(b"refs"),
                first_candidate: sha256(b"a"),
                second_candidate: sha256(b"b"),
                terms: sha256(b"terms"),
            },
            123
        )
        .is_err_and(|e| e.contains("negative control"))
    );
    Ok(())
}

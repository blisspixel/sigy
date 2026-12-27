use super::*;
use serde_json::{Value, json};

const EXAMPLE: &[u8] = include_bytes!("../../quote-review.synthetic.json");

fn example() -> Result<Value, String> {
    serde_json::from_slice(EXAMPLE).map_err(|e| e.to_string())
}

fn evaluate(v: &Value) -> Result<Report, String> {
    score(&serde_json::to_vec(v).map_err(|e| e.to_string())?)
}

#[test]
fn stable_errors_disagreements_and_false_alarms_survive_ranking() -> Result<(), String> {
    let report = score(EXAMPLE)?;
    let g = &report.groups[0];
    assert_eq!(g.full_review_ms, 30000);
    assert_eq!(g.extra_inference_ms, 920);
    assert_eq!(g.signals[&Signal::Incomplete], 1);
    for m in [&g.chronological, &g.random, &g.ranked] {
        assert_eq!(m.heard_ms, 3000);
        assert_eq!(m.listener_b.spans.total, 2);
        assert_eq!(m.listener_a.spans.total, 1);
        assert_eq!(m.disagreement.total, 1);
        assert_eq!(m.uncertain.total, 1);
        assert!(m.consensus.spans.recall_interval.is_none());
    }
    assert_eq!(g.ranked.listener_b.spans.recall, Some(0.5));
    assert_eq!(g.ranked.uncertain.reviewed, 0);
    assert_eq!(g.ranked.consensus.spans.reviewed, 1);
    assert_eq!(g.random.consensus.spans.reviewed, 0);
    assert_eq!(g.random.disagreement.reviewed, 1);
    assert_eq!(g.random.consensus.false_alarm_windows, 1);
    assert_eq!(g.chronological.consensus.false_alarm_windows, 1);
    assert_eq!(g.chronological.consensus.all_spans_at_ms, Some(15000));
    assert_eq!(g.random.consensus.all_spans_at_ms, Some(4000));
    assert_eq!(g.ranked.consensus.all_spans_at_ms, Some(3000));
    assert_eq!(g.matched_recall["consensus"], Comparison::TenfoldAndFaster);
    assert_eq!(g.matched_recall["listener_b"], Comparison::BelowTenfold);
    Ok(())
}

#[test]
fn gap_and_partial_playback_change_the_cost_and_recall() -> Result<(), String> {
    let mut v = example()?;
    v["recordings"][0]["gaps"] = json!([[2000, 2001]]);
    let report = evaluate(&v)?;
    let g = &report.groups[0];
    assert_eq!(g.full_review_ms, 29999);
    assert_eq!(g.budget_ms, 2999);
    assert_eq!(g.ranked.consensus.spans.reviewed, 0);
    assert_eq!(g.ranked.consensus.false_alarm_windows, 0);
    assert_eq!(g.chronological.consensus.all_spans_at_ms, Some(14999));
    assert_eq!(g.matched_recall["consensus"], Comparison::BelowTenfold);
    Ok(())
}

#[test]
fn never_credit_a_missing_or_incomplete_quote() -> Result<(), String> {
    let mut v = example()?;
    v["budget_per_mille"] = json!(1000);
    v["recordings"][0]["gaps"] = json!([[22500, 23000]]);
    v["recordings"][0]["quotes"][2]["signal"] = json!("incomplete");
    v["recordings"][0]["labels"][0]["span"] = json!([500, 1500]);
    let report = evaluate(&v)?;
    let g = &report.groups[0];
    assert_eq!(g.ranked.heard_ms, 4000);
    assert_eq!(g.ranked.consensus.spans.recall, Some(0.0));
    assert_eq!(g.chronological.consensus.spans.recall, Some(1.0));
    assert_eq!(g.matched_recall["consensus"], Comparison::Unreachable);
    assert_eq!(g.signals[&Signal::Incomplete], 2);
    v["recordings"][0]["labels"] = json!([]);
    let report = evaluate(&v)?;
    let g = &report.groups[0];
    assert_eq!(g.matched_recall["consensus"], Comparison::NoTargets);
    assert!(g.ranked.consensus.spans.recall.is_none());
    assert_eq!(g.ranked.consensus.false_alarm_windows, 2);
    Ok(())
}

#[test]
fn outside_only_is_stable_and_ambiguity_outranks_both() -> Result<(), String> {
    let mut v = example()?;
    v["recordings"][0]["quotes"][0]["signal"] = json!("outside_only");
    v["recordings"][0]["labels"][0]["span"] = json!([17000, 17500]);
    let report = evaluate(&v)?;
    let g = &report.groups[0];
    assert_eq!(g.matched_recall["consensus"], Comparison::NoRandomAdvantage);
    assert_eq!(g.ranked.consensus.all_spans_at_ms, Some(500));
    v["recordings"][0]["quotes"][2]["signal"] = json!("ambiguous");
    let report = evaluate(&v)?;
    assert_eq!(
        report.groups[0].ranked.consensus.all_spans_at_ms,
        Some(1500)
    );
    Ok(())
}

#[test]
fn separate_materials_languages_and_splits_and_ignore_input_order() -> Result<(), String> {
    let mut v = example()?;
    let mut rows = Vec::new();
    for (id, lang, material, split) in [
        ("a", "sw", "synthetic", "holdout"),
        ("b", "sw", "synthetic", "holdout"),
        ("c", "sw", "speech", "holdout"),
        ("d", "es", "speech", "holdout"),
        ("e", "sw", "speech", "calibration"),
    ] {
        let mut row = v["recordings"][0].clone();
        row["audio_sha256"] = json!(id.repeat(64));
        row["language"] = json!(lang);
        row["material"] = json!(material);
        row["partition"] = json!(split);
        rows.push(row);
    }
    v["recordings"] = json!(rows);
    let report = evaluate(&v)?;
    assert_eq!(report.excluded_calibration, 1);
    assert_eq!(report.groups.len(), 3);
    assert_eq!(report.groups[2].recordings, 2);
    assert!(
        report.groups[2]
            .random
            .consensus
            .spans
            .recall_interval
            .is_some()
    );
    rows.reverse();
    for row in &mut rows {
        row["quotes"].as_array_mut().ok_or("quotes")?.reverse();
    }
    v["recordings"] = json!(rows);
    assert_eq!(json!(report.groups), json!(evaluate(&v)?.groups));
    Ok(())
}

#[test]
fn reject_invalid_or_contradictory_inputs() -> Result<(), String> {
    for (path, bad) in [
        ("/listeners", json!(["a", "a"])),
        ("/shift_ms", json!(0)),
        ("/shift_ms", json!(2001)),
        ("/budget_per_mille", json!(1001)),
        ("/profile_sha256", json!("bad")),
        ("/recordings/0/gaps", json!([[1000, 1500]])),
        ("/recordings/0/gaps", json!([[15000, 15001]])),
        ("/recordings/0/gaps", json!([[0, 30000]])),
        ("/recordings/0/gaps", json!([[5, 8], [2, 6]])),
        ("/recordings/0/labels/0/span", json!([100, 100])),
        ("/recordings/0/labels/0/span", json!([17000, 18000])),
        ("/recordings/0/quotes/0/span", json!([17000, 18000])),
        ("/recordings/0/quotes/0/signal", json!("incomplete")),
        ("/recordings/0/quotes/3/signal", json!("changed")),
        ("/recordings/0/partition", json!("calibration")),
        ("/recordings/0/duration_ms", json!(u32::MAX)),
        ("/recordings/0/language", json!("\n")),
    ] {
        let mut v = example()?;
        *v.pointer_mut(path).ok_or("missing fixture field")? = bad;
        assert!(evaluate(&v).is_err(), "{path}");
    }
    let mut v = example()?;
    let mut other = v["recordings"][0].clone();
    other["partition"] = json!("calibration");
    v["recordings"]
        .as_array_mut()
        .ok_or("recordings")?
        .push(other);
    assert!(evaluate(&v).is_err());
    assert!(score(br#"{"sensitive text":1}"#).is_err_and(|e| !e.contains("sensitive")));
    Ok(())
}

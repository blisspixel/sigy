use super::{NewsOperation, NewsSnapshot, Operation, Result, render};
use crate::{Cli, Command};
use clap::Parser;
use serde_json::json;

const FIND: [&str; 11] = [
    "sigy",
    "news",
    "find",
    "river",
    "article",
    "daily",
    "item",
    "--revision",
    "1",
    "--term",
    "dam",
];

fn news_operation(args: &[&str]) -> Result<NewsOperation> {
    let Command::News { command } = Cli::try_parse_from(args)?.command else {
        return Err("expected news command".into());
    };
    let Operation::News { command } = command.operation()? else {
        return Err("expected news operation".into());
    };
    Ok(command)
}

#[test]
fn news_find_keeps_audio_optional_and_distinct_from_news_identity() -> Result<()> {
    let NewsOperation::PublishFinding { spec } = news_operation(&FIND)? else {
        return Err("expected publication".into());
    };
    assert_eq!(spec.audio_finding_id, None);
    assert!(
        serde_json::to_value(spec)?
            .get("audio_finding_id")
            .is_none()
    );
    let mut args = FIND.to_vec();
    args.extend([
        "--audio-finding",
        "clip:1_a.b-c",
        "--translation-target",
        "fr",
        "--translation-revision",
        "2",
    ]);
    let NewsOperation::PublishFinding { spec } = news_operation(&args)? else {
        return Err("expected linked publication".into());
    };
    assert_eq!(spec.monitor_id, "river");
    assert_eq!(spec.finding_id, "article");
    assert_eq!(spec.audio_finding_id.as_deref(), Some("clip:1_a.b-c"));
    assert_eq!(spec.translation_revision, Some(2));
    let NewsOperation::ShowFinding {
        monitor_id,
        finding_id,
    } = news_operation(&["sigy", "news", "finding", "river", "article"])?
    else {
        return Err("expected news finding read".into());
    };
    assert_eq!(monitor_id, spec.monitor_id);
    assert_eq!(finding_id, spec.finding_id);
    Ok(())
}

#[test]
fn invalid_audio_finding_ids_are_rejected_before_dispatch() {
    for id in [
        "",
        "two words",
        "other/clip",
        "clip\n",
        "café",
        &"x".repeat(129),
    ] {
        assert!(Cli::try_parse_from(FIND.into_iter().chain(["--audio-finding", id])).is_err());
    }
    assert!(Cli::try_parse_from(FIND.into_iter().chain(["--audio-finding"])).is_err());
}

#[test]
fn finding_list_shows_link_and_detail_shows_cue_with_staleness() -> Result<()> {
    let mut finding = json!({
        "monitor_id": "river", "id": "article", "source_id": "daily", "item_id": "item",
        "item_revision": 1, "stale_item": false, "stale_translation": false,
        "matched_term": "dam", "excerpt": "old dam", "created_ms": 42,
        "audio_finding_id": "clip\u{1b}", "audio_monitor_version": 3
    });
    let mut output = Vec::new();
    let list: NewsSnapshot =
        serde_json::from_value(json!({"sources":[],"items":[],"findings": [finding]}))?;
    render(&mut output, &list)?;
    let text = String::from_utf8(output)?;
    assert!(text.contains("audio=clip audio_monitor_version=3"));
    assert!(!text.contains("Original script"));
    finding["audio"] = json!({
        "monitor_id": "river", "id": "clip\u{1b}", "transcript_id": "speech",
        "transcript_revision": 1, "translation_revision": 2, "cue_ordinal": 3,
        "original": "expired", "recording_id": "recording", "original_script": "old dam",
        "stale_transcript": true
    });
    let detail: NewsSnapshot =
        serde_json::from_value(json!({"sources":[],"items":[],"finding": finding}))?;
    let mut output = Vec::new();
    render(&mut output, &detail)?;
    let text = String::from_utf8(output)?;
    assert!(text.contains("Original script: old dam"));
    assert!(text.contains("Original audio is expired"));
    assert!(text.contains("newer transcript revision"));
    assert!(!text.contains('\u{1b}'));
    Ok(())
}

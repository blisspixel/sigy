//! A news citation links an immutable audio finding on the same monitor.

use super::super::super::{follow, publish_followed};
use super::{Error, FindingOriginal, Result, Store, TestResult, activity, cite, desk};
use crate::{
    monitor::MonitorTerm,
    news::{NewsFindingSpec, NewsItemIdentityKind},
    storage::news_items::tests::{feed_commit, sample_spec, story_input},
};

fn dispatch(store: &mut Store, title: &str, digest: char, now: i64) -> Result<()> {
    let article = story_input(
        "dispatch",
        NewsItemIdentityKind::PublisherGuid,
        "https://wire.invalid/dispatch",
        title,
        "Opening day.",
    );
    store.commit_news_refresh(&feed_commit("wire", vec![article], digest, 0), now)?;
    Ok(())
}

fn linked_desk(path: &std::path::Path) -> Result<Store> {
    let mut store = desk(path)?;
    let mut spec = follow("radio:v1");
    for (language, text) in [("en", "world"), ("es", "feria"), ("es", "mundial")] {
        spec.terms.push(MonitorTerm {
            text: text.into(),
            language: language.into(),
        });
    }
    store.revise_monitor("fair", 1, &spec, 32)?;
    store.register_news_source(
        &sample_spec("wire", "https://wire.invalid", "CH", "Geneva"),
        33,
    )?;
    dispatch(&mut store, "News from the world fair: feria", 'a', 34)?;
    store.publish_finding("fair", "radio", &cite(FindingOriginal::Retained), 35)?;
    Ok(store)
}

fn link(term: &str) -> NewsFindingSpec {
    NewsFindingSpec {
        monitor_id: "fair".into(),
        finding_id: "report".into(),
        source_id: "wire".into(),
        item_id: "dispatch".into(),
        item_revision: 1,
        translation_target: None,
        translation_revision: None,
        matched_term: term.into(),
        audio_finding_id: Some("radio".into()),
    }
}

fn next_seq(store: &Store) -> Result<i64> {
    Ok(store.connection.query_row(
        "SELECT next_seq FROM publication_log_meta WHERE id = 1",
        [],
        |row| row.get(0),
    )?)
}

#[test]
fn linked_news_replays_the_translated_cue_and_monitor_version_after_restart() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("catalog");
    let mut store = linked_desk(&path)?;
    let mut spec = link("world");
    let profile = super::super::profile()?;
    let translation = store.store_news_translation(
        &crate::storage::news_items::NewsItemTranslationInput {
            source_id: spec.source_id.clone(),
            item_id: spec.item_id.clone(),
            item_revision: 1,
            target: "en".into(),
            profile_id: profile.id,
            profile_sha256: profile.profile_sha256,
            source_language: Some("es".into()),
            state: "translated".into(),
            reason: None,
            translated_title: Some("The world fair opens".into()),
            translated_summary: None,
            translated_body: None,
        },
        36,
    )?;
    spec.translation_target = Some(" EN ".into());
    spec.translation_revision = Some(translation.revision);
    let cue = store.finding("fair", "radio")?;
    assert_eq!(cue.english.as_deref(), Some("A world fair"));
    let before = next_seq(&store)?;
    let first = store.publish_news_finding(&spec, 40)?;
    assert_eq!(first.audio_finding_id.as_deref(), Some("radio"));
    assert_eq!(first.audio_monitor_version, Some(2));
    assert_eq!(first.audio.as_ref(), Some(&cue));
    assert_eq!(first.item_revision, 1);
    assert_eq!(first.excerpt, "The world fair opens");
    assert_eq!(first.translation_target.as_deref(), Some("en"));
    assert_eq!(first.translation_revision, Some(1));
    assert_eq!(next_seq(&store)?, before + 1);
    store.revise_monitor("fair", 2, &follow("radio:v1"), 41)?;
    drop(store);

    let mut store = Store::open(&path)?;
    let before = next_seq(&store)?;
    assert_eq!(store.publish_news_finding(&spec, 42)?, first);
    assert_eq!(store.news_finding("fair", "report")?, first);
    let mut summary = first;
    summary.audio = None;
    for filter in [Some("fair"), None] {
        assert_eq!(
            store.list_news_findings(filter, 10)?,
            std::slice::from_ref(&summary)
        );
    }
    let mut detached = spec;
    detached.audio_finding_id = None;
    assert!(matches!(
        store.publish_news_finding(&detached, 43),
        Err(Error::Analysis("finding-conflict"))
    ));
    assert_eq!(next_seq(&store)?, before);
    Ok(())
}

#[test]
fn linked_news_preserves_the_original_cue_and_story_after_corrections() -> TestResult {
    let directory = tempfile::tempdir()?;
    let mut store = linked_desk(&directory.path().join("catalog"))?;
    let first = store.publish_news_finding(&link("feria"), 40)?;
    assert!(!first.stale_item);
    dispatch(&mut store, "Updated timetable", 'b', 50)?;
    store.correct_transcript("pin", 1, 0, "El mercado local", 60)?;
    let stale = store.news_finding("fair", "report")?;
    assert!(stale.stale_item);
    assert_eq!(stale.item_revision, 1);
    assert_eq!(stale.excerpt, first.excerpt);
    let audio = stale.audio.ok_or("lost linked audio")?;
    assert_eq!(audio.stale_transcript, Some(true));
    assert_eq!(audio.original_script, "Una feria mundial");
    assert_eq!(
        (audio.transcript_revision, audio.translation_revision),
        (1, 1)
    );
    assert_eq!((audio.start_us, audio.end_us), (Some(0), Some(1_000_000)));
    Ok(())
}

#[test]
fn linked_news_rejects_foreign_cues_and_nonshared_terms_without_publication() -> TestResult {
    let directory = tempfile::tempdir()?;
    let mut store = linked_desk(&directory.path().join("catalog"))?;
    store.create_monitor("other", &follow("radio:v1"), 36)?;
    store.publish_finding("other", "foreign", &cite(FindingOriginal::Retained), 37)?;
    let before = (next_seq(&store)?, activity(&store)?);
    let mut foreign = link("world");
    foreign.audio_finding_id = Some("foreign".into());
    // "fair" appears in both but is not configured. "news" only appears in
    // the dispatch. "mundial" only appears in the original audio cue.
    for (spec, expected) in [
        (foreign, None),
        (link("fair"), Some("finding-no-monitor-match")),
        (link("news"), Some("finding-no-monitor-match")),
        (link("mundial"), Some("finding-no-literal-match")),
    ] {
        let actual = match store.publish_news_finding(&spec, 40) {
            Err(Error::NotFound) => None,
            Err(Error::Analysis(reason)) => Some(reason),
            other => panic!("unexpected outcome for {spec:?}: {other:?}"),
        };
        assert_eq!(actual, expected, "{spec:?}");
        assert!(matches!(
            store.news_finding("fair", "report"),
            Err(Error::NotFound)
        ));
        assert_eq!(
            store.list_news_findings(None, 10)?,
            Vec::<crate::news::NewsFindingView>::new()
        );
        assert_eq!((next_seq(&store)?, activity(&store)?), before);
    }
    Ok(())
}

#[test]
fn linked_news_checks_the_monitored_source_and_translation_language() -> TestResult {
    let directory = tempfile::tempdir()?;
    let mut store = linked_desk(&directory.path().join("catalog"))?;
    publish_followed(&mut store)?;
    for (version, source, language) in [(2, "radio:v2", "en"), (3, "radio:v1", "es")] {
        let mut monitor = follow(source);
        monitor.terms = vec![MonitorTerm {
            text: "world".into(),
            language: language.into(),
        }];
        store.revise_monitor("fair", version, &monitor, 40)?;
        let before = next_seq(&store)?;
        assert!(matches!(
            store.publish_news_finding(&link("world"), 45),
            Err(Error::Analysis("finding-no-monitor-match"))
        ));
        assert_eq!(next_seq(&store)?, before);
        assert_eq!(
            store.list_news_findings(None, 10)?,
            Vec::<crate::news::NewsFindingView>::new()
        );
    }
    Ok(())
}

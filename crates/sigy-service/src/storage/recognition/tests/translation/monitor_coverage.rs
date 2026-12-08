//! Monitor coverage and passage matches over a published transcript and its translations.

use rusqlite::params;

use super::*;
use crate::{
    monitor::{MonitorSpec, MonitorTerm},
    sources::{HttpSource, NetworkScope},
};

#[path = "task_execution.rs"]
mod task_execution;

fn term(language: &str, text: &str) -> MonitorTerm {
    MonitorTerm {
        language: language.into(),
        text: text.into(),
    }
}

fn spec() -> MonitorSpec {
    MonitorSpec {
        name: "World fair".into(),
        goal: "Follow the world fair.".into(),
        terms: vec![
            term("es", "FERIA"),
            term("en", "fair"),
            term("und", "mundial"),
            term("ar", "معرض"),
        ],
        sources: vec!["radio:v1".into()],
        candidate_sources: vec!["quiet:v1".into()],
        schedules: vec!["morning".into()],
        daily_audio_seconds: 3600,
        total_audio_seconds: 7200,
        recognition_profile: None,
        translation_profile: None,
        translation_target: None,
        capture: None,
    }
}

/// A daily rule with one admitted occurrence (the fixture recording) and one missed window.
fn schedule(store: &Store, start_ms: i64) -> Result<()> {
    store.connection.execute(
        "INSERT INTO schedule_rules(id, source_revision, zone, recurrence, civil_date, weekday, hour, minute, second, duration_seconds, maximum_bytes, revision, created_ms, updated_ms) VALUES ('morning', 'radio:v1', 'UTC', 'daily', NULL, NULL, 8, 0, 0, 60, 600, 0, 1, 1)",
        [],
    )?;
    store.connection.execute(
        "INSERT INTO schedule_occurrences VALUES ('morning-1', 'morning', 0, '2026-09-23', 8, 0, 0, ?1, ?2, 0, NULL, 60, 600, 'missed', 'elapsed', NULL, 1)",
        params![start_ms - 86_400_000 + 1, start_ms - 86_400_000 + 60_001],
    )?;
    store.connection.execute(
        "INSERT INTO schedule_occurrences VALUES ('morning-2', 'morning', 0, '2026-09-24', 8, 0, 0, ?1, ?2, 0, NULL, 60, 600, 'admitted', NULL, 'one', 1)",
        params![start_ms, start_ms + 60_000],
    )?;
    Ok(())
}

/// A monitored library with one recognized recording, a gap, a missed and an admitted
/// schedule occurrence, and a candidate source. Returns the store and a window around it.
fn monitored(path: &Path) -> Result<(Store, i64, i64)> {
    let mut store = transcribed(path)?;
    store.register_source(
        "quiet:v1",
        &HttpSource::new(
            "Quiet",
            "https://example.com/quiet",
            NetworkScope::PublicInternet {},
        )?,
    )?;
    let start_ms: i64 = store.connection.query_row(
        "SELECT starts_ms FROM capture_jobs WHERE id = 'one'",
        [],
        |row| row.get(0),
    )?;
    schedule(&store, start_ms)?;
    store.connection.execute(
        "INSERT INTO recording_gaps VALUES ('one', 0, 'disconnect', 250000, 500000)",
        [],
    )?;
    store.create_monitor("fair", &spec(), 25)?;
    Ok((store, start_ms - 2 * 86_400_000, start_ms + 1))
}

fn translate(store: &mut Store, id: &str, cue: TranslatedCue, now: i64) -> TestResult {
    let (job, work) = store.admit_translation(&request(id)?, now)?;
    let outcome =
        TranslationOutcome::synthetic_fixture(&job, TranslationResult::Succeeded(vec![cue]));
    store.finish_translation(&work.ok_or("work")?, &outcome, now + 1)?;
    Ok(())
}

fn skipped() -> TranslatedCue {
    TranslatedCue {
        ordinal: 0,
        state: "untranslated".into(),
        english: None,
        reason: Some("unsupported-language".into()),
    }
}

#[test]
fn coverage_counts_each_stage_in_a_half_open_window() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (mut store, from, to) = monitored(&directory.path().join("catalog"))?;
    let coverage = store.monitor_coverage("fair", from, to)?;
    let radio = &coverage.sources[0];
    assert_eq!(
        (radio.captures, radio.published, radio.recorded_us),
        (1, 1, 1_000_000)
    );
    assert_eq!((radio.gaps, radio.gap_us), (1, 250_000));
    assert_eq!((radio.pinned, radio.transcribed, radio.no_text), (1, 1, 0));
    assert!(radio.transcribed_us > 0);
    assert_eq!(radio.cues_without_translation, 1);
    let schedule = &coverage.schedules[0];
    assert_eq!(
        (schedule.admitted, schedule.missed_elapsed, schedule.waiting),
        (1, 1, 0)
    );
    let later = store.monitor_coverage("fair", to, to + 86_400_000)?;
    assert_eq!(later.sources[0].captures, 0);
    assert_eq!(later.schedules[0].admitted, 0);
    assert!(store.monitor_coverage("fair", to, from).is_err());
    assert!(
        store
            .monitor_coverage("fair", 0, crate::monitor::MAX_WINDOW_MS + 1)
            .is_err()
    );
    assert!(matches!(
        store.monitor_coverage("missing", from, to),
        Err(Error::NotFound)
    ));
    // An untranslated language is counted with its reason, not as translated.
    translate(&mut store, "mt-1", skipped(), 30)?;
    let radio = store.monitor_coverage("fair", from, to)?.sources[0].clone();
    assert_eq!((radio.translated_cues, radio.untranslated_cues), (0, 1));
    assert_eq!(
        radio.untranslated_reasons,
        vec![("unsupported-language".to_owned(), 1)]
    );
    assert_eq!(radio.cues_without_translation, 0);
    // A source added later has its own counts; nothing from it is invented.
    store.propose_monitor_action(
        "fair",
        "add-quiet",
        crate::monitor::ActionOrigin::User,
        &crate::monitor::Proposal::AddSource {
            source: "quiet:v1".into(),
        },
        50,
    )?;
    let coverage = store.monitor_coverage("fair", from, to)?;
    assert_eq!(
        (
            coverage.sources[1].source.as_str(),
            coverage.sources[1].captures
        ),
        ("quiet:v1", 0)
    );
    Ok(())
}

#[test]
fn matches_cite_the_cue_and_use_the_latest_translation() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (mut store, from, to) = monitored(&directory.path().join("catalog"))?;
    translate(&mut store, "mt-1", skipped(), 30)?;
    let matches = store.monitor_matches("fair", from, to)?;
    let fields: Vec<(&str, &str)> = matches
        .matches
        .iter()
        .map(|found| (found.term.as_str(), found.field.as_str()))
        .collect();
    assert_eq!(fields, vec![("FERIA", "original"), ("mundial", "original")]);
    assert_eq!(matches.matches[0].translation_revision, Some(1));
    assert_eq!(matches.matches[0].english, None);

    translate(&mut store, "mt-2", translated(0, "A world fair"), 40)?;
    let radio = store.monitor_coverage("fair", from, to)?.sources[0].clone();
    assert_eq!((radio.translated_cues, radio.untranslated_cues), (1, 0));
    let matches = store.monitor_matches("fair", from, to)?;
    assert_eq!((matches.transcripts_scanned, matches.more), (1, false));
    let english = matches
        .matches
        .iter()
        .find(|found| found.term == "fair")
        .ok_or("english match")?;
    assert_eq!(english.field, "english");
    assert_eq!(english.english.as_deref(), Some("A world fair"));
    assert_eq!(english.translation_revision, Some(2));
    assert_eq!(english.original, "Una feria mundial");
    assert_eq!(
        (
            english.recording_id.as_str(),
            english.transcript_id.as_str(),
            english.transcript_revision,
            english.cue_ordinal
        ),
        ("one", "pin", 1, 0)
    );
    assert!(english.end_us > english.start_us);
    // A term in another script does not match.
    assert!(matches.matches.iter().all(|found| found.term != "معرض"));
    assert_eq!(matches.matches.len(), 3);
    Ok(())
}

#[test]
fn a_correction_makes_the_older_translation_stale_without_dispatching() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (mut store, from, to) = monitored(&directory.path().join("catalog"))?;
    let transcribed_us = store.monitor_coverage("fair", from, to)?.sources[0].transcribed_us;
    translate(&mut store, "mt-1", translated(0, "A world fair"), 30)?;
    let jobs = |store: &Store| -> Result<i64> {
        Ok(store.connection.query_row(
            "SELECT (SELECT count(*) FROM translation_jobs) + (SELECT count(*) FROM provider_attempts) + (SELECT count(*) FROM requests)",
            [],
            |row| row.get(0),
        )?)
    };
    let before = jobs(&store)?;
    store.correct_transcript("pin", 1, 0, "Una feria local", 40)?;
    assert_eq!(jobs(&store)?, before);
    let radio = store.monitor_coverage("fair", from, to)?.sources[0].clone();
    assert_eq!(radio.transcribed_us, transcribed_us);
    assert!(transcribed_us > 0);
    assert_eq!(
        (radio.translated_cues, radio.cues_without_translation),
        (0, 1)
    );
    let matches = store.monitor_matches("fair", from, to)?;
    let terms: Vec<&str> = matches
        .matches
        .iter()
        .map(|found| found.term.as_str())
        .collect();
    assert_eq!(terms, vec!["FERIA"]);
    assert_eq!(
        (
            matches.matches[0].transcript_revision,
            matches.matches[0].translation_revision,
            matches.matches[0].field.as_str()
        ),
        (2, None, "original")
    );
    let old = store.transcript_cues_page("pin", 1, None)?;
    assert_eq!(old.cues[0].script, "Una feria mundial");
    assert_eq!(old.stale_translation_of, None);
    let current = store.transcript_cues_page("pin", 2, None)?;
    assert_eq!(current.transcript.kind, "correction");
    assert_eq!(current.cues[0].script, "Una feria local");
    assert_eq!(current.stale_translation_of, Some(1));
    assert_eq!(store.translation_page("pin", 1, 1, None)?.stale, Some(true));
    let mut request = request("mt-2")?;
    request.transcript_revision = 2;
    let (job, work) = store.admit_translation(&request, 50)?;
    let outcome = TranslationOutcome::synthetic_fixture(
        &job,
        TranslationResult::Succeeded(vec![translated(0, "A local fair")]),
    );
    store.finish_translation(&work.ok_or("work")?, &outcome, 51)?;
    assert_eq!(
        store
            .transcript_cues_page("pin", 2, None)?
            .stale_translation_of,
        None
    );
    let attempts: i64 =
        store
            .connection
            .query_row("SELECT count(*) FROM provider_attempts", [], |row| {
                row.get(0)
            })?;
    assert_eq!(attempts, 0);
    let radio = store.monitor_coverage("fair", from, to)?.sources[0].clone();
    assert_eq!(radio.transcribed_us, transcribed_us);
    assert_eq!(radio.translated_cues, 1);
    Ok(())
}

#[test]
fn reading_coverage_and_matches_writes_nothing() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (store, from, to) = monitored(&directory.path().join("catalog"))?;
    let count = |store: &Store| -> Result<u32> {
        Ok(store.connection.query_row(
            "SELECT (SELECT count(*) FROM monitor_actions) + (SELECT count(*) FROM monitor_versions) + (SELECT count(*) FROM translations) + (SELECT count(*) FROM analysis_jobs)",
            [],
            |row| row.get(0),
        )?)
    };
    let before = count(&store)?;
    store.monitor_coverage("fair", from, to)?;
    store.monitor_matches("fair", from, to)?;
    assert_eq!(count(&store)?, before);
    Ok(())
}

#[test]
fn task_checkpoints_preserve_cited_revisions_after_translation_correction_and_retention()
-> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("catalog");
    let mut store = transcribed(&path)?;
    let mut policy = spec();
    policy.candidate_sources.clear();
    policy.schedules.clear();
    store.create_monitor("fair", &policy, 25)?;
    let from: i64 = store.connection.query_row(
        "SELECT starts_ms FROM capture_jobs WHERE id = 'one'",
        [],
        |row| row.get(0),
    )?;
    let to = from.checked_add(1).ok_or("capture clock")?;
    drop(store);
    let mut store = Store::open(&path)?;
    let now = to.checked_add(100).ok_or("clock")?;
    let scope = crate::task::TaskSpec {
        goal: "Follow the world fair with original-script evidence.".into(),
        monitor_id: "fair".into(),
        monitor_version: 1,
        monitor_actions: 0,
        from_ms: from,
        to_ms: to,
    };
    store.create_task("fair-task", &scope, now)?;
    translate(&mut store, "mt-1", skipped(), 30)?;
    let first = store
        .checkpoint_task("fair-task", "first", 0, now + 1)
        .map_err(|error| format!("first task observation: {error}"))?;
    assert_eq!(
        first.citations.len(),
        1,
        "repeated term hits cite one revision once"
    );
    assert_eq!(first.citations[0].translation_revision, Some(1));
    assert_eq!(first.coverage.sources[0].untranslated_cues, 1);
    assert_eq!(first.coverage.schedules, []);
    translate(&mut store, "mt-2", translated(0, "A world fair"), 40)?;
    let second = store
        .checkpoint_task("fair-task", "second", 1, now + 2)
        .map_err(|error| format!("second task observation: {error}"))?;
    assert_eq!(second.citations.len(), 1);
    assert_eq!(second.citations[0].translation_revision, Some(2));
    assert_eq!(second.coverage.sources[0].translated_cues, 1);
    assert_eq!(first.citations[0].transcript_revision, 1);
    store.correct_transcript("pin", 1, 0, "Una feria local", now + 3)?;
    let third = store
        .checkpoint_task("fair-task", "third", 2, now + 4)
        .map_err(|error| format!("corrected task observation: {error}"))?;
    assert_eq!(third.citations[0].transcript_revision, 2);
    assert_eq!(third.citations[0].translation_revision, None);
    store.begin_delete("one", false)?;
    store
        .audit_tasks()
        .map_err(|error| format!("task history audit: {error}"))?;
    assert_eq!(store.task_checkpoint("fair-task", 1)?, first);
    assert_eq!(store.task_checkpoint("fair-task", 2)?, second);
    assert_eq!(
        store.checkpoint_task("fair-task", "first", 0, now + 5)?,
        first
    );
    drop(store);
    let reopened = Store::open(&path).map_err(|error| format!("reopen task library: {error}"))?;
    assert_eq!(reopened.task_checkpoint("fair-task", 1)?, first);
    assert_eq!(reopened.task_checkpoint("fair-task", 2)?, second);
    assert_eq!(reopened.task_checkpoint("fair-task", 3)?, third);
    assert_eq!(reopened.task("fair-task")?.checkpoint, 3);
    Ok(())
}

fn step<'a>(
    recording_id: &'a str,
    stage: &'static str,
    outcome: std::result::Result<(&'a str, &'a str), &'a str>,
    audio_us: u64,
) -> crate::storage::monitors::StepRecord<'a> {
    crate::storage::monitors::StepRecord {
        monitor_id: "fair",
        recording_id,
        stage,
        policy_version: 1,
        outcome,
        audio_us,
    }
}

#[test]
fn monitor_facts_and_steps_drive_recognition_then_translation() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (mut store, _, _) = monitored(&directory.path().join("catalog"))?;
    let now = crate::storage::now_ms()?;
    let facts = store.monitor_facts("fair", now)?;
    assert_eq!(facts.candidates.len(), 1);
    assert_eq!(facts.candidates[0].recording_id, "one");
    assert_eq!(facts.candidates[0].audio_us, 1_000_000);
    assert_eq!((facts.used_today_us, facts.recognized.len()), (0, 0));
    assert_eq!(facts.daily_cap_us, 3_600_000_000);

    let queued = step("one", "recognition", Ok(("pin", "asr")), 1_000_000);
    store.record_monitor_step(&queued, now)?;
    store.record_monitor_step(&queued, now + 1)?;
    assert!(matches!(
        store.record_monitor_step(&step("one", "recognition", Err("invalid-input"), 0), now),
        Err(Error::IdempotencyConflict)
    ));
    let facts = store.monitor_facts("fair", now)?;
    assert_eq!(facts.candidates, []);
    assert_eq!(
        (facts.used_today_us, facts.used_total_us),
        (1_000_000, 1_000_000)
    );
    assert_eq!(facts.recognized.len(), 1);
    assert_eq!(facts.recognized[0].job_state, "succeeded");
    assert_eq!(facts.recognized[0].transcript, Some((1, "text".to_owned())));
    // The next UTC day starts a new daily total; the lifetime total keeps counting.
    let tomorrow = store.monitor_facts("fair", now + crate::monitor::pipeline::DAY_MS)?;
    assert_eq!(
        (tomorrow.used_today_us, tomorrow.used_total_us),
        (0, 1_000_000)
    );

    store.record_monitor_step(
        &step("one", "translation", Err("no-translation-profile"), 0),
        now,
    )?;
    assert_eq!(store.monitor_facts("fair", now)?.recognized, []);
    let view = store.monitor("fair")?;
    assert_eq!(view.processing.recognition_queued, 1);
    assert_eq!(
        view.processing.skipped,
        vec![(
            "translation".to_owned(),
            "no-translation-profile".to_owned(),
            1
        )]
    );
    for sql in [
        "UPDATE monitor_steps SET audio_us = 0",
        "DELETE FROM monitor_steps",
    ] {
        assert!(store.connection.execute(sql, []).is_err(), "{sql}");
    }
    Ok(())
}

#[test]
fn the_catalog_refuses_a_step_over_the_daily_cap_or_from_a_stale_version() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (mut store, _, _) = monitored(&directory.path().join("catalog"))?;
    let now = crate::storage::now_ms()?;
    let mut tight = spec();
    tight.daily_audio_seconds = 1;
    tight.total_audio_seconds = 1;
    store.create_monitor("tight", &tight, 25)?;
    let over = crate::storage::monitors::StepRecord {
        monitor_id: "tight",
        ..step("one", "recognition", Ok(("pin", "asr")), 1_000_001)
    };
    assert!(store.record_monitor_step(&over, now).is_err());
    // A new version exists, so a step checked against version 1 is refused.
    let mut revised = spec();
    revised.daily_audio_seconds = 7200;
    store.revise_monitor("fair", 1, &revised, 26)?;
    assert!(
        store
            .record_monitor_step(
                &step("one", "recognition", Ok(("pin", "asr")), 1_000_000),
                now
            )
            .is_err()
    );
    let exact = crate::storage::monitors::StepRecord {
        monitor_id: "tight",
        ..step("one", "recognition", Ok(("pin", "asr")), 1_000_000)
    };
    store.record_monitor_step(&exact, now)?;
    let rows: u32 =
        store
            .connection
            .query_row("SELECT count(*) FROM monitor_steps", [], |row| row.get(0))?;
    assert_eq!(rows, 1);
    Ok(())
}

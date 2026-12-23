use super::*;

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

#[test]
fn memo_isolates_targets_profiles_and_languages_and_marks_reuse() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(&dir.path().join("catalog.sqlite3"))?;

    let profile_sha = "1".repeat(64);
    let cue_sha = "2".repeat(64);
    let base = MemoKeyParts {
        engine: "llama-cpp-completion",
        template: "hy-mt2-plain-v1",
        profile_sha256: &profile_sha,
        source_language: "fr",
        target: "en",
        input_cue_sha256: &cue_sha,
    };
    store.store_translation_memo(base, "{\"english\":\"Dam opened\"}", 100)?;

    let hit = store
        .lookup_translation_memo(base, 110)?
        .ok_or("expected memo hit")?;
    assert!(hit.reused);
    assert_eq!(hit.hit_count, 2);
    assert!(hit.output_json.contains("Dam opened"));

    // Different target, profile, or source language never leaks base entry.
    assert!(
        store
            .lookup_translation_memo(
                MemoKeyParts {
                    target: "fr-CA",
                    ..base
                },
                115,
            )?
            .is_none()
    );
    assert!(
        store
            .lookup_translation_memo(
                MemoKeyParts {
                    profile_sha256: &"3".repeat(64),
                    ..base
                },
                116,
            )?
            .is_none()
    );
    assert!(
        store
            .lookup_translation_memo(
                MemoKeyParts {
                    source_language: "es",
                    ..base
                },
                117,
            )?
            .is_none()
    );

    let stats = store.memo_stats()?;
    assert_eq!(stats.entry_count, 1);
    assert_eq!(stats.total_hits, 2);

    assert_eq!(store.clear_translation_memo()?, 1);
    assert!(store.lookup_translation_memo(base, 120)?.is_none());
    Ok(())
}

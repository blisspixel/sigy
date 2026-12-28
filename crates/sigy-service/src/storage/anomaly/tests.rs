use rusqlite::params;
use tempfile::tempdir;

use super::DAY_MS;
use crate::{
    Error,
    news::{
        DEFAULT_POLL_FLOOR_MS, NewsCoverageArea, NewsExtractionState, NewsGeoOrigin,
        NewsItemIdentityKind, NewsMode, NewsSourceSpec,
    },
    sources::{NetworkScope, RedirectPolicy},
    storage::{
        Store,
        news_items::{NewsItemInput, NewsRefreshCommit},
    },
};

type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn item(id: &str, title: &str, summary: &str, body: &str, published_ms: i64) -> NewsItemInput {
    NewsItemInput {
        item_id: id.to_owned(),
        identity_kind: NewsItemIdentityKind::PublisherGuid,
        guid: Some(id.to_owned()),
        canonical_url: None,
        title: Some(title.to_owned()),
        author: None,
        rights: None,
        published_ms: Some(published_ms),
        updated_ms: None,
        language_hint: None,
        extraction_state: NewsExtractionState::Full,
        summary_text: summary.to_owned(),
        body_text: body.to_owned(),
    }
}

fn seed_reservoir_news(store: &mut Store, now_ms: i64) -> TestResult {
    store.register_news_source(
        &NewsSourceSpec {
            id: "news-1".to_owned(),
            name: "Basin Wire".to_owned(),
            mode: NewsMode::Feed,
            feed_url: Some("https://basin.invalid/rss.xml".to_owned()),
            origin: "https://basin.invalid".to_owned(),
            language_hint: Some("en".to_owned()),
            network: NetworkScope::PublicInternet {},
            redirects: RedirectPolicy::Deny,
            poll_floor_ms: DEFAULT_POLL_FLOOR_MS,
            coverage: NewsCoverageArea {
                country_code: "CH".to_owned(),
                city: None,
                lat_e5: None,
                lon_e5: None,
                radius_km: None,
                geo_origin: NewsGeoOrigin::SourceDeclared,
            },
            scrape: None,
        },
        1_000,
    )?;

    store.commit_news_refresh(
        &NewsRefreshCommit {
            source_id: "news-1".to_owned(),
            items: vec![
                item(
                    "old-1",
                    "Baseline reservoir note",
                    "Reservoir seasonal check.",
                    "Normal reservoir storage report.",
                    now_ms - 10 * DAY_MS,
                ),
                item(
                    "new-1",
                    "Reservoir surge 1",
                    "Reservoir discharge rising.",
                    "Reservoir intake rose.",
                    now_ms - 1_000,
                ),
                item(
                    "new-2",
                    "Reservoir surge 2",
                    "Second reservoir alert.",
                    "Spillway gates active.",
                    now_ms - 2_000,
                ),
                item(
                    "new-3",
                    "Reservoir surge 3",
                    "Third reservoir alert.",
                    "Hydrology crew deployed.",
                    now_ms - 3_000,
                ),
            ],
            mark_omitted: false,
            etag: None,
            last_modified: None,
            next_allowed_ms: None,
            document_sha256: Some("f".repeat(64)),
            pages_fetched: 1,
            partial_count: 0,
            unsupported_count: 0,
            empty_count: 0,
            robots_skipped_count: 0,
            failure: None,
            reset_failures: true,
            sitemap_updates: Vec::new(),
        },
        now_ms,
    )?;
    Ok(())
}

#[test]
fn off_by_default_fails_closed_when_disabled_and_records_unverified_with_denominator() -> TestResult
{
    let dir = tempdir()?;
    let mut store = Store::open(&dir.path().join("catalog.db"))?;
    let now_ms = 50 * DAY_MS;

    let initial = store.anomaly_status()?;
    assert!(!initial.enabled);
    assert!(matches!(
        store.evaluate_news_anomalies(&["reservoir".to_owned()], now_ms),
        Err(Error::InvalidInput(_))
    ));

    seed_reservoir_news(&mut store, now_ms)?;
    let enabled = store.set_anomaly_enabled(true, now_ms)?;
    assert!(enabled.enabled);

    let snap = store.evaluate_news_anomalies(&["reservoir".to_owned()], now_ms)?;
    assert_eq!(snap.signals.len(), 1);
    let sig = &snap.signals[0];
    assert_eq!(sig.status, "unverified");
    assert_eq!(sig.baseline_days, 28);
    assert_eq!(sig.baseline_count, 1);
    assert_eq!(sig.observed_count, 3);
    assert_eq!(sig.outlier_score_milli, 84_000);
    assert!(sig.signals_fired.contains(&"keyword_match".to_owned()));
    assert!(sig.signals_fired.contains(&"volume_outlier_28d".to_owned()));
    assert!(sig.provenance.contains("baseline=1/28d"));

    // SQL CHECK forbids non-unverified status and trigger forbids deletion.
    assert!(
        store
            .connection
            .execute(
                "INSERT INTO news_outlier_signals(
                    id, subject_kind, subject_id, baseline_days, baseline_count,
                    observed_count, outlier_score_milli, signals_fired_json, provenance,
                    status, created_ms
                 ) VALUES ('bad', 'topic', 'x', 28, 1, 1, 1000, '[]', 'p', 'confirmed', ?1)",
                params![now_ms],
            )
            .is_err()
    );
    assert!(
        store
            .connection
            .execute("DELETE FROM news_outlier_signals WHERE id = ?1", [&sig.id])
            .is_err()
    );
    Ok(())
}

#[test]
fn claims_and_anomaly_remain_strictly_isolated() -> TestResult {
    let dir = tempdir()?;
    let mut store = Store::open(&dir.path().join("catalog.db"))?;

    // Verify bidirectional schema isolation (no FK edges between claims* and news_outlier*).
    // Also verify zero '%anomaly%' names in sqlite_schema (claims isolation invariant).
    let schema_anomaly_count: i64 = store.connection.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE lower(name) LIKE '%anomaly%'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(schema_anomaly_count, 0);
    for table in ["news_outlier_lens_config", "news_outlier_signals"] {
        let fk_targets: Vec<String> = store
            .connection
            .prepare(&format!(
                "SELECT \"table\" FROM pragma_foreign_key_list('{table}')"
            ))?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert!(fk_targets.iter().all(|t| !t.starts_with("claim")));
    }
    for table in [
        "claims",
        "claim_revisions",
        "claim_sightings",
        "claim_evidence",
        "claim_status",
    ] {
        let fk_targets: Vec<String> = store
            .connection
            .prepare(&format!(
                "SELECT \"table\" FROM pragma_foreign_key_list('{table}')"
            ))?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert!(
            fk_targets
                .iter()
                .all(|t| !t.starts_with("news_outlier") && !t.contains("anomaly"))
        );
    }

    // Creating a claim does not touch anomaly tables; enabling/running anomaly does not mutate claims.
    let claim = store.create_claim("claim-iso", "Port closure reported at dawn", 1_000)?;
    store.set_anomaly_enabled(true, 2_000)?;
    let _ = store.evaluate_news_anomalies(&["port".to_owned()], 3_000)?;
    let claim_after = store.claim("claim-iso")?;
    assert_eq!(claim, claim_after);
    assert_eq!(store.list_anomaly_signals(10)?.signals.len(), 0);
    Ok(())
}

#[test]
fn place_baseline_anomaly_respects_min_count_and_preserves_claims() -> TestResult {
    let dir = tempdir()?;
    let mut store = Store::open(&dir.path().join("catalog.db"))?;
    let now_ms = 50 * DAY_MS;

    assert!(matches!(
        store.evaluate_place_anomalies("EG", &["surge".to_owned()], 2, now_ms),
        Err(Error::InvalidInput(_))
    ));
    store.set_anomaly_enabled(true, now_ms)?;
    assert!(matches!(
        store.evaluate_place_anomalies("EG", &["surge".to_owned()], 1, now_ms),
        Err(Error::InvalidInput(_))
    ));

    store.register_news_source(
        &NewsSourceSpec {
            id: "news-jp".to_owned(),
            name: "Kanto Wire".to_owned(),
            mode: NewsMode::Feed,
            feed_url: Some("https://jp.invalid/rss.xml".to_owned()),
            origin: "https://jp.invalid".to_owned(),
            language_hint: Some("en".to_owned()),
            network: NetworkScope::PublicInternet {},
            redirects: RedirectPolicy::Deny,
            poll_floor_ms: DEFAULT_POLL_FLOOR_MS,
            coverage: NewsCoverageArea {
                country_code: "CH".to_owned(),
                city: None,
                lat_e5: None,
                lon_e5: None,
                radius_km: None,
                geo_origin: NewsGeoOrigin::SourceDeclared,
            },
            scrape: None,
        },
        1_000,
    )?;
    store.commit_news_refresh(
        &NewsRefreshCommit {
            source_id: "news-jp".to_owned(),
            items: vec![
                item(
                    "jp-1",
                    "Tokyo surge bulletin 1",
                    "Tokyo coastal surge note",
                    "Tokyo coastal surge watch triggered.",
                    now_ms - 1_000,
                ),
                item(
                    "jp-2",
                    "Tokyo surge bulletin 2",
                    "Second Tokyo coastal surge alert",
                    "Tokyo harbor sensors updated.",
                    now_ms - 2_000,
                ),
            ],
            mark_omitted: false,
            etag: None,
            last_modified: None,
            next_allowed_ms: None,
            document_sha256: Some("e".repeat(64)),
            pages_fetched: 1,
            partial_count: 0,
            unsupported_count: 0,
            empty_count: 0,
            robots_skipped_count: 0,
            failure: None,
            reset_failures: true,
            sitemap_updates: Vec::new(),
        },
        now_ms,
    )?;
    store.geotag_news_item("news-jp", "jp-1", None, now_ms)?;
    store.geotag_news_item("news-jp", "jp-2", None, now_ms)?;

    let low = store.evaluate_place_anomalies("Tokyo", &["coastal".to_owned()], 3, now_ms)?;
    assert_eq!(low.signals, Vec::new());

    let claim = store.create_claim("claim-place-iso", "Coastal note", now_ms)?;
    let hit = store.evaluate_place_anomalies("Tokyo", &["surge".to_owned()], 2, now_ms)?;
    assert_eq!(hit.signals.len(), 1);
    assert_eq!(hit.signals[0].subject_kind, "place");
    assert_eq!(hit.signals[0].observed_count, 2);
    assert_eq!(hit.signals[0].status, "unverified");
    assert!(hit.signals[0].provenance.contains("novelty=not_assessed"));
    assert_eq!(store.claim("claim-place-iso")?, claim);
    verify_steady_place_baseline(&mut store, now_ms, &hit.signals[0].id)
}

fn verify_steady_place_baseline(store: &mut Store, now_ms: i64, first_id: &str) -> TestResult {
    // Repeat evaluation in the exact same millisecond succeeds without PK collision,
    // and below-baseline place activity does not fire `place_baseline_outlier_28d`.
    let repeat = store.evaluate_place_anomalies("Tokyo", &["surge".to_owned()], 2, now_ms)?;
    assert_eq!(repeat.signals.len(), 1);
    assert_ne!(repeat.signals[0].id, first_id);

    let mut steady_items = Vec::new();
    for idx in 0..40_i64 {
        let day_offset = (idx % 20 + 2) * 86_400_000;
        steady_items.push(item(
            &format!("steady-{idx}"),
            "Tokyo steady grid report",
            "Steady baseline note",
            "Steady grid body.",
            now_ms - day_offset,
        ));
    }
    steady_items.push(item(
        "steady-recent-1",
        "Tokyo steady grid report",
        "Recent steady 1",
        "Recent steady 1 body.",
        now_ms - 1_000,
    ));
    steady_items.push(item(
        "steady-recent-2",
        "Tokyo steady grid report",
        "Recent steady 2",
        "Recent steady 2 body.",
        now_ms - 2_000,
    ));
    store.commit_news_refresh(
        &NewsRefreshCommit {
            source_id: "news-jp".to_owned(),
            items: steady_items,
            mark_omitted: false,
            etag: None,
            last_modified: None,
            next_allowed_ms: None,
            document_sha256: Some("f".repeat(64)),
            pages_fetched: 1,
            partial_count: 0,
            unsupported_count: 0,
            empty_count: 0,
            robots_skipped_count: 0,
            failure: None,
            reset_failures: true,
            sitemap_updates: Vec::new(),
        },
        now_ms + 1,
    )?;
    for idx in 0..40 {
        store.geotag_news_item("news-jp", &format!("steady-{idx}"), None, now_ms + 1)?;
    }
    store.geotag_news_item("news-jp", "steady-recent-1", None, now_ms + 1)?;
    store.geotag_news_item("news-jp", "steady-recent-2", None, now_ms + 1)?;
    let steady = store.evaluate_place_anomalies("Tokyo", &["steady".to_owned()], 2, now_ms + 1)?;
    assert_eq!(steady.signals.len(), 1);
    assert!(steady.signals[0].outlier_score_milli < 2_000);
    assert!(
        !steady.signals[0]
            .signals_fired
            .iter()
            .any(|tag| tag == "place_baseline_outlier_28d")
    );
    Ok(())
}

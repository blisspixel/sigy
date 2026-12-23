use rusqlite::Connection;
use tempfile::tempdir;

use super::{NewsItemInput, NewsRefreshCommit, revert_064_for_tests};
use crate::{
    Error,
    news::{
        DEFAULT_MIN_DELAY_MS, DEFAULT_POLL_FLOOR_MS, NewsCoverageArea, NewsExtractionState,
        NewsGeoOrigin, NewsItemIdentityKind, NewsMode, NewsScrapePolicy, NewsSourceSpec,
    },
    sources::{NetworkScope, RedirectPolicy},
    storage::{SCHEMA_VERSION, Store},
};

type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn sample_spec(id: &str, url: &str, country: &str, city: &str) -> NewsSourceSpec {
    NewsSourceSpec {
        id: id.to_owned(),
        name: format!("Outlet {id}"),
        mode: NewsMode::Both,
        feed_url: Some(format!("{url}/rss.xml")),
        origin: url.to_owned(),
        language_hint: Some("en".to_owned()),
        network: NetworkScope::PublicInternet {},
        redirects: RedirectPolicy::SameOrigin,
        poll_floor_ms: DEFAULT_POLL_FLOOR_MS,
        coverage: NewsCoverageArea {
            country_code: country.to_owned(),
            city: Some(city.to_owned()),
            lat_e5: Some(4_650_000),
            lon_e5: Some(660_000),
            radius_km: Some(30),
            geo_origin: NewsGeoOrigin::SourceDeclared,
        },
        scrape: Some(NewsScrapePolicy {
            allowed_origin: url.to_owned(),
            listing_urls: vec![format!("{url}/news")],
            article_url_prefix: Some(format!("{url}/articles/")),
            max_pages: 10,
            max_bytes_per_page: 256 * 1024,
            min_delay_ms: DEFAULT_MIN_DELAY_MS,
        }),
    }
}

#[test]
fn migration_revert_reopen_and_append_only_triggers() -> TestResult {
    let dir = tempdir()?;
    let db_path = dir.path().join("catalog.db");
    let mut store = Store::open(&db_path)?;
    let version: u32 = store
        .connection
        .pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(version, SCHEMA_VERSION);

    let spec = sample_spec("swiss-wire", "https://wire.invalid", "CH", "Lausanne");
    store.register_news_source(&spec, 1_000)?;
    store.commit_news_refresh(
        &NewsRefreshCommit {
            source_id: "swiss-wire".to_owned(),
            items: vec![NewsItemInput {
                item_id: "story-1".to_owned(),
                identity_kind: NewsItemIdentityKind::PublisherGuid,
                guid: Some("guid-1".to_owned()),
                canonical_url: Some("https://wire.invalid/articles/1".to_owned()),
                title: Some("Alpine bulletin".to_owned()),
                author: Some("Staff".to_owned()),
                rights: None,
                published_ms: Some(900),
                updated_ms: None,
                language_hint: Some("en".to_owned()),
                extraction_state: NewsExtractionState::Full,
                summary_text: "Reservoir gates opened smoothly.".to_owned(),
                body_text: "Hydrology engineers reported that heavy alpine snowmelt filled the northern reservoir safely.".to_owned(),
            }],
            mark_omitted: true,
            etag: Some("\"v1\"".to_owned()),
            last_modified: None,
            next_allowed_ms: Some(6_000),
            document_sha256: Some("a".repeat(64)),
            pages_fetched: 1,
            partial_count: 0,
            unsupported_count: 0,
            empty_count: 0,
            robots_skipped_count: 0,
            failure: None,
            reset_failures: true,
        },
        1_100,
    )?;

    // SQL triggers forbid mutating or deleting immutable revisions and retained sources/items.
    assert!(
        store
            .connection
            .execute(
                "UPDATE news_item_revisions SET body_text = 'tampered' WHERE item_id = 'story-1'",
                [],
            )
            .is_err()
    );
    assert!(
        store
            .connection
            .execute(
                "DELETE FROM news_item_revisions WHERE item_id = 'story-1'",
                [],
            )
            .is_err()
    );
    assert!(
        store
            .connection
            .execute("DELETE FROM news_items WHERE item_id = 'story-1'", [])
            .is_err()
    );
    assert!(
        store
            .connection
            .execute("DELETE FROM news_sources WHERE id = 'swiss-wire'", [])
            .is_err()
    );
    drop(store);

    let raw = Connection::open(&db_path)?;
    revert_064_for_tests(&raw)?;
    let downgraded: u32 = raw.pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(downgraded, 63);
    drop(raw);

    let reopened = Store::open(&db_path)?;
    let upgraded: u32 = reopened
        .connection
        .pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(upgraded, SCHEMA_VERSION);
    assert_eq!(reopened.list_news_sources()?, Vec::new());
    Ok(())
}

fn feed_commit(
    source_id: &str,
    items: Vec<NewsItemInput>,
    sha_char: char,
    empty_count: u32,
) -> NewsRefreshCommit {
    NewsRefreshCommit {
        source_id: source_id.to_owned(),
        items,
        mark_omitted: true,
        etag: None,
        last_modified: None,
        next_allowed_ms: None,
        document_sha256: Some(std::iter::repeat_n(sha_char, 64).collect()),
        pages_fetched: 1,
        partial_count: 0,
        unsupported_count: 0,
        empty_count,
        robots_skipped_count: 0,
        failure: None,
        reset_failures: true,
    }
}

fn story_input(
    item_id: &str,
    identity_kind: NewsItemIdentityKind,
    canonical_url: &str,
    title: &str,
    body_text: &str,
) -> NewsItemInput {
    NewsItemInput {
        item_id: item_id.to_owned(),
        identity_kind,
        guid: None,
        canonical_url: Some(canonical_url.to_owned()),
        title: Some(title.to_owned()),
        author: None,
        rights: None,
        published_ms: Some(950),
        updated_ms: None,
        language_hint: None,
        extraction_state: NewsExtractionState::Full,
        summary_text: "Regional water authorities report steady levels.".to_owned(),
        body_text: body_text.to_owned(),
    }
}

#[test]
fn zero_network_register_replay_conflict_revisions_omitted_and_syndication() -> TestResult {
    let dir = tempdir()?;
    let mut store = Store::open(&dir.path().join("catalog.db"))?;

    // Unresolvable .invalid domain registers with zero DNS/HTTP activity.
    let spec_a = sample_spec("outlet-a", "https://alpha.invalid", "CH", "Geneva");
    let view_a = store.register_news_source(&spec_a, 1_000)?;
    assert_eq!(view_a.coverage.geo_origin, NewsGeoOrigin::SourceDeclared);
    assert_eq!(store.register_news_source(&spec_a, 1_005)?, view_a);

    let mut conflict = spec_a;
    conflict.name = "Changed Name".to_owned();
    assert!(matches!(
        store.register_news_source(&conflict, 1_010),
        Err(Error::IdempotencyConflict)
    ));

    let spec_b = sample_spec("outlet-b", "https://beta.invalid", "FR", "Lyon");
    store.register_news_source(&spec_b, 1_020)?;

    let wire_dispatch = "Hydrology engineers reported that heavy alpine snowmelt filled the northern \
        valley reservoir throughout Thursday morning before spillway gates opened smoothly under \
        scheduled supervision from regional water authorities. Downstream gauging stations across \
        three rural townships recorded steady river levels with zero road closures reported today.";

    let mut initial = story_input(
        "item-1",
        NewsItemIdentityKind::PublisherGuid,
        "https://alpha.invalid/articles/1",
        "Alpine snowmelt dispatch",
        wire_dispatch,
    );
    initial.guid = Some("g-1".to_owned());
    store.commit_news_refresh(
        &feed_commit("outlet-a", vec![initial.clone()], 'b', 0),
        2_000,
    )?;

    // Outlet B carries the syndicated copy with a short boilerplate suffix.
    let mut syndicated = story_input(
        "wire-copy-1",
        NewsItemIdentityKind::CanonicalUrl,
        "https://beta.invalid/articles/wire-1",
        "Alpine snowmelt dispatch",
        &format!("{wire_dispatch} Read full bulletin at localwire."),
    );
    syndicated.author = Some("Wire Desk".to_owned());
    syndicated.rights = Some("Syndicated Wire".to_owned());
    syndicated.published_ms = Some(980);
    let view_b =
        store.commit_news_refresh(&feed_commit("outlet-b", vec![syndicated], 'c', 0), 3_000)?;
    assert_eq!(view_b.health.deduplicated_count, 1);

    let item_a = store.show_news_item("outlet-a", "item-1", None)?;
    let item_b = store.show_news_item("outlet-b", "wire-copy-1", None)?;
    assert_eq!(item_a.repetition_group, item_b.repetition_group);
    assert!(item_a.repetition_group.starts_with("rep:"));
    assert_eq!(store.match_news_passages("ALPINE SNOWMELT", 10)?.len(), 2);

    // Correction appends revision 2 while preserving revision 1; later omission retains row.
    initial.title = Some("Alpine snowmelt dispatch (updated)".to_owned());
    initial.updated_ms = Some(4_000);
    initial.summary_text = "Updated river gauge bulletin.".to_owned();
    store.commit_news_refresh(&feed_commit("outlet-a", vec![initial], 'd', 0), 4_500)?;
    let revs = store.list_news_item_revisions("outlet-a", "item-1")?;
    assert_eq!(
        (
            revs.len(),
            revs[0].revision,
            revs[0].latest,
            revs[1].revision,
            revs[1].latest
        ),
        (2, 1, false, 2, true)
    );

    store.commit_news_refresh(&feed_commit("outlet-a", Vec::new(), 'e', 1), 5_000)?;
    assert!(
        !store
            .show_news_item("outlet-a", "item-1", None)?
            .in_latest_feed
    );
    Ok(())
}

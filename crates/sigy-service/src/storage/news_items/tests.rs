use rusqlite::Connection;
use tempfile::tempdir;

use super::{
    MAX_SITEMAP_HISTORY_PER_SOURCE, NewsItemInput, NewsRefreshCommit, NewsSitemapUrlUpdate,
    revert_064_for_tests, revert_069_for_tests,
};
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

pub(in crate::storage) fn sample_spec(
    id: &str,
    url: &str,
    country: &str,
    city: &str,
) -> NewsSourceSpec {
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
            sitemap_updates: Vec::new(),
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

pub(in crate::storage) fn feed_commit(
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
        sitemap_updates: Vec::new(),
    }
}

pub(in crate::storage) fn story_input(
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

#[test]
fn schema_v67_geotag_multiscript_disambiguation_and_rollback_cycle() -> TestResult {
    let dir = tempdir()?;
    let db = dir.path().join("catalog.db");
    let store = Store::open(&db)?;
    drop(store);

    let raw = rusqlite::Connection::open(&db)?;
    super::revert_067_for_tests(&raw)?;
    let downgraded: u32 = raw.pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(downgraded, 66);
    drop(raw);

    let mut store = Store::open(&db)?;
    let upgraded: u32 = store
        .connection
        .pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(upgraded, SCHEMA_VERSION);

    let spec_ve = sample_spec("outlet-ve", "https://ve.invalid", "VE", "Caracas");
    store.register_news_source(&spec_ve, 1_000)?;
    let article = story_input(
        "geo-multi",
        NewsItemIdentityKind::PublisherGuid,
        "https://ve.invalid/articles/1",
        "Barcelona flood alert alongside Budapester transit note",
        "Reports from القاهرة today, 北京与東京 port updates, and नई दिल्ली hydrology dispatch.",
    );
    store.commit_news_refresh(&feed_commit("outlet-ve", vec![article], 'a', 0), 2_000)?;

    let tags = store.geotag_news_item("outlet-ve", "geo-multi", None, 3_000)?;
    let src_after = store.show_news_source("outlet-ve")?;
    assert_eq!(src_after.coverage.geo_origin, NewsGeoOrigin::SourceDeclared);
    assert_eq!(src_after.coverage.country_code, "VE");
    assert_eq!(
        store
            .show_news_item("outlet-ve", "geo-multi", None)?
            .geo_origin,
        NewsGeoOrigin::SourceDeclared
    );

    let barc = tags
        .iter()
        .find(|t| t.place_name == "Barcelona")
        .ok_or("missing Barcelona geotag")?;
    assert_eq!(barc.country_code, "VE");
    assert!(barc.ambiguous);
    assert_eq!(barc.disambiguation_basis, "outlet_country_disambiguated");
    assert_eq!(barc.geo_origin, NewsGeoOrigin::TextInferred);

    assert!(
        tags.iter()
            .any(|t| t.place_id == "geonames:360630" && t.matched_script == "arabic")
    );
    assert!(
        tags.iter()
            .any(|t| t.place_id == "geonames:1816670" && t.matched_script == "cjk")
    );
    assert!(
        tags.iter()
            .any(|t| t.place_id == "geonames:1850147" && t.matched_script == "cjk")
    );
    assert!(
        tags.iter()
            .any(|t| t.place_id == "geonames:1261481" && t.matched_script == "devanagari")
    );
    assert!(!tags.iter().any(|t| t.place_name == "Budapest"));
    assert_eq!(
        store.list_news_geo_inferences("outlet-ve", "geo-multi", None)?,
        tags
    );
    Ok(())
}

fn link_egyptian_station_for_corroboration(dir: &std::path::Path, store: &mut Store) -> TestResult {
    let dummy = dir.join("ffmpeg-stub");
    std::fs::write(&dummy, b"stub")?;
    store.configure_dvr(
        100 * 1024 * 1024,
        64 * 1024 * 1024,
        14,
        &dummy.display().to_string(),
    )?;
    let station_id = "12345678-1234-1234-1234-123456789abc";
    let body = serde_json::json!([{
        "stationuuid": station_id,
        "name": "Cairo Radio Desk",
        "url": "https://radio.example/cairo",
        "countrycode": "EG",
        "language": "arabic",
        "tags": "news",
        "lastcheckok": 1
    }]);
    let refresh_req = crate::discovery::RefreshRequest {
        filter: crate::discovery::StationFilter::default(),
        limit: 10,
        offset: 0,
        mirror: None,
        network: NetworkScope::PublicInternet {},
    };
    store.begin_refresh_at("dir-cairo-1", &refresh_req, 1)?;
    let batch = crate::discovery::radio_browser::parse(
        &serde_json::to_vec(&body)?,
        10,
        "https://directory.example".into(),
    )?;
    store.finish_refresh("dir-cairo-1", batch)?;
    store.add_station_source(
        station_id,
        "radio:cairo-v1",
        crate::sources::RedirectPolicy::Deny,
    )?;
    Ok(())
}

fn seed_audio_transcript_for_corroboration(
    dir: &std::path::Path,
    store: &mut Store,
    script: &str,
) -> TestResult {
    use crate::{
        recognition::{
            LocalAsrOutcome, LocalAsrRequest, ReapedLocalAsr, RecognitionCoverage, RecognitionCue,
            RecognitionOutput, sha256_hex,
        },
        sources::HttpHop,
        storage::dvr::{Publication, Retention},
    };

    link_egyptian_station_for_corroboration(dir, store)?;
    let job = store
        .admit_recording(
            "rec-cairo-1",
            "radio:cairo-v1",
            60,
            1_000_000,
            Retention::Temporary,
            false,
        )?
        .ok_or("missing rec job")?;
    let media_bytes = b"RIFF-cairo-audio";
    let media_sha = sha256_hex(media_bytes);
    store.publish_recording(
        &job.version,
        &Publication {
            bytes: media_bytes.len() as u64,
            sha256: media_sha.clone(),
            format: "wav",
            decoded_microseconds: 2_000_000,
            end_reason: "end_of_body",
            http_route: vec![HttpHop {
                origin: "https://radio.example".into(),
                peer: ([8, 8, 8, 8], 443).into(),
                status: 200,
            }],
            observations: Vec::new(),
            segments_sealed: false,
            gap: None,
        },
    )?;
    let rec = store.recording("rec-cairo-1")?;
    crate::recordings::checked_directory(dir, true)?;
    std::fs::write(
        crate::recordings::media_path(dir, &rec.intervals[0].object_key)?,
        media_bytes,
    )?;
    store.admit_analysis("pin-c1", "rec-cairo-1", false, 90)?;
    store.publish_analysis("pin-c1", 1)?;
    let (_, work) = store.admit_local_asr(
        &LocalAsrRequest {
            id: "asr-c1".into(),
            analysis_id: "pin-c1".into(),
            analysis_revision: 1,
            profile: "synth".into(),
            profile_sha256: "b".repeat(64),
            parent_revision: 0,
        },
        100,
    )?;
    let work = work.ok_or("missing work")?;
    let out = RecognitionOutput {
        profile_sha256: work.job.request.profile_sha256.clone(),
        manifest_sha256: work.job.manifest_sha256.clone(),
        coverages: vec![RecognitionCoverage {
            ordinal: 0,
            interval_ordinal: 0,
            start_us: 0,
            end_us: 2_000_000,
            source_sha256: media_sha,
            decoded_sha256: "c".repeat(64),
            sample_rate: 16_000,
            sample_count: 32_000,
        }],
        cues: vec![RecognitionCue {
            ordinal: 0,
            start_us: 0,
            end_us: 2_000_000,
            script: script.into(),
        }],
    };
    let proof = ReapedLocalAsr::synthetic_fixture(&work, LocalAsrOutcome::Succeeded(out));
    store.finish_local_asr(&work, &proof, 101)?;
    Ok(())
}

#[test]
fn cross_source_corroboration_collapses_syndicated_news_and_stays_unresolved() -> TestResult {
    let dir = tempdir()?;
    let mut store = Store::open(&dir.path().join("catalog.db"))?;
    let now_ms = crate::storage::now_ms()?;

    for (id, cc, city) in [
        ("out-1", "EG", "Cairo"),
        ("out-2", "EG", "Cairo"),
        ("out-3", "EG", "Alexandria"),
    ] {
        store.register_news_source(
            &sample_spec(id, &format!("https://{id}.invalid"), cc, city),
            100,
        )?;
    }

    let wire = "Cairo reservoir authorities confirmed planned spillway maintenance across three agricultural canals.";
    for (src, iid, text) in [
        ("out-1", "n1", wire.to_owned()),
        ("out-2", "n2", format!("{wire} Syndicated wire edition.")),
        (
            "out-3",
            "n3",
            "Independent Cairo correspondent noticed reservoir level changes downstream."
                .to_owned(),
        ),
    ] {
        let mut article = story_input(
            iid,
            NewsItemIdentityKind::PublisherGuid,
            &format!("https://{src}.invalid/{iid}"),
            "Cairo reservoir note",
            &text,
        );
        article.published_ms = Some(now_ms - 60_000);
        store.commit_news_refresh(&feed_commit(src, vec![article], 'b', 0), now_ms)?;
        store.geotag_news_item(src, iid, None, now_ms)?;
    }

    seed_audio_transcript_for_corroboration(
        dir.path(),
        &mut store,
        "Cairo reservoir watch announced on air.",
    )?;

    let query_now_ms = crate::storage::now_ms()?;
    let report =
        store.corroborate_cross_source("reservoir", Some("Cairo"), Some("EG"), 24, query_now_ms)?;
    assert_eq!(report.status, "unresolved");
    assert_eq!(report.independence, "unknown");
    assert!(!report.summary.to_ascii_lowercase().contains("confirmed"));
    assert_eq!(report.outlet_count, 3);
    assert_eq!(report.distinct_repetition_group_count, 2);
    assert_eq!(report.station_count, 1);
    assert_eq!(report.audio_matches.len(), 1);
    Ok(())
}

fn seed_news_finding_sources(store: &mut Store) -> TestResult {
    store.register_source(
        "radio:tr-v1",
        &crate::sources::HttpSource::new(
            "Seed Station",
            "https://radio.invalid/tr",
            NetworkScope::PublicInternet {},
        )?,
    )?;
    store.register_news_source(
        &sample_spec("src-tr", "https://tr.invalid", "EG", "Cairo"),
        100,
    )?;
    let article = story_input(
        "item-tr",
        NewsItemIdentityKind::PublisherGuid,
        "https://tr.invalid/1",
        "Headline",
        "Original report.",
    );
    store.commit_news_refresh(&feed_commit("src-tr", vec![article], 'a', 0), 200)?;
    Ok(())
}

#[test]
fn publish_news_finding_canonicalizes_translation_target_and_replays() -> TestResult {
    use crate::{
        monitor::{MonitorSpec, MonitorTerm},
        translation::{HY_MT2_PLAIN, LLAMA_CPP_COMPLETION, TranslationProfile},
    };
    let dir = tempdir()?;
    let mut store = Store::open(&dir.path().join("catalog.db"))?;
    seed_news_finding_sources(&mut store)?;
    let mut mt = TranslationProfile {
        id: "prof-tr".into(),
        engine: LLAMA_CPP_COMPLETION.into(),
        template: HY_MT2_PLAIN.into(),
        runtime_dir: dir.path().join("mt").display().to_string(),
        executable: "llama-completion".into(),
        runtime_sha256: "4".repeat(64),
        runtime_files: 1,
        runtime_bytes: 100,
        model_path: dir.path().join("mt.gguf").display().to_string(),
        model_sha256: "5".repeat(64),
        model_bytes: 200,
        languages: "ar,en".into(),
        targets: "en".into(),
        threads: 2,
        memory_bytes: 1 << 30,
        cue_deadline_ms: 60_000,
        profile_sha256: String::new(),
    };
    mt.profile_sha256 = mt.identity()?;
    store.add_translation_profile(&mt, 250)?;
    store.store_news_translation(
        &super::NewsItemTranslationInput {
            source_id: "src-tr".to_owned(),
            item_id: "item-tr".to_owned(),
            item_revision: 1,
            target: "en".to_owned(),
            profile_id: mt.id.clone(),
            profile_sha256: mt.profile_sha256,
            source_language: Some("ar".to_owned()),
            state: "translated".to_owned(),
            reason: None,
            translated_title: Some("Flood warning headline".to_owned()),
            translated_summary: Some("Canal spillway watch".to_owned()),
            translated_body: Some("Canal spillway watch issued.".to_owned()),
        },
        300,
    )?;
    let report = store.corroborate_cross_source("spillway", None, None, 24, 1000)?;
    assert_eq!(
        report.news_matches[0].translation_target.as_deref(),
        Some("en")
    );
    assert_eq!(report.news_matches[0].translation_revision, Some(1));
    store.create_monitor(
        "mon-tr",
        &MonitorSpec {
            name: "Spillway Watch".to_owned(),
            goal: "Track flood bulletins".to_owned(),
            terms: vec![MonitorTerm {
                text: "spillway".to_owned(),
                language: "en".to_owned(),
            }],
            sources: vec!["radio:tr-v1".to_owned()],
            candidate_sources: Vec::new(),
            schedules: Vec::new(),
            daily_audio_seconds: 3_600,
            total_audio_seconds: 7_200,
            recognition_profile: None,
            translation_profile: Some(mt.id),
            translation_target: Some("en".to_owned()),
            capture: None,
        },
        350,
    )?;
    let spec = crate::news::NewsFindingSpec {
        audio_finding_id: None,
        monitor_id: "mon-tr".to_owned(),
        finding_id: "find-tr".to_owned(),
        source_id: "src-tr".to_owned(),
        item_id: "item-tr".to_owned(),
        item_revision: 1,
        translation_target: Some(" EN ".to_owned()),
        translation_revision: Some(1),
        matched_term: "spillway".to_owned(),
    };
    let first = store.publish_news_finding(&spec, 400)?;
    assert_eq!(first.translation_target.as_deref(), Some("en"));
    let replayed = store.publish_news_finding(&spec, 500)?;
    assert_eq!(first.id, replayed.id);
    Ok(())
}

#[test]
fn schema_v69_sitemap_history_rollback_retry_monotonic_and_bounded() -> TestResult {
    let dir = tempdir()?;
    let db_path = dir.path().join("catalog.db");
    drop(Store::open(&db_path)?);
    let raw = Connection::open(&db_path)?;
    revert_069_for_tests(&raw)?;
    revert_069_for_tests(&raw)?;
    let downgraded: u32 = raw.pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(downgraded, 68);
    // Force failure during index creation to verify atomic rollback from v68 to v69.
    raw.execute_batch("CREATE TABLE idx_news_sitemap_urls_source_fetched (x INTEGER);")?;
    assert!(Store::open(&db_path).is_err());
    let still_68: u32 = raw.pragma_query_value(None, "user_version", |row| row.get(0))?;
    assert_eq!(still_68, 68);
    raw.execute_batch("DROP TABLE idx_news_sitemap_urls_source_fetched;")?;
    drop(raw);

    let mut store = Store::open(&db_path)?;
    let spec = sample_spec("sitemap-wire", "https://sitemap.invalid", "US", "Denver");
    store.register_news_source(&spec, 1_000)?;

    // Reject empty and oversize URLs fail-closed without mutating state.
    let mut bad_commit = feed_commit("sitemap-wire", Vec::new(), 'a', 0);
    bad_commit.sitemap_updates = vec![NewsSitemapUrlUpdate {
        url: "   ".to_owned(),
        lastmod_ms: 100,
    }];
    assert!(matches!(
        store.commit_news_refresh(&bad_commit, 1_100),
        Err(Error::InvalidInput(_))
    ));
    assert!(
        store
            .load_news_source_refresh_context("sitemap-wire")?
            .sitemap_lastmod_ms
            .is_empty()
    );

    // Record T1, confirm an older T0 does not regress it, then advance to T2.
    let mut c1 = feed_commit("sitemap-wire", Vec::new(), 'b', 0);
    c1.sitemap_updates = vec![NewsSitemapUrlUpdate {
        url: "https://sitemap.invalid/articles/1".to_owned(),
        lastmod_ms: 2_000,
    }];
    store.commit_news_refresh(&c1, 1_200)?;

    let mut c_older = feed_commit("sitemap-wire", Vec::new(), 'c', 0);
    c_older.sitemap_updates = vec![NewsSitemapUrlUpdate {
        url: "https://sitemap.invalid/articles/1".to_owned(),
        lastmod_ms: 1_500,
    }];
    store.commit_news_refresh(&c_older, 1_300)?;
    assert_eq!(
        store
            .load_news_source_refresh_context("sitemap-wire")?
            .sitemap_lastmod_ms
            .get("https://sitemap.invalid/articles/1"),
        Some(&2_000)
    );

    let mut c2 = feed_commit("sitemap-wire", Vec::new(), 'd', 0);
    c2.sitemap_updates = vec![NewsSitemapUrlUpdate {
        url: "https://sitemap.invalid/articles/1".to_owned(),
        lastmod_ms: 3_000,
    }];
    store.commit_news_refresh(&c2, 1_400)?;
    assert_eq!(
        store
            .load_news_source_refresh_context("sitemap-wire")?
            .sitemap_lastmod_ms
            .get("https://sitemap.invalid/articles/1"),
        Some(&3_000)
    );

    // Enforce bounded per-source retention across batches.
    for batch in 0..5_usize {
        let updates: Vec<NewsSitemapUrlUpdate> = (0..450_usize)
            .map(|offset| {
                let idx = batch * 450 + offset;
                NewsSitemapUrlUpdate {
                    url: format!("https://sitemap.invalid/articles/bulk-{idx:04}"),
                    lastmod_ms: 5_000 + i64::try_from(idx).unwrap_or(0),
                }
            })
            .collect();
        let mut c_bulk = feed_commit("sitemap-wire", Vec::new(), 'e', 0);
        c_bulk.sitemap_updates = updates;
        store.commit_news_refresh(&c_bulk, 2_000 + i64::try_from(batch).unwrap_or(0))?;
    }
    let ctx = store.load_news_source_refresh_context("sitemap-wire")?;
    assert_eq!(
        ctx.sitemap_lastmod_ms.len(),
        usize::try_from(MAX_SITEMAP_HISTORY_PER_SOURCE)?
    );
    assert!(
        ctx.sitemap_lastmod_ms
            .contains_key("https://sitemap.invalid/articles/bulk-2249")
    );
    Ok(())
}

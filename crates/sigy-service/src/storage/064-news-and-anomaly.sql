-- Schema v64: bounded news outlet sources (#13), append-only item revisions,
-- and isolated opt-in anomaly lens tables (OFF by default, never coupled to claims).

CREATE TABLE news_sources (
    id TEXT PRIMARY KEY NOT NULL CHECK(
        length(id) BETWEEN 1 AND 128 AND id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    name TEXT NOT NULL CHECK(length(name) BETWEEN 1 AND 200),
    mode TEXT NOT NULL CHECK(mode IN ('feed', 'scrape', 'both')),
    feed_url TEXT CHECK(feed_url IS NULL OR length(feed_url) BETWEEN 1 AND 2048),
    origin TEXT NOT NULL CHECK(length(origin) BETWEEN 1 AND 512),
    language_hint TEXT CHECK(language_hint IS NULL OR length(language_hint) BETWEEN 1 AND 35),
    network_json TEXT NOT NULL CHECK(
        json_valid(network_json) AND length(CAST(network_json AS BLOB)) BETWEEN 2 AND 1024
    ),
    redirects TEXT NOT NULL CHECK(length(redirects) BETWEEN 1 AND 64),
    poll_floor_ms INTEGER NOT NULL CHECK(poll_floor_ms >= 1800000),
    country_code TEXT NOT NULL CHECK(length(country_code) = 2),
    city TEXT CHECK(city IS NULL OR length(city) BETWEEN 1 AND 128),
    lat_e5 INTEGER CHECK(lat_e5 IS NULL OR lat_e5 BETWEEN -9000000 AND 9000000),
    lon_e5 INTEGER CHECK(lon_e5 IS NULL OR lon_e5 BETWEEN -18000000 AND 18000000),
    radius_km INTEGER CHECK(radius_km IS NULL OR radius_km BETWEEN 1 AND 5000),
    geo_origin TEXT NOT NULL CHECK(geo_origin IN ('source_declared', 'text_inferred')),
    scrape_json TEXT CHECK(
        scrape_json IS NULL OR (json_valid(scrape_json) AND length(CAST(scrape_json AS BLOB)) BETWEEN 2 AND 8192)
    ),
    created_ms INTEGER NOT NULL CHECK(created_ms >= 0),
    CHECK((lat_e5 IS NULL) = (lon_e5 IS NULL))
) STRICT;

CREATE TRIGGER news_sources_retained
BEFORE DELETE ON news_sources
BEGIN
    SELECT RAISE(ABORT, 'news source is retained');
END;

CREATE TABLE news_politeness (
    source_id TEXT PRIMARY KEY NOT NULL REFERENCES news_sources(id),
    etag TEXT CHECK(etag IS NULL OR length(etag) BETWEEN 1 AND 512),
    last_modified TEXT CHECK(last_modified IS NULL OR length(last_modified) BETWEEN 1 AND 128),
    last_refresh_ms INTEGER CHECK(last_refresh_ms IS NULL OR last_refresh_ms >= 0),
    next_allowed_ms INTEGER CHECK(next_allowed_ms IS NULL OR next_allowed_ms >= 0),
    consecutive_failures INTEGER NOT NULL DEFAULT 0 CHECK(consecutive_failures >= 0),
    circuit_open_until_ms INTEGER CHECK(
        circuit_open_until_ms IS NULL OR circuit_open_until_ms >= 0
    ),
    pages_fetched INTEGER NOT NULL DEFAULT 0 CHECK(pages_fetched >= 0),
    articles_extracted INTEGER NOT NULL DEFAULT 0 CHECK(articles_extracted >= 0),
    partial_count INTEGER NOT NULL DEFAULT 0 CHECK(partial_count >= 0),
    unsupported_count INTEGER NOT NULL DEFAULT 0 CHECK(unsupported_count >= 0),
    empty_count INTEGER NOT NULL DEFAULT 0 CHECK(empty_count >= 0),
    robots_skipped_count INTEGER NOT NULL DEFAULT 0 CHECK(robots_skipped_count >= 0),
    deduplicated_count INTEGER NOT NULL DEFAULT 0 CHECK(deduplicated_count >= 0),
    last_document_sha256 TEXT CHECK(
        last_document_sha256 IS NULL OR (
            length(last_document_sha256) = 64 AND last_document_sha256 NOT GLOB '*[^0-9a-f]*'
        )
    ),
    last_failure TEXT CHECK(last_failure IS NULL OR length(last_failure) BETWEEN 1 AND 256)
) STRICT;

CREATE TABLE news_items (
    source_id TEXT NOT NULL REFERENCES news_sources(id),
    item_id TEXT NOT NULL CHECK(
        length(item_id) BETWEEN 1 AND 128 AND item_id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    identity_kind TEXT NOT NULL CHECK(
        identity_kind IN ('publisher_guid', 'canonical_url', 'derived_link_time')
    ),
    guid TEXT CHECK(guid IS NULL OR length(guid) BETWEEN 1 AND 2048),
    canonical_url TEXT CHECK(canonical_url IS NULL OR length(canonical_url) BETWEEN 1 AND 2048),
    latest_revision INTEGER NOT NULL CHECK(latest_revision >= 1),
    in_latest_feed INTEGER NOT NULL CHECK(in_latest_feed IN (0, 1)),
    first_observed_ms INTEGER NOT NULL CHECK(first_observed_ms >= 0),
    last_observed_ms INTEGER NOT NULL CHECK(last_observed_ms >= first_observed_ms),
    PRIMARY KEY (source_id, item_id)
) STRICT;

CREATE TRIGGER news_items_identity_immutable
BEFORE UPDATE OF source_id, item_id, identity_kind, guid, first_observed_ms ON news_items
BEGIN
    SELECT RAISE(ABORT, 'news item identity is immutable');
END;

CREATE TRIGGER news_items_retained
BEFORE DELETE ON news_items
BEGIN
    SELECT RAISE(ABORT, 'news item is retained');
END;

CREATE TABLE news_item_revisions (
    source_id TEXT NOT NULL,
    item_id TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision >= 1),
    title TEXT CHECK(title IS NULL OR length(title) <= 512),
    author TEXT CHECK(author IS NULL OR length(author) <= 256),
    rights TEXT CHECK(rights IS NULL OR length(rights) <= 512),
    published_ms INTEGER,
    updated_ms INTEGER,
    fetched_ms INTEGER NOT NULL CHECK(fetched_ms >= 0),
    language_hint TEXT CHECK(language_hint IS NULL OR length(language_hint) BETWEEN 1 AND 35),
    extraction_state TEXT NOT NULL CHECK(extraction_state IN ('full', 'partial', 'unsupported')),
    content_sha256 TEXT NOT NULL CHECK(
        length(content_sha256) = 64 AND content_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    normalized_sha256 TEXT NOT NULL CHECK(
        length(normalized_sha256) = 64 AND normalized_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    simhash64 TEXT NOT NULL CHECK(
        length(simhash64) = 16 AND simhash64 NOT GLOB '*[^0-9a-f]*'
    ),
    repetition_group TEXT NOT NULL CHECK(length(repetition_group) BETWEEN 3 AND 64),
    geo_origin TEXT NOT NULL CHECK(geo_origin IN ('source_declared', 'text_inferred')),
    country_code TEXT NOT NULL CHECK(length(country_code) = 2),
    city TEXT CHECK(city IS NULL OR length(city) BETWEEN 1 AND 128),
    lat_e5 INTEGER CHECK(lat_e5 IS NULL OR lat_e5 BETWEEN -9000000 AND 9000000),
    lon_e5 INTEGER CHECK(lon_e5 IS NULL OR lon_e5 BETWEEN -18000000 AND 18000000),
    summary_text TEXT NOT NULL CHECK(length(summary_text) <= 8192),
    body_text TEXT NOT NULL CHECK(length(body_text) <= 131072),
    PRIMARY KEY (source_id, item_id, revision),
    FOREIGN KEY (source_id, item_id) REFERENCES news_items(source_id, item_id),
    CHECK((lat_e5 IS NULL) = (lon_e5 IS NULL))
) STRICT;

CREATE TRIGGER news_item_revisions_append_only_update
BEFORE UPDATE ON news_item_revisions
BEGIN
    SELECT RAISE(ABORT, 'news item revision is append-only');
END;

CREATE TRIGGER news_item_revisions_append_only_delete
BEFORE DELETE ON news_item_revisions
BEGIN
    SELECT RAISE(ABORT, 'news item revision is retained');
END;

CREATE INDEX idx_news_item_revisions_norm
    ON news_item_revisions(normalized_sha256);

CREATE INDEX idx_news_item_revisions_group
    ON news_item_revisions(repetition_group);

CREATE TABLE news_outlier_lens_config (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    enabled INTEGER NOT NULL DEFAULT 0 CHECK(enabled IN (0, 1)),
    updated_ms INTEGER NOT NULL CHECK(updated_ms >= 0)
) STRICT;

INSERT INTO news_outlier_lens_config(id, enabled, updated_ms)
VALUES (1, 0, 0);

CREATE TABLE news_outlier_signals (
    id TEXT PRIMARY KEY NOT NULL CHECK(
        length(id) BETWEEN 1 AND 128 AND id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    subject_kind TEXT NOT NULL CHECK(
        subject_kind IN ('news_item', 'source_window', 'topic')
    ),
    subject_id TEXT NOT NULL CHECK(length(subject_id) BETWEEN 1 AND 256),
    baseline_days INTEGER NOT NULL CHECK(baseline_days = 28),
    baseline_count INTEGER NOT NULL CHECK(baseline_count >= 0),
    observed_count INTEGER NOT NULL CHECK(observed_count >= 0),
    outlier_score_milli INTEGER NOT NULL CHECK(outlier_score_milli >= 0),
    signals_fired_json TEXT NOT NULL CHECK(
        json_valid(signals_fired_json) AND length(CAST(signals_fired_json AS BLOB)) BETWEEN 2 AND 4096
    ),
    provenance TEXT NOT NULL CHECK(length(provenance) BETWEEN 1 AND 512),
    status TEXT NOT NULL DEFAULT 'unverified' CHECK(status = 'unverified'),
    created_ms INTEGER NOT NULL CHECK(created_ms >= 0)
) STRICT;

CREATE TRIGGER news_outlier_signals_retained
BEFORE DELETE ON news_outlier_signals
BEGIN
    SELECT RAISE(ABORT, 'news outlier signal is retained');
END;

PRAGMA user_version = 64;

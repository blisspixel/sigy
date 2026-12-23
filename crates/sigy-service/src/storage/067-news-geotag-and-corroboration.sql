-- Schema v67: offline multi-script news text geotagging (#13 Phase 2) and
-- place-baseline anomaly lens widening (#13 Phase 3).

CREATE TABLE news_item_geo_inferences (
    source_id TEXT NOT NULL,
    item_id TEXT NOT NULL,
    item_revision INTEGER NOT NULL CHECK(item_revision >= 1),
    place_id TEXT NOT NULL CHECK(length(place_id) BETWEEN 1 AND 64),
    geo_origin TEXT NOT NULL CHECK(geo_origin = 'text_inferred'),
    confidence_milli INTEGER NOT NULL CHECK(confidence_milli BETWEEN 0 AND 1000),
    ambiguous INTEGER NOT NULL CHECK(ambiguous IN (0, 1)),
    matched_text TEXT NOT NULL CHECK(length(matched_text) BETWEEN 1 AND 128),
    matched_script TEXT NOT NULL CHECK(length(matched_script) BETWEEN 1 AND 32),
    disambiguation_basis TEXT NOT NULL CHECK(length(disambiguation_basis) BETWEEN 1 AND 64),
    lat_e5 INTEGER NOT NULL CHECK(lat_e5 BETWEEN -9000000 AND 9000000),
    lon_e5 INTEGER NOT NULL CHECK(lon_e5 BETWEEN -18000000 AND 18000000),
    place_name TEXT NOT NULL CHECK(length(place_name) BETWEEN 1 AND 128),
    country_code TEXT NOT NULL CHECK(length(country_code) = 2),
    inferred_ms INTEGER NOT NULL CHECK(inferred_ms >= 0),
    PRIMARY KEY (source_id, item_id, item_revision, place_id),
    FOREIGN KEY (source_id, item_id, item_revision)
        REFERENCES news_item_revisions(source_id, item_id, revision)
) STRICT;

CREATE INDEX idx_news_geo_country_place
    ON news_item_geo_inferences(country_code, place_id);

CREATE TRIGGER news_item_geo_inferences_no_update
BEFORE UPDATE ON news_item_geo_inferences
BEGIN
    SELECT RAISE(ABORT, 'news item geo inference is append-only');
END;

CREATE TRIGGER news_item_geo_inferences_retained
BEFORE DELETE ON news_item_geo_inferences
BEGIN
    SELECT RAISE(ABORT, 'news item geo inference is retained');
END;

DROP TRIGGER IF EXISTS news_outlier_signals_retained;
ALTER TABLE news_outlier_signals RENAME TO news_outlier_signals_v66;

CREATE TABLE news_outlier_signals (
    id TEXT PRIMARY KEY NOT NULL CHECK(
        length(id) BETWEEN 1 AND 128 AND id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    subject_kind TEXT NOT NULL CHECK(
        subject_kind IN ('news_item', 'source_window', 'topic', 'place')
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

INSERT INTO news_outlier_signals(
    id, subject_kind, subject_id, baseline_days, baseline_count,
    observed_count, outlier_score_milli, signals_fired_json, provenance,
    status, created_ms
)
SELECT
    id, subject_kind, subject_id, baseline_days, baseline_count,
    observed_count, outlier_score_milli, signals_fired_json, provenance,
    status, created_ms
FROM news_outlier_signals_v66;

DROP TABLE news_outlier_signals_v66;

CREATE TRIGGER news_outlier_signals_retained
BEFORE DELETE ON news_outlier_signals
BEGIN
    SELECT RAISE(ABORT, 'news outlier signal is retained');
END;

PRAGMA user_version = 67;

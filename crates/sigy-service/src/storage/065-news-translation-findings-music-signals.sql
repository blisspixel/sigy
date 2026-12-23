-- Schema v65: news item translations (#13), cross-source monitor_news_findings (#13),
-- Stage 8 music observations, and Stage 10 strictly receive-only signal artifacts.

CREATE TABLE news_item_translations (
    source_id TEXT NOT NULL,
    item_id TEXT NOT NULL,
    item_revision INTEGER NOT NULL CHECK(item_revision >= 1),
    target TEXT NOT NULL CHECK(length(target) BETWEEN 2 AND 35),
    revision INTEGER NOT NULL CHECK(revision BETWEEN 1 AND 64),
    profile_id TEXT NOT NULL REFERENCES translation_profiles(id),
    profile_sha256 TEXT NOT NULL CHECK(
        length(profile_sha256) = 64 AND profile_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    source_language TEXT CHECK(
        source_language IS NULL OR length(source_language) BETWEEN 2 AND 35
    ),
    state TEXT NOT NULL CHECK(state IN ('translated', 'untranslated')),
    reason TEXT CHECK(reason IS NULL OR length(reason) BETWEEN 1 AND 128),
    translated_title TEXT CHECK(translated_title IS NULL OR length(translated_title) <= 1024),
    translated_summary TEXT CHECK(translated_summary IS NULL OR length(translated_summary) <= 16384),
    translated_body TEXT CHECK(translated_body IS NULL OR length(translated_body) <= 262144),
    created_ms INTEGER NOT NULL CHECK(created_ms >= 0),
    PRIMARY KEY (source_id, item_id, item_revision, target, revision),
    FOREIGN KEY (source_id, item_id, item_revision)
        REFERENCES news_item_revisions(source_id, item_id, revision),
    CHECK((state = 'untranslated') = (reason IS NOT NULL))
) STRICT;

CREATE TRIGGER news_item_translations_no_update
BEFORE UPDATE ON news_item_translations
BEGIN
    SELECT RAISE(ABORT, 'news item translation revision is immutable');
END;

CREATE TRIGGER news_item_translations_retained
BEFORE DELETE ON news_item_translations
BEGIN
    SELECT RAISE(ABORT, 'news item translation revision is retained');
END;

CREATE TABLE monitor_news_findings (
    monitor_id TEXT NOT NULL REFERENCES monitors(id),
    id TEXT NOT NULL CHECK(
        length(id) BETWEEN 1 AND 128 AND id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    news_source_id TEXT NOT NULL,
    item_id TEXT NOT NULL,
    item_revision INTEGER NOT NULL CHECK(item_revision >= 1),
    translation_target TEXT CHECK(
        translation_target IS NULL OR length(translation_target) BETWEEN 2 AND 35
    ),
    translation_revision INTEGER CHECK(
        translation_revision IS NULL OR translation_revision BETWEEN 1 AND 64
    ),
    matched_term TEXT NOT NULL CHECK(length(matched_term) BETWEEN 1 AND 200),
    excerpt TEXT NOT NULL CHECK(length(excerpt) BETWEEN 1 AND 512),
    created_ms INTEGER NOT NULL CHECK(created_ms >= 0),
    PRIMARY KEY (monitor_id, id),
    FOREIGN KEY (news_source_id, item_id, item_revision)
        REFERENCES news_item_revisions(source_id, item_id, revision),
    FOREIGN KEY (news_source_id, item_id, item_revision, translation_target, translation_revision)
        REFERENCES news_item_translations(source_id, item_id, item_revision, target, revision),
    CHECK((translation_target IS NULL) = (translation_revision IS NULL))
) STRICT;

CREATE TRIGGER monitor_news_findings_no_update
BEFORE UPDATE ON monitor_news_findings
BEGIN
    SELECT RAISE(ABORT, 'monitor news finding is immutable');
END;

CREATE TRIGGER monitor_news_findings_retained
BEFORE DELETE ON monitor_news_findings
BEGIN
    SELECT RAISE(ABORT, 'monitor news finding is retained');
END;

CREATE TABLE music_observations (
    id TEXT PRIMARY KEY NOT NULL CHECK(
        length(id) BETWEEN 1 AND 128 AND id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    recording_id TEXT REFERENCES capture_jobs(id),
    source_revision TEXT REFERENCES source_revisions(id),
    canonical_track_key TEXT NOT NULL CHECK(length(canonical_track_key) BETWEEN 4 AND 64),
    title TEXT NOT NULL CHECK(length(title) BETWEEN 1 AND 512),
    artist TEXT NOT NULL CHECK(length(artist) BETWEEN 1 AND 512),
    script_language TEXT CHECK(
        script_language IS NULL OR length(script_language) BETWEEN 1 AND 35
    ),
    fingerprint_sha256 TEXT CHECK(
        fingerprint_sha256 IS NULL OR (
            length(fingerprint_sha256) = 64 AND fingerprint_sha256 NOT GLOB '*[^0-9a-f]*'
        )
    ),
    provenance TEXT NOT NULL CHECK(
        provenance IN ('metadata_icy', 'fingerprint_match', 'manual')
    ),
    category TEXT CHECK(category IS NULL OR length(category) BETWEEN 1 AND 128),
    confidence_milli INTEGER CHECK(
        confidence_milli IS NULL OR confidence_milli BETWEEN 0 AND 1000
    ),
    start_ms INTEGER NOT NULL CHECK(start_ms >= 0),
    duration_seconds INTEGER NOT NULL CHECK(duration_seconds BETWEEN 1 AND 14400),
    created_ms INTEGER NOT NULL CHECK(created_ms >= 0)
) STRICT;

CREATE INDEX idx_music_observations_track_start
    ON music_observations(canonical_track_key, start_ms);

CREATE TRIGGER music_observations_no_update
BEFORE UPDATE ON music_observations
BEGIN
    SELECT RAISE(ABORT, 'music observation is immutable');
END;

CREATE TRIGGER music_observations_retained
BEFORE DELETE ON music_observations
BEGIN
    SELECT RAISE(ABORT, 'music observation is retained');
END;

CREATE TABLE signal_artifacts (
    id TEXT PRIMARY KEY NOT NULL CHECK(
        length(id) BETWEEN 1 AND 128 AND id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    kind TEXT NOT NULL CHECK(
        kind IN ('iq_samples', 'spectrum_filterbank', 'timed_symbols', 'packet_frame', 'telemetry_event')
    ),
    receive_only INTEGER NOT NULL DEFAULT 1 CHECK(receive_only = 1),
    sample_format TEXT NOT NULL CHECK(
        sample_format IN ('cf32_le', 'ci16_le', 'cu8', 'f32_power', 'binary_frame')
    ),
    sample_rate_hz INTEGER CHECK(sample_rate_hz IS NULL OR sample_rate_hz > 0),
    center_freq_hz INTEGER CHECK(center_freq_hz IS NULL OR center_freq_hz > 0),
    bandwidth_hz INTEGER CHECK(bandwidth_hz IS NULL OR bandwidth_hz > 0),
    duration_ms INTEGER NOT NULL CHECK(duration_ms >= 0),
    dropped_samples INTEGER NOT NULL CHECK(dropped_samples >= 0),
    calibration_json TEXT NOT NULL CHECK(
        json_valid(calibration_json) AND length(CAST(calibration_json AS BLOB)) BETWEEN 2 AND 1024
    ),
    units_label TEXT NOT NULL CHECK(length(units_label) BETWEEN 1 AND 64),
    provenance_source TEXT NOT NULL CHECK(length(provenance_source) BETWEEN 1 AND 512),
    license TEXT NOT NULL CHECK(length(license) BETWEEN 1 AND 512),
    payload_sha256 TEXT NOT NULL CHECK(
        length(payload_sha256) = 64 AND payload_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    byte_len INTEGER NOT NULL CHECK(byte_len > 0),
    metadata_complete INTEGER NOT NULL CHECK(metadata_complete IN (0, 1)),
    epochs_json TEXT NOT NULL CHECK(
        json_valid(epochs_json) AND length(CAST(epochs_json AS BLOB)) BETWEEN 2 AND 32768
    ),
    created_ms INTEGER NOT NULL CHECK(created_ms >= 0)
) STRICT;

CREATE TRIGGER signal_artifacts_no_update
BEFORE UPDATE ON signal_artifacts
BEGIN
    SELECT RAISE(ABORT, 'signal artifact is immutable');
END;

CREATE TRIGGER signal_artifacts_retained
BEFORE DELETE ON signal_artifacts
BEGIN
    SELECT RAISE(ABORT, 'signal artifact is retained');
END;

PRAGMA user_version = 65;

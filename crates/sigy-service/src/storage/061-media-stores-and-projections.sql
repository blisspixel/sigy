-- Storage placement registry, crash-safe move receipts, and versioned rebuildable lexical projections (Wave 16B, ST-01..ST-04, AR-02).

CREATE TABLE media_stores (
    id TEXT PRIMARY KEY CHECK (
        length(id) BETWEEN 1 AND 128 AND id NOT GLOB '*[^a-zA-Z0-9._:-]*'
    ),
    kind TEXT NOT NULL CHECK (kind IN ('local_default', 'local_volume', 'nas_profile')),
    root_path TEXT NOT NULL CHECK (
        length(root_path) <= 1024
        AND (
            (kind = 'local_default' AND root_path = '')
            OR (kind != 'local_default' AND length(root_path) >= 1)
        )
    ),
    marker_uuid TEXT NOT NULL CHECK (
        length(marker_uuid) BETWEEN 16 AND 64 AND marker_uuid NOT GLOB '*[^0-9a-f-]*'
    ),
    state TEXT NOT NULL DEFAULT 'active' CHECK (state IN ('active', 'read_only', 'offline')),
    max_inflight_io INTEGER NOT NULL DEFAULT 4 CHECK (max_inflight_io BETWEEN 1 AND 64),
    created_ms INTEGER NOT NULL CHECK (created_ms >= 0),
    updated_ms INTEGER NOT NULL CHECK (updated_ms >= 0)
) STRICT;

INSERT INTO media_stores (
    id,
    kind,
    root_path,
    marker_uuid,
    state,
    max_inflight_io,
    created_ms,
    updated_ms
)
VALUES (
    'default',
    'local_default',
    '',
    '00000000000000000000000000000000',
    'active',
    4,
    0,
    0
);

CREATE TABLE media_object_locations (
    object_key TEXT PRIMARY KEY CHECK (
        length(object_key) BETWEEN 1 AND 128 AND object_key NOT GLOB '*[^a-zA-Z0-9_-]*'
    ),
    store_id TEXT NOT NULL REFERENCES media_stores(id),
    bytes INTEGER NOT NULL CHECK (bytes >= 0),
    sha256 TEXT NOT NULL CHECK (length(sha256) = 64 AND sha256 NOT GLOB '*[^0-9a-f]*'),
    moved_ms INTEGER NOT NULL CHECK (moved_ms >= 0)
) STRICT;

CREATE TABLE media_move_receipts (
    move_id TEXT PRIMARY KEY CHECK (
        length(move_id) BETWEEN 1 AND 128 AND move_id NOT GLOB '*[^a-zA-Z0-9._:-]*'
    ),
    object_key TEXT NOT NULL CHECK (
        length(object_key) BETWEEN 1 AND 128 AND object_key NOT GLOB '*[^a-zA-Z0-9_-]*'
    ),
    from_store_id TEXT NOT NULL REFERENCES media_stores(id),
    to_store_id TEXT NOT NULL REFERENCES media_stores(id),
    bytes INTEGER NOT NULL CHECK (bytes >= 0),
    sha256 TEXT NOT NULL CHECK (length(sha256) = 64 AND sha256 NOT GLOB '*[^0-9a-f]*'),
    state TEXT NOT NULL CHECK (state IN ('staged', 'verified', 'committed', 'completed', 'aborted')),
    temp_reserved_bytes INTEGER NOT NULL CHECK (temp_reserved_bytes >= 0),
    created_ms INTEGER NOT NULL CHECK (created_ms >= 0),
    updated_ms INTEGER NOT NULL CHECK (updated_ms >= 0)
) STRICT;

CREATE INDEX idx_media_move_receipts_state
    ON media_move_receipts(state, updated_ms);

CREATE TABLE lexical_projection_meta (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    generation INTEGER NOT NULL DEFAULT 1 CHECK (generation >= 1),
    tokenizer TEXT NOT NULL DEFAULT 'unicode-trigram-lower-v1' CHECK (length(tokenizer) BETWEEN 1 AND 64),
    log_epoch TEXT NOT NULL DEFAULT '' CHECK (length(log_epoch) <= 64),
    watermark_seq INTEGER NOT NULL DEFAULT 0 CHECK (watermark_seq >= 0),
    backfill_transcript_id TEXT NOT NULL DEFAULT '' CHECK (length(backfill_transcript_id) <= 128),
    backfill_revision INTEGER NOT NULL DEFAULT 0 CHECK (backfill_revision >= 0),
    backfill_complete INTEGER NOT NULL DEFAULT 0 CHECK (backfill_complete IN (0, 1)),
    updated_ms INTEGER NOT NULL DEFAULT 0 CHECK (updated_ms >= 0)
) STRICT;

INSERT INTO lexical_projection_meta (
    id,
    generation,
    tokenizer,
    log_epoch,
    watermark_seq,
    backfill_transcript_id,
    backfill_revision,
    backfill_complete,
    updated_ms
)
VALUES (1, 1, 'unicode-trigram-lower-v1', '', 0, '', 0, 0, 0);

CREATE TABLE lexical_projection_docs (
    generation INTEGER NOT NULL CHECK (generation >= 1),
    transcript_id TEXT NOT NULL CHECK (length(transcript_id) BETWEEN 1 AND 128),
    transcript_revision INTEGER NOT NULL CHECK (transcript_revision >= 1),
    PRIMARY KEY (generation, transcript_id, transcript_revision)
) STRICT;

CREATE TABLE lexical_projection_trigrams (
    generation INTEGER NOT NULL CHECK (generation >= 1),
    trigram TEXT NOT NULL CHECK (length(trigram) >= 1 AND length(CAST(trigram AS BLOB)) <= 32),
    transcript_id TEXT NOT NULL CHECK (length(transcript_id) BETWEEN 1 AND 128),
    transcript_revision INTEGER NOT NULL CHECK (transcript_revision >= 1),
    PRIMARY KEY (generation, trigram, transcript_id, transcript_revision)
) STRICT;

CREATE INDEX idx_lexical_trigrams_lookup
    ON lexical_projection_trigrams(generation, trigram);

PRAGMA user_version = 61;

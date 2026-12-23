-- Temporal knowledge memory, rebuildable topic projections, and frozen task context envelopes (Wave 16C, KM-01..KM-03).

CREATE TABLE topic_projection_meta (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    generation INTEGER NOT NULL DEFAULT 1 CHECK (generation >= 1),
    log_epoch TEXT NOT NULL DEFAULT '' CHECK (length(log_epoch) <= 64),
    watermark_seq INTEGER NOT NULL DEFAULT 0 CHECK (watermark_seq >= 0),
    stale_after_restore INTEGER NOT NULL DEFAULT 0 CHECK (stale_after_restore IN (0, 1)),
    updated_ms INTEGER NOT NULL DEFAULT 0 CHECK (updated_ms >= 0)
) STRICT;

INSERT INTO topic_projection_meta (
    id,
    generation,
    log_epoch,
    watermark_seq,
    stale_after_restore,
    updated_ms
)
VALUES (1, 1, '', 0, 0, 0);

CREATE TABLE topic_projection_edges (
    generation INTEGER NOT NULL CHECK (generation >= 1),
    monitor_id TEXT NOT NULL REFERENCES monitors(id),
    kind TEXT NOT NULL CHECK (
        kind IN (
            'monitor_finding',
            'finding_briefing',
            'supersedes_correction',
            'translation_derivation',
            'mechanical_repetition',
            'claim_sighting'
        )
    ),
    from_node TEXT NOT NULL CHECK (length(from_node) BETWEEN 1 AND 256),
    to_node TEXT NOT NULL CHECK (length(to_node) BETWEEN 1 AND 256),
    detail TEXT NOT NULL DEFAULT '' CHECK (length(detail) <= 512),
    seq_hint INTEGER CHECK (seq_hint IS NULL OR seq_hint >= 0),
    unresolved INTEGER NOT NULL DEFAULT 0 CHECK (unresolved IN (0, 1)),
    PRIMARY KEY (generation, monitor_id, kind, from_node, to_node)
) STRICT;

CREATE INDEX idx_topic_edges_monitor
    ON topic_projection_edges(monitor_id, generation, kind);

CREATE TABLE task_context_envelopes (
    task_id TEXT NOT NULL REFERENCES tasks(id),
    version INTEGER NOT NULL CHECK (version BETWEEN 1 AND 128),
    request_id TEXT NOT NULL CHECK (length(request_id) BETWEEN 1 AND 128),
    monitor_id TEXT NOT NULL REFERENCES monitors(id),
    scope_sha256 TEXT NOT NULL CHECK (
        length(scope_sha256) = 64 AND scope_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    log_epoch TEXT NOT NULL CHECK (
        length(log_epoch) BETWEEN 16 AND 64 AND log_epoch NOT GLOB '*[^0-9a-f]*'
    ),
    cutoff_seq INTEGER NOT NULL CHECK (cutoff_seq >= 0),
    projection_generation INTEGER NOT NULL CHECK (projection_generation >= 1),
    truncated INTEGER NOT NULL CHECK (truncated IN (0, 1)),
    omitted_count INTEGER NOT NULL CHECK (omitted_count >= 0),
    stale_support_count INTEGER NOT NULL CHECK (stale_support_count >= 0),
    missing_support_count INTEGER NOT NULL CHECK (missing_support_count >= 0),
    unresolved_count INTEGER NOT NULL CHECK (unresolved_count >= 0),
    envelope_json TEXT NOT NULL CHECK (
        json_valid(envelope_json) AND length(CAST(envelope_json AS BLOB)) BETWEEN 2 AND 131072
    ),
    envelope_sha256 TEXT NOT NULL CHECK (
        length(envelope_sha256) = 64 AND envelope_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    created_ms INTEGER NOT NULL CHECK (created_ms >= 0),
    PRIMARY KEY (task_id, version),
    UNIQUE (task_id, request_id)
) STRICT;

CREATE TRIGGER task_context_envelope_version_order
BEFORE INSERT ON task_context_envelopes
WHEN NEW.version != COALESCE(
    (SELECT max(version) FROM task_context_envelopes WHERE task_id = NEW.task_id),
    0
) + 1
BEGIN
    SELECT RAISE(ABORT, 'task context envelope version order');
END;

CREATE TRIGGER task_context_envelope_no_update
BEFORE UPDATE ON task_context_envelopes
BEGIN
    SELECT RAISE(ABORT, 'task context envelopes are immutable');
END;

CREATE TRIGGER task_context_envelope_no_delete
BEFORE DELETE ON task_context_envelopes
BEGIN
    SELECT RAISE(ABORT, 'task context envelopes are retained');
END;

PRAGMA user_version = 62;

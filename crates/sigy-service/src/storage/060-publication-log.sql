-- Durable, bounded, identity-only publication log for across-restart change feeds and projection watermarks (Wave 16A, #88).

CREATE TABLE publication_log_meta (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    log_epoch TEXT NOT NULL CHECK (
        length(log_epoch) BETWEEN 16 AND 64 AND log_epoch NOT GLOB '*[^0-9a-f]*'
    ),
    retention_max_rows INTEGER NOT NULL DEFAULT 10000 CHECK (retention_max_rows BETWEEN 1 AND 1000000),
    retention_max_age_ms INTEGER NOT NULL DEFAULT 2592000000 CHECK (retention_max_age_ms BETWEEN 1000 AND 315360000000),
    earliest_retained_seq INTEGER NOT NULL DEFAULT 1 CHECK (earliest_retained_seq >= 1),
    next_seq INTEGER NOT NULL DEFAULT 1 CHECK (next_seq >= earliest_retained_seq)
) STRICT;

INSERT INTO publication_log_meta(
    id,
    log_epoch,
    retention_max_rows,
    retention_max_age_ms,
    earliest_retained_seq,
    next_seq
)
VALUES (1, lower(hex(randomblob(16))), 10000, 2592000000, 1, 1);

CREATE TABLE publication_log (
    seq INTEGER PRIMARY KEY,
    committed_at_us INTEGER NOT NULL CHECK (committed_at_us >= 0),
    kind TEXT NOT NULL CHECK (kind IN (
        'transcript_revision',
        'translation_revision',
        'transcript_correction',
        'finding',
        'briefing',
        'claim_revision',
        'task_publication',
        'task_withdrawal',
        'job_failed',
        'job_interrupted'
    )),
    entity_id TEXT NOT NULL CHECK (
        length(entity_id) BETWEEN 1 AND 128 AND length(CAST(entity_id AS BLOB)) <= 128
    ),
    revision TEXT NOT NULL DEFAULT '' CHECK (
        length(revision) <= 128 AND length(CAST(revision AS BLOB)) <= 128
    ),
    parent_id TEXT NOT NULL DEFAULT '' CHECK (
        length(parent_id) <= 128 AND length(CAST(parent_id AS BLOB)) <= 128
    ),
    origin TEXT NOT NULL CHECK (origin IN ('user', 'monitor', 'task', 'system'))
) STRICT;

CREATE INDEX idx_publication_log_committed
    ON publication_log(committed_at_us, seq);

CREATE TRIGGER publication_log_no_update
BEFORE UPDATE ON publication_log
BEGIN
    SELECT RAISE(ABORT, 'publication log rows are immutable');
END;

PRAGMA user_version = 60;

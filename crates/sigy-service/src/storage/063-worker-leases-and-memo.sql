-- Remote/contained worker registrations, generation-fenced leases, and exact cue memoization (Wave 17).

CREATE TABLE worker_registrations (
    id TEXT PRIMARY KEY CHECK (
        length(id) BETWEEN 1 AND 128 AND id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    executor_class TEXT NOT NULL CHECK (
        executor_class IN ('local_process', 'remote_mtls', 'rootless_container', 'k8s_job')
    ),
    device_label TEXT NOT NULL CHECK (length(device_label) BETWEEN 1 AND 128),
    declared_profiles_json TEXT NOT NULL CHECK (
        json_valid(declared_profiles_json) AND length(CAST(declared_profiles_json AS BLOB)) BETWEEN 2 AND 16384
    ),
    state TEXT NOT NULL CHECK (state IN ('active', 'draining', 'revoked')),
    max_concurrent_leases INTEGER NOT NULL CHECK (max_concurrent_leases BETWEEN 1 AND 64),
    created_ms INTEGER NOT NULL CHECK (created_ms >= 0),
    updated_ms INTEGER NOT NULL CHECK (updated_ms >= 0)
) STRICT;

CREATE TABLE worker_leases (
    lease_id TEXT PRIMARY KEY CHECK (
        length(lease_id) BETWEEN 1 AND 128 AND lease_id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    worker_id TEXT NOT NULL REFERENCES worker_registrations(id),
    job_id TEXT NOT NULL CHECK (
        length(job_id) BETWEEN 1 AND 128 AND job_id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    job_kind TEXT NOT NULL CHECK (job_kind IN ('recognition', 'translation', 'planning')),
    attempt_generation INTEGER NOT NULL CHECK (attempt_generation >= 1),
    spec_sha256 TEXT NOT NULL CHECK (
        length(spec_sha256) = 64 AND spec_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    state TEXT NOT NULL CHECK (
        state IN ('leased', 'cancelling', 'completed', 'failed', 'orphaned', 'revoked')
    ),
    containment_kind TEXT NOT NULL CHECK (
        containment_kind IN ('drained_local', 'fenced_remote')
    ),
    paid_attempt INTEGER NOT NULL CHECK (paid_attempt IN (0, 1)),
    reserved_micros INTEGER NOT NULL CHECK (reserved_micros >= 0),
    granted_ms INTEGER NOT NULL CHECK (granted_ms >= 0),
    heartbeat_ms INTEGER NOT NULL CHECK (heartbeat_ms >= granted_ms),
    expires_ms INTEGER NOT NULL CHECK (expires_ms > granted_ms),
    completed_ms INTEGER CHECK (completed_ms IS NULL OR completed_ms >= granted_ms),
    output_sha256 TEXT CHECK (
        output_sha256 IS NULL OR (length(output_sha256) = 64 AND output_sha256 NOT GLOB '*[^0-9a-f]*')
    ),
    executor_device TEXT CHECK (
        executor_device IS NULL OR length(executor_device) BETWEEN 1 AND 128
    ),
    uncertain_liability INTEGER NOT NULL DEFAULT 0 CHECK (uncertain_liability IN (0, 1)),
    UNIQUE (job_id, attempt_generation)
) STRICT;

CREATE INDEX idx_worker_leases_state_expiry
    ON worker_leases(state, expires_ms);

CREATE TRIGGER worker_lease_no_delete
BEFORE DELETE ON worker_leases
BEGIN
    SELECT RAISE(ABORT, 'worker leases are retained');
END;

CREATE TRIGGER worker_lease_no_reopen
BEFORE UPDATE ON worker_leases
WHEN OLD.state IN ('completed', 'failed', 'orphaned', 'revoked')
 AND NEW.state IN ('leased', 'cancelling')
BEGIN
    SELECT RAISE(ABORT, 'terminal worker lease cannot reopen');
END;

CREATE TABLE translation_memo_entries (
    memo_key TEXT PRIMARY KEY CHECK (
        length(memo_key) = 64 AND memo_key NOT GLOB '*[^0-9a-f]*'
    ),
    engine TEXT NOT NULL CHECK (length(engine) BETWEEN 1 AND 128),
    template TEXT NOT NULL CHECK (length(template) BETWEEN 1 AND 128),
    profile_sha256 TEXT NOT NULL CHECK (
        length(profile_sha256) = 64 AND profile_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    source_language TEXT NOT NULL CHECK (length(source_language) BETWEEN 1 AND 35),
    target TEXT NOT NULL CHECK (length(target) BETWEEN 2 AND 35),
    input_cue_sha256 TEXT NOT NULL CHECK (
        length(input_cue_sha256) = 64 AND input_cue_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    output_json TEXT NOT NULL CHECK (
        json_valid(output_json) AND length(CAST(output_json AS BLOB)) BETWEEN 2 AND 16384
    ),
    output_sha256 TEXT NOT NULL CHECK (
        length(output_sha256) = 64 AND output_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    hit_count INTEGER NOT NULL DEFAULT 1 CHECK (hit_count >= 1),
    created_ms INTEGER NOT NULL CHECK (created_ms >= 0),
    last_hit_ms INTEGER NOT NULL CHECK (last_hit_ms >= created_ms)
) STRICT;

CREATE INDEX idx_translation_memo_lru
    ON translation_memo_entries(last_hit_ms ASC, memo_key ASC);

PRAGMA user_version = 63;

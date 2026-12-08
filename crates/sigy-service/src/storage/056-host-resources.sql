-- Durable aggregate host resource policy and active/recovery_held claims
-- across capture, direct listen, retained readers, verification, recognition,
-- translation, and optional exclusive devices (S-06, Decision 0129).

CREATE TABLE host_resource_policy (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    max_memory_bytes INTEGER NOT NULL CHECK(
        max_memory_bytes BETWEEN 536870912 AND 1099511627776
    ),
    max_cpu_milli INTEGER NOT NULL CHECK(
        max_cpu_milli BETWEEN 1000 AND 256000
    ),
    max_worker_slots INTEGER NOT NULL CHECK(
        max_worker_slots BETWEEN 2 AND 64
    ),
    max_device_slots INTEGER NOT NULL CHECK(
        max_device_slots BETWEEN 0 AND 16
    ),
    capture_headroom_memory_bytes INTEGER NOT NULL CHECK(
        capture_headroom_memory_bytes >= 0
    ),
    capture_headroom_cpu_milli INTEGER NOT NULL CHECK(
        capture_headroom_cpu_milli >= 0
    ),
    capture_headroom_worker_slots INTEGER NOT NULL CHECK(
        capture_headroom_worker_slots BETWEEN 0 AND 64
    ),
    CHECK (
        capture_headroom_memory_bytes <= max_memory_bytes
        AND capture_headroom_cpu_milli <= max_cpu_milli
        AND capture_headroom_worker_slots <= max_worker_slots
    )
) STRICT;

INSERT INTO host_resource_policy(
    id,
    max_memory_bytes,
    max_cpu_milli,
    max_worker_slots,
    max_device_slots,
    capture_headroom_memory_bytes,
    capture_headroom_cpu_milli,
    capture_headroom_worker_slots
) VALUES (
    1,
    8589934592,
    8000,
    8,
    1,
    1610612736,
    1500,
    2
);

CREATE TRIGGER host_resource_policy_no_delete
BEFORE DELETE ON host_resource_policy
BEGIN
    SELECT RAISE(ABORT, 'host resource policy row cannot be deleted');
END;

CREATE TABLE resource_claims (
    claim_id TEXT PRIMARY KEY CHECK(
        length(claim_id) BETWEEN 1 AND 160 AND claim_id NOT GLOB '*[^A-Za-z0-9_.:/-]*'
    ),
    workload_class TEXT NOT NULL CHECK(
        workload_class IN (
            'capture',
            'listen',
            'retained_reader',
            'verification',
            'recognition',
            'translation'
        )
    ),
    owner_id TEXT NOT NULL CHECK(
        length(owner_id) BETWEEN 1 AND 128 AND owner_id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    generation INTEGER NOT NULL CHECK(generation >= 0),
    state TEXT NOT NULL CHECK(state IN ('active', 'recovery_held', 'released')),
    memory_bytes INTEGER NOT NULL CHECK(memory_bytes >= 0),
    cpu_milli INTEGER NOT NULL CHECK(cpu_milli >= 0),
    worker_slots INTEGER NOT NULL CHECK(worker_slots BETWEEN 0 AND 64),
    device_slots INTEGER NOT NULL CHECK(device_slots BETWEEN 0 AND 16),
    device_id TEXT CHECK(
        device_id IS NULL
        OR (length(device_id) BETWEEN 1 AND 64 AND device_id NOT GLOB '*[^A-Za-z0-9_.:-]*')
    ),
    admitted_ms INTEGER NOT NULL CHECK(admitted_ms >= 0),
    released_ms INTEGER CHECK(released_ms IS NULL OR released_ms >= admitted_ms),
    release_reason TEXT CHECK(
        release_reason IS NULL
        OR (length(release_reason) BETWEEN 1 AND 128 AND release_reason NOT GLOB '*[^A-Za-z0-9_.:-]*')
    ),
    CHECK (
        (state = 'released' AND released_ms IS NOT NULL AND release_reason IS NOT NULL)
        OR (state IN ('active', 'recovery_held') AND released_ms IS NULL AND release_reason IS NULL)
    ),
    CHECK (
        (device_id IS NULL AND device_slots = 0)
        OR (device_id IS NOT NULL AND device_slots >= 1)
    )
) STRICT;

CREATE UNIQUE INDEX resource_claims_active_owner
    ON resource_claims(workload_class, owner_id)
    WHERE state IN ('active', 'recovery_held');

CREATE UNIQUE INDEX resource_claims_active_device
    ON resource_claims(device_id)
    WHERE device_id IS NOT NULL AND state IN ('active', 'recovery_held');

CREATE INDEX resource_claims_state
    ON resource_claims(state, workload_class);

CREATE TRIGGER resource_claims_no_delete
BEFORE DELETE ON resource_claims
BEGIN
    SELECT RAISE(ABORT, 'resource claims are retained');
END;

CREATE TRIGGER resource_claims_terminal_immutable
BEFORE UPDATE ON resource_claims
WHEN OLD.state = 'released'
BEGIN
    SELECT RAISE(ABORT, 'released resource claims are immutable');
END;

CREATE TRIGGER resource_claims_identity_immutable
BEFORE UPDATE ON resource_claims
WHEN NEW.claim_id != OLD.claim_id
    OR NEW.workload_class != OLD.workload_class
    OR NEW.owner_id != OLD.owner_id
    OR NEW.generation != OLD.generation
    OR NEW.memory_bytes != OLD.memory_bytes
    OR NEW.cpu_milli != OLD.cpu_milli
    OR NEW.worker_slots != OLD.worker_slots
    OR NEW.device_slots != OLD.device_slots
    OR coalesce(NEW.device_id, '') != coalesce(OLD.device_id, '')
    OR NEW.admitted_ms != OLD.admitted_ms
BEGIN
    SELECT RAISE(ABORT, 'resource claim identity is immutable');
END;

CREATE TRIGGER resource_claims_valid_transition
BEFORE UPDATE ON resource_claims
WHEN NOT (
    (OLD.state = 'active' AND NEW.state IN ('recovery_held', 'released'))
    OR (OLD.state = 'recovery_held' AND NEW.state = 'released')
)
BEGIN
    SELECT RAISE(ABORT, 'invalid resource claim transition');
END;

-- Backfill any pre-existing active or recovery-held work from pre-v56 catalogs.
INSERT INTO resource_claims(
    claim_id, workload_class, owner_id, generation, state,
    memory_bytes, cpu_milli, worker_slots, device_slots, device_id,
    admitted_ms, released_ms, release_reason
)
SELECT
    'capture:' || id || ':g' || generation,
    'capture', id, generation, 'active',
    805306368, 750, 1, 0, NULL,
    max(0, updated_ms), NULL, NULL
FROM capture_jobs
WHERE state IN ('starting', 'running', 'retrying', 'stopping');

INSERT INTO resource_claims(
    claim_id, workload_class, owner_id, generation, state,
    memory_bytes, cpu_milli, worker_slots, device_slots, device_id,
    admitted_ms, released_ms, release_reason
)
SELECT
    'listen:' || id || ':g1',
    'listen', id, 1, 'active',
    268435456, 250, 1, 0, NULL,
    max(0, started_ms), NULL, NULL
FROM listen_sessions
WHERE state = 'running';

INSERT INTO resource_claims(
    claim_id, workload_class, owner_id, generation, state,
    memory_bytes, cpu_milli, worker_slots, device_slots, device_id,
    admitted_ms, released_ms, release_reason
)
SELECT
    'retained_reader:' || id || ':g' || generation,
    'retained_reader', id, generation,
    CASE WHEN state = 'recovery_held' THEN 'recovery_held' ELSE 'active' END,
    134217728, 250, 1, 0, NULL,
    max(0, admitted_ms), NULL, NULL
FROM retained_readers
WHERE state IN ('running', 'cancelling', 'recovery_held');

INSERT INTO resource_claims(
    claim_id, workload_class, owner_id, generation, state,
    memory_bytes, cpu_milli, worker_slots, device_slots, device_id,
    admitted_ms, released_ms, release_reason
)
SELECT
    'verification:' || id || ':g' || generation,
    'verification', id, generation, 'active',
    134217728, 500, 1, 0, NULL,
    max(0, coalesce(started_ms, created_ms)), NULL, NULL
FROM analysis_jobs
WHERE kind = 'verify' AND state IN ('running', 'cancelling');

INSERT INTO resource_claims(
    claim_id, workload_class, owner_id, generation, state,
    memory_bytes, cpu_milli, worker_slots, device_slots, device_id,
    admitted_ms, released_ms, release_reason
)
SELECT
    'recognition:' || j.id || ':g' || j.generation,
    'recognition', j.id, j.generation, 'active',
    coalesce(p.memory_bytes, 1073741824),
    coalesce(p.threads, 1) * 1000,
    1, 0, NULL,
    max(0, coalesce(j.started_ms, j.created_ms)), NULL, NULL
FROM analysis_jobs j
LEFT JOIN recognition_profiles p ON p.id = j.profile
WHERE j.kind = 'local_asr' AND j.state IN ('running', 'cancelling');

INSERT INTO resource_claims(
    claim_id, workload_class, owner_id, generation, state,
    memory_bytes, cpu_milli, worker_slots, device_slots, device_id,
    admitted_ms, released_ms, release_reason
)
SELECT
    'translation:' || j.id || ':g' || j.generation,
    'translation', j.id, j.generation, 'active',
    coalesce(p.memory_bytes, 1073741824),
    coalesce(p.threads, 1) * 1000,
    1, 0, NULL,
    max(0, coalesce(j.started_ms, j.created_ms)), NULL, NULL
FROM translation_jobs j
LEFT JOIN translation_profiles p ON p.id = j.profile
WHERE j.state IN ('running', 'cancelling');

PRAGMA user_version = 56;

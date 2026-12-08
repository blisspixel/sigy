-- Wave 8 (EX-03 + EX-04):
-- 1. Indexed numeric WGS84 coordinates on directory_stations for bounded radius prefiltering.
-- 2. Finite page cap (1..=4) on directory_refresh_policies.
-- 3. Immutable-history local stream validations and candidate endpoint repairs.

ALTER TABLE directory_stations ADD COLUMN latitude REAL
    CHECK(latitude IS NULL OR (latitude >= -90.0 AND latitude <= 90.0));
ALTER TABLE directory_stations ADD COLUMN longitude REAL
    CHECK(longitude IS NULL OR (longitude >= -180.0 AND longitude <= 180.0));
CREATE INDEX directory_station_coords
    ON directory_stations(latitude, longitude)
    WHERE latitude IS NOT NULL AND longitude IS NOT NULL;

ALTER TABLE directory_refresh_policies ADD COLUMN max_pages INTEGER NOT NULL DEFAULT 1
    CHECK(max_pages BETWEEN 1 AND 4);

CREATE TABLE source_validations (
    id TEXT PRIMARY KEY NOT NULL CHECK(
        length(id) BETWEEN 1 AND 64 AND id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    source_revision TEXT NOT NULL REFERENCES source_revisions(id),
    state TEXT NOT NULL CHECK(state IN ('running', 'completed', 'failed', 'interrupted')),
    started_ms INTEGER NOT NULL CHECK(started_ms >= 0),
    completed_ms INTEGER CHECK(completed_ms IS NULL OR completed_ms >= started_ms),
    max_bytes INTEGER NOT NULL CHECK(max_bytes BETWEEN 4096 AND 1048576),
    max_ms INTEGER NOT NULL CHECK(max_ms BETWEEN 1000 AND 15000),
    decode_check INTEGER NOT NULL CHECK(decode_check IN (0, 1)),
    final_origin TEXT CHECK(final_origin IS NULL OR length(final_origin) BETWEEN 1 AND 2048),
    http_route_json TEXT NOT NULL DEFAULT '[]' CHECK(length(http_route_json) <= 16384),
    declared_content_type TEXT CHECK(
        declared_content_type IS NULL OR length(declared_content_type) <= 256
    ),
    bytes_received INTEGER NOT NULL DEFAULT 0 CHECK(bytes_received >= 0),
    decoded_microseconds INTEGER CHECK(
        decoded_microseconds IS NULL OR decoded_microseconds >= 0
    ),
    format TEXT CHECK(format IS NULL OR length(format) BETWEEN 1 AND 32),
    failure TEXT CHECK(failure IS NULL OR length(failure) BETWEEN 1 AND 512),
    CHECK(
        (state = 'running' AND completed_ms IS NULL AND failure IS NULL)
        OR (state = 'completed' AND completed_ms IS NOT NULL AND failure IS NULL)
        OR (state IN ('failed', 'interrupted') AND failure IS NOT NULL)
    )
) STRICT;

CREATE UNIQUE INDEX one_source_validation
    ON source_validations(1)
    WHERE state = 'running';

CREATE INDEX source_validations_by_revision
    ON source_validations(source_revision, started_ms DESC, id DESC);

CREATE TRIGGER source_validation_identity_immutable
BEFORE UPDATE OF id, source_revision, started_ms, max_bytes, max_ms, decode_check
ON source_validations
BEGIN
    SELECT RAISE(ABORT, 'source validation identity is immutable');
END;

CREATE TRIGGER source_validation_terminal_immutable
BEFORE UPDATE ON source_validations
WHEN OLD.state != 'running'
BEGIN
    SELECT RAISE(ABORT, 'completed source validation is immutable');
END;

CREATE TRIGGER source_validation_no_delete
BEFORE DELETE ON source_validations
BEGIN
    SELECT RAISE(ABORT, 'source validations are retained');
END;

CREATE TABLE source_repairs (
    id TEXT PRIMARY KEY NOT NULL CHECK(
        length(id) BETWEEN 1 AND 64 AND id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    parent_revision TEXT NOT NULL REFERENCES source_revisions(id),
    station_id TEXT CHECK(station_id IS NULL OR length(station_id) = 36),
    candidate_endpoint TEXT NOT NULL CHECK(length(candidate_endpoint) BETWEEN 1 AND 2048),
    candidate_origin TEXT NOT NULL CHECK(length(candidate_origin) BETWEEN 1 AND 2048),
    candidate_source_kind TEXT NOT NULL CHECK(
        candidate_source_kind IN ('directory_refresh', 'validation_redirect', 'explicit')
    ),
    validation_id TEXT REFERENCES source_validations(id),
    state TEXT NOT NULL CHECK(state IN ('proposed', 'accepted', 'rejected')),
    child_revision TEXT UNIQUE REFERENCES source_revisions(id),
    proposed_ms INTEGER NOT NULL CHECK(proposed_ms >= 0),
    decided_ms INTEGER CHECK(decided_ms IS NULL OR decided_ms >= proposed_ms),
    failure TEXT CHECK(failure IS NULL OR length(failure) BETWEEN 1 AND 512),
    CHECK(
        (state = 'proposed' AND child_revision IS NULL AND decided_ms IS NULL AND failure IS NULL)
        OR (state = 'accepted' AND child_revision IS NOT NULL AND decided_ms IS NOT NULL AND failure IS NULL)
        OR (state = 'rejected' AND child_revision IS NULL AND decided_ms IS NOT NULL AND failure IS NOT NULL)
    )
) STRICT;

CREATE INDEX source_repairs_by_parent
    ON source_repairs(parent_revision, proposed_ms DESC, id DESC);

CREATE TRIGGER source_repair_identity_immutable
BEFORE UPDATE OF id, parent_revision, station_id, candidate_endpoint, candidate_origin, candidate_source_kind, validation_id, proposed_ms
ON source_repairs
BEGIN
    SELECT RAISE(ABORT, 'source repair identity is immutable');
END;

CREATE TRIGGER source_repair_terminal_immutable
BEFORE UPDATE ON source_repairs
WHEN OLD.state != 'proposed'
BEGIN
    SELECT RAISE(ABORT, 'decided source repair is immutable');
END;

CREATE TRIGGER source_repair_no_delete
BEFORE DELETE ON source_repairs
BEGIN
    SELECT RAISE(ABORT, 'source repairs are retained');
END;

PRAGMA user_version = 58;

-- Schema v66: Stage 11 offline Morse/Enigma/Learning Workbench and Stage 12 modern/PQC
-- demonstration cryptography storage with strict solution and secret-blob isolation.

CREATE TABLE workbench_guidance (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    country_code TEXT NOT NULL CHECK(length(country_code) = 2),
    region TEXT CHECK(region IS NULL OR length(region) <= 64),
    updated_ms INTEGER NOT NULL CHECK(updated_ms >= 0)
) STRICT;

INSERT OR IGNORE INTO workbench_guidance(id, country_code, region, updated_ms)
VALUES (1, 'US', NULL, 0);

CREATE TRIGGER workbench_guidance_retained
BEFORE DELETE ON workbench_guidance
BEGIN
    SELECT RAISE(ABORT, 'workbench guidance row is retained');
END;

CREATE TABLE workbench_challenges (
    id TEXT PRIMARY KEY NOT NULL CHECK(
        length(id) BETWEEN 1 AND 128 AND id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    variant TEXT NOT NULL CHECK(variant IN ('enigma_i', 'enigma_m3', 'enigma_m4')),
    ciphertext TEXT NOT NULL CHECK(length(ciphertext) BETWEEN 1 AND 512),
    domain_json TEXT NOT NULL CHECK(length(domain_json) <= 4096),
    released_cribs_json TEXT NOT NULL CHECK(length(released_cribs_json) <= 2048),
    created_ms INTEGER NOT NULL CHECK(created_ms >= 0)
) STRICT;

CREATE TRIGGER workbench_challenges_no_update
BEFORE UPDATE ON workbench_challenges
BEGIN
    SELECT RAISE(ABORT, 'workbench challenge is immutable');
END;

CREATE TRIGGER workbench_challenges_retained
BEFORE DELETE ON workbench_challenges
BEGIN
    SELECT RAISE(ABORT, 'workbench challenge is retained');
END;

CREATE TABLE workbench_challenge_solutions (
    challenge_id TEXT PRIMARY KEY NOT NULL REFERENCES workbench_challenges(id),
    normalized_plaintext TEXT NOT NULL CHECK(length(normalized_plaintext) BETWEEN 1 AND 512),
    secret_config_json TEXT NOT NULL CHECK(length(secret_config_json) <= 4096)
) STRICT;

CREATE TRIGGER workbench_challenge_solutions_no_update
BEFORE UPDATE ON workbench_challenge_solutions
BEGIN
    SELECT RAISE(ABORT, 'workbench challenge solution is immutable');
END;

CREATE TRIGGER workbench_challenge_solutions_retained
BEFORE DELETE ON workbench_challenge_solutions
BEGIN
    SELECT RAISE(ABORT, 'workbench challenge solution is retained');
END;

CREATE TABLE workbench_attempts (
    challenge_id TEXT NOT NULL REFERENCES workbench_challenges(id),
    attempt_id TEXT NOT NULL CHECK(
        length(attempt_id) BETWEEN 1 AND 128 AND attempt_id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    state TEXT NOT NULL CHECK(state = 'finished'),
    candidates_tested INTEGER NOT NULL CHECK(candidates_tested BETWEEN 1 AND 17576),
    budget_exhausted INTEGER NOT NULL CHECK(budget_exhausted IN (0, 1)),
    stopping_reason TEXT NOT NULL CHECK(length(stopping_reason) <= 512),
    heuristic_notice TEXT NOT NULL CHECK(length(heuristic_notice) <= 512),
    top_candidates_json TEXT NOT NULL CHECK(length(top_candidates_json) <= 16384),
    best_plaintext TEXT CHECK(best_plaintext IS NULL OR length(best_plaintext) <= 512),
    revealed_ms INTEGER CHECK(revealed_ms IS NULL OR revealed_ms >= 0),
    created_ms INTEGER NOT NULL CHECK(created_ms >= 0),
    PRIMARY KEY (challenge_id, attempt_id)
) STRICT;

CREATE TRIGGER workbench_attempts_no_mutate_results
BEFORE UPDATE ON workbench_attempts
BEGIN
    SELECT CASE
        WHEN OLD.state != NEW.state
          OR OLD.candidates_tested != NEW.candidates_tested
          OR OLD.budget_exhausted != NEW.budget_exhausted
          OR OLD.top_candidates_json != NEW.top_candidates_json
          OR (OLD.revealed_ms IS NOT NULL AND OLD.revealed_ms != NEW.revealed_ms)
        THEN RAISE(ABORT, 'workbench attempt results are immutable')
    END;
END;

CREATE TRIGGER workbench_attempts_retained
BEFORE DELETE ON workbench_attempts
BEGIN
    SELECT RAISE(ABORT, 'workbench attempt is retained');
END;

CREATE TABLE crypto_demo_keys (
    id TEXT PRIMARY KEY NOT NULL CHECK(
        length(id) BETWEEN 1 AND 128 AND id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    algorithm TEXT NOT NULL CHECK(length(algorithm) BETWEEN 3 AND 64),
    scope TEXT NOT NULL CHECK(scope = 'demonstration'),
    public_key_hex TEXT NOT NULL CHECK(length(public_key_hex) BETWEEN 1 AND 16384),
    public_fingerprint_sha256 TEXT NOT NULL CHECK(
        length(public_fingerprint_sha256) = 64
        AND public_fingerprint_sha256 NOT GLOB '*[^0-9a-f]*'
    ),
    secret_blob BLOB NOT NULL CHECK(length(secret_blob) BETWEEN 1 AND 16384),
    created_ms INTEGER NOT NULL CHECK(created_ms >= 0)
) STRICT;

CREATE TRIGGER crypto_demo_keys_no_update
BEFORE UPDATE ON crypto_demo_keys
BEGIN
    SELECT RAISE(ABORT, 'crypto demonstration key is immutable');
END;

CREATE TRIGGER crypto_demo_keys_retained
BEFORE DELETE ON crypto_demo_keys
BEGIN
    SELECT RAISE(ABORT, 'crypto demonstration key is retained');
END;

CREATE TABLE crypto_nonce_log (
    key_id TEXT NOT NULL REFERENCES crypto_demo_keys(id),
    nonce_hex TEXT NOT NULL CHECK(
        length(nonce_hex) = 24 AND nonce_hex NOT GLOB '*[^0-9a-f]*'
    ),
    PRIMARY KEY (key_id, nonce_hex)
) STRICT;

CREATE TRIGGER crypto_nonce_log_no_update
BEFORE UPDATE ON crypto_nonce_log
BEGIN
    SELECT RAISE(ABORT, 'crypto nonce log is immutable');
END;

CREATE TRIGGER crypto_nonce_log_retained
BEFORE DELETE ON crypto_nonce_log
BEGIN
    SELECT RAISE(ABORT, 'crypto nonce log is retained');
END;

CREATE TABLE crypto_envelopes (
    id TEXT PRIMARY KEY NOT NULL CHECK(
        length(id) BETWEEN 1 AND 128 AND id NOT GLOB '*[^A-Za-z0-9_.:-]*'
    ),
    profile_id TEXT NOT NULL CHECK(length(profile_id) BETWEEN 3 AND 64),
    key_id TEXT NOT NULL REFERENCES crypto_demo_keys(id),
    aad_hex TEXT NOT NULL CHECK(length(aad_hex) <= 32768),
    nonce_hex TEXT NOT NULL CHECK(
        length(nonce_hex) = 24 AND nonce_hex NOT GLOB '*[^0-9a-f]*'
    ),
    kem_ciphertext_hex TEXT CHECK(
        kem_ciphertext_hex IS NULL OR length(kem_ciphertext_hex) <= 8192
    ),
    ephemeral_pk_hex TEXT CHECK(
        ephemeral_pk_hex IS NULL OR length(ephemeral_pk_hex) <= 4096
    ),
    ciphertext_hex TEXT NOT NULL CHECK(length(ciphertext_hex) BETWEEN 32 AND 4194368),
    verification_status TEXT NOT NULL CHECK(length(verification_status) BETWEEN 1 AND 128),
    created_ms INTEGER NOT NULL CHECK(created_ms >= 0)
) STRICT;

CREATE TRIGGER crypto_envelopes_no_update
BEFORE UPDATE ON crypto_envelopes
BEGIN
    SELECT RAISE(ABORT, 'crypto envelope is immutable');
END;

CREATE TRIGGER crypto_envelopes_retained
BEFORE DELETE ON crypto_envelopes
BEGIN
    SELECT RAISE(ABORT, 'crypto envelope is retained');
END;

PRAGMA user_version = 66;

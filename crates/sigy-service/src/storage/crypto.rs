//! Schema v66 migration, audit, and storage for Stage 12 modern/PQC demonstration keys,
//! fail-closed AEAD nonce uniqueness logs, and immutable sealed envelopes.

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use super::{Store, validate_key};
use crate::{
    Error, Result,
    crypto::{
        CryptoEnvelopeView, CryptoErrorKind, CryptoFailure, CryptoKeyView, CryptoOpenResult,
        CryptoOperationKind, CryptoSignResult, CryptoVerifyResult, KeyScope, MAX_CRYPTO_AAD_BYTES,
        MAX_CRYPTO_PAYLOAD_BYTES, SecretKeyBytes,
        aead::{aead_open, aead_seal, generate_aead_key, generate_nonce, requires_unique_nonce},
        decode_hex, encode_hex,
        kem::{HybridSealedEnvelope, generate_kem_keypair, hybrid_kem_open, hybrid_kem_seal},
        require_operational_profile,
        sign::{generate_signing_keypair, sign_message, verify_signature},
    },
    recognition::sha256_hex,
};

const MAX_KEYS_LIST: u32 = 128;

/// Input specification for sealing an offline AEAD envelope against a stored demonstration key.
#[derive(Debug, Clone)]
pub struct SealAeadSpec<'a> {
    pub envelope_id: &'a str,
    pub key_id: &'a str,
    pub nonce_hex: Option<&'a str>,
    pub aad: &'a [u8],
    pub plaintext: &'a [u8],
    pub now_ms: i64,
}

/// Apply schema v66 migration (`workbench_*` and `crypto_*`).
///
/// # Errors
/// Fails closed if SQL execution or foreign-key checks fail.
pub(super) fn migrate_066(transaction: &Transaction<'_>) -> Result<()> {
    transaction.execute_batch(include_str!("066-workbench-and-crypto.sql"))?;
    let violations: i64 =
        transaction.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })?;
    if violations != 0 {
        return Err(Error::CatalogIntegrity);
    }
    Ok(())
}

/// Idempotent v66 -> v65 downgrade for migration/rollback tests.
#[cfg(test)]
pub(crate) fn revert_066_for_tests(connection: &Connection) -> Result<()> {
    super::news_items::revert_067_for_tests(connection)?;
    let tables = [
        "workbench_guidance",
        "workbench_challenges",
        "workbench_challenge_solutions",
        "workbench_attempts",
        "crypto_demo_keys",
        "crypto_nonce_log",
        "crypto_envelopes",
    ];
    let mut exists = false;
    for table in tables {
        let found: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
            [table],
            |row| row.get(0),
        )?;
        if found {
            exists = true;
            break;
        }
    }
    if !exists {
        return Ok(());
    }
    connection.execute_batch(
        "DROP TRIGGER IF EXISTS crypto_envelopes_retained;
         DROP TRIGGER IF EXISTS crypto_envelopes_no_update;
         DROP TABLE IF EXISTS crypto_envelopes;
         DROP TRIGGER IF EXISTS crypto_nonce_log_retained;
         DROP TRIGGER IF EXISTS crypto_nonce_log_no_update;
         DROP TABLE IF EXISTS crypto_nonce_log;
         DROP TRIGGER IF EXISTS crypto_demo_keys_retained;
         DROP TRIGGER IF EXISTS crypto_demo_keys_no_update;
         DROP TABLE IF EXISTS crypto_demo_keys;
         DROP TRIGGER IF EXISTS workbench_attempts_retained;
         DROP TRIGGER IF EXISTS workbench_attempts_no_mutate_results;
         DROP TABLE IF EXISTS workbench_attempts;
         DROP TRIGGER IF EXISTS workbench_challenge_solutions_retained;
         DROP TRIGGER IF EXISTS workbench_challenge_solutions_no_update;
         DROP TABLE IF EXISTS workbench_challenge_solutions;
         DROP TRIGGER IF EXISTS workbench_challenges_retained;
         DROP TRIGGER IF EXISTS workbench_challenges_no_update;
         DROP TABLE IF EXISTS workbench_challenges;
         DROP TRIGGER IF EXISTS workbench_guidance_retained;
         DROP TABLE IF EXISTS workbench_guidance;
         PRAGMA user_version = 65;",
    )?;
    Ok(())
}

struct StoredKeyRecord {
    view: CryptoKeyView,
    secret: SecretKeyBytes,
}

fn load_key_with_secret(conn: &Connection, key_id: &str) -> Result<Option<StoredKeyRecord>> {
    validate_key(key_id, "crypto key id")?;
    conn.query_row(
        "SELECT id, algorithm, scope, public_key_hex, public_fingerprint_sha256,
                secret_blob, created_ms
         FROM crypto_demo_keys WHERE id = ?1",
        [key_id],
        |row| {
            let scope_raw: String = row.get(2)?;
            let secret_vec: Vec<u8> = row.get(5)?;
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                scope_raw,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                secret_vec,
                row.get::<_, i64>(6)?,
            ))
        },
    )
    .optional()?
    .map(
        |(id, algorithm, scope_raw, pub_hex, fp, secret_vec, created_ms)| {
            if scope_raw != "demonstration" {
                return Err(Error::CatalogIntegrity);
            }
            Ok(StoredKeyRecord {
                view: CryptoKeyView {
                    id,
                    algorithm,
                    scope: KeyScope::Demonstration,
                    public_key_hex: pub_hex,
                    public_fingerprint_sha256: fp,
                    created_ms,
                },
                secret: SecretKeyBytes::from_vec(secret_vec),
            })
        },
    )
    .transpose()
}

fn load_envelope_row(conn: &Connection, id: &str) -> Result<Option<CryptoEnvelopeView>> {
    validate_key(id, "crypto envelope id")?;
    conn.query_row(
        "SELECT id, profile_id, key_id, aad_hex, nonce_hex, kem_ciphertext_hex,
                ephemeral_pk_hex, ciphertext_hex, verification_status, created_ms
         FROM crypto_envelopes WHERE id = ?1",
        [id],
        |row| {
            Ok(CryptoEnvelopeView {
                id: row.get(0)?,
                profile_id: row.get(1)?,
                key_id: row.get(2)?,
                aad_hex: row.get(3)?,
                nonce_hex: row.get(4)?,
                kem_ciphertext_hex: row.get(5)?,
                ephemeral_pk_hex: row.get(6)?,
                ciphertext_hex: row.get(7)?,
                verification_status: row.get(8)?,
                created_ms: row.get(9)?,
            })
        },
    )
    .optional()
    .map_err(Error::from)
}

fn resolve_nonce(explicit_hex: Option<&str>) -> Result<([u8; 12], String)> {
    let arr: [u8; 12] = if let Some(raw) = explicit_hex {
        decode_hex(raw)?
            .try_into()
            .map_err(|_| Error::InvalidInput("AEAD nonce must be 12 bytes"))?
    } else {
        generate_nonce().map_err(CryptoFailure::into_service_error)?
    };
    Ok((arr, encode_hex(&arr)))
}

fn generate_material_for_profile(profile_id: &str) -> Result<(String, String, Vec<u8>)> {
    let profile =
        require_operational_profile(profile_id).map_err(CryptoFailure::into_service_error)?;
    match profile.kind {
        CryptoOperationKind::Aead => {
            let sym = generate_aead_key().map_err(CryptoFailure::into_service_error)?;
            let pub_placeholder = sha256_hex(&sym);
            let fp = sha256_hex(pub_placeholder.as_bytes());
            Ok((pub_placeholder, fp, sym.to_vec()))
        }
        CryptoOperationKind::Kem | CryptoOperationKind::HybridKemAead => {
            let (pub_bytes, secret, fp) =
                generate_kem_keypair(&profile.id).map_err(CryptoFailure::into_service_error)?;
            Ok((encode_hex(&pub_bytes), fp, secret.as_slice().to_vec()))
        }
        CryptoOperationKind::Signature => {
            let (pub_bytes, secret, fp) =
                generate_signing_keypair(&profile.id).map_err(CryptoFailure::into_service_error)?;
            Ok((encode_hex(&pub_bytes), fp, secret.as_slice().to_vec()))
        }
        CryptoOperationKind::ResearchTracker => Err(CryptoFailure::new(
            CryptoErrorKind::UnsupportedProfile,
            "research tracker refuses keygen",
        )
        .into_service_error()),
    }
}

fn record_nonce_or_refuse(
    tx: &Transaction<'_>,
    algorithm: &str,
    key_id: &str,
    nonce_hex: &str,
) -> Result<()> {
    if requires_unique_nonce(algorithm) {
        let already_used: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM crypto_nonce_log WHERE key_id = ?1 AND nonce_hex = ?2)",
            params![key_id, nonce_hex],
            |row| row.get(0),
        )?;
        if already_used {
            return Err(CryptoFailure::new(
                CryptoErrorKind::NonceReuseRefused,
                "nonce already recorded for non-SIV AEAD key",
            )
            .into_service_error());
        }
    }
    tx.execute(
        "INSERT OR IGNORE INTO crypto_nonce_log(key_id, nonce_hex) VALUES (?1, ?2)",
        params![key_id, nonce_hex],
    )?;
    Ok(())
}

impl Store {
    /// Audit Stage 11 and Stage 12 schema v66 invariants at `Store::open`.
    ///
    /// # Errors
    /// Fails closed if guidance singleton is missing or non-demonstration key scope is present.
    pub(crate) fn audit_v66_extensions(&self) -> Result<()> {
        let bad_scope: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM crypto_demo_keys WHERE scope != 'demonstration')",
            [],
            |row| row.get(0),
        )?;
        let guidance_present: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM workbench_guidance WHERE id = 1)",
            [],
            |row| row.get(0),
        )?;
        if bad_scope || !guidance_present {
            return Err(Error::CatalogIntegrity);
        }
        Ok(())
    }

    /// Generate and store one demonstration keypair/symmetric key; never returns secret bytes.
    ///
    /// # Errors
    /// Fails closed on research-tracker/unknown profiles or algorithm mismatch for existing ID.
    pub fn generate_demo_key(
        &mut self,
        key_id: &str,
        algorithm: &str,
        now_ms: i64,
    ) -> Result<CryptoKeyView> {
        validate_key(key_id, "crypto key id")?;
        if now_ms < 0 {
            return Err(Error::InvalidInput("crypto clock"));
        }
        let profile =
            require_operational_profile(algorithm).map_err(CryptoFailure::into_service_error)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(existing) = load_key_with_secret(&tx, key_id)? {
            return if existing.view.algorithm == profile.id {
                tx.commit()?;
                Ok(existing.view)
            } else {
                Err(Error::IdempotencyConflict)
            };
        }

        let (pub_hex, fp, secret_vec) = generate_material_for_profile(&profile.id)?;
        tx.execute(
            "INSERT INTO crypto_demo_keys(
                id, algorithm, scope, public_key_hex, public_fingerprint_sha256,
                secret_blob, created_ms
             ) VALUES (?1, ?2, 'demonstration', ?3, ?4, ?5, ?6)",
            params![key_id, profile.id, pub_hex, fp, secret_vec, now_ms],
        )?;
        tx.commit()?;
        Ok(CryptoKeyView {
            id: key_id.to_owned(),
            algorithm: profile.id,
            scope: KeyScope::Demonstration,
            public_key_hex: pub_hex,
            public_fingerprint_sha256: fp,
            created_ms: now_ms,
        })
    }

    /// List public metadata of stored demonstration keys without exposing `secret_blob`.
    ///
    /// # Errors
    /// Fails closed on catalog read errors or invalid scope values.
    pub fn list_demo_keys(&self, limit: u32) -> Result<Vec<CryptoKeyView>> {
        let cap = limit.clamp(1, MAX_KEYS_LIST);
        let mut stmt = self.connection.prepare(
            "SELECT id, algorithm, scope, public_key_hex, public_fingerprint_sha256, created_ms
             FROM crypto_demo_keys
             ORDER BY created_ms DESC, id ASC
             LIMIT ?1",
        )?;
        let rows = stmt
            .query_map([cap], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(id, alg, scope, pub_hex, fp, created_ms)| {
                if scope != "demonstration" {
                    return Err(Error::CatalogIntegrity);
                }
                Ok(CryptoKeyView {
                    id,
                    algorithm: alg,
                    scope: KeyScope::Demonstration,
                    public_key_hex: pub_hex,
                    public_fingerprint_sha256: fp,
                    created_ms,
                })
            })
            .collect()
    }

    /// Seal an AEAD envelope against a stored symmetric key, enforcing nonce uniqueness for
    /// non-SIV algorithms across restarts.
    ///
    /// # Errors
    /// Fails closed on missing/incompatible key, reused non-SIV nonce, or oversized inputs.
    pub fn seal_aead_envelope(&mut self, spec: &SealAeadSpec<'_>) -> Result<CryptoEnvelopeView> {
        validate_key(spec.envelope_id, "crypto envelope id")?;
        validate_key(spec.key_id, "crypto key id")?;
        if spec.now_ms < 0
            || spec.aad.len() > MAX_CRYPTO_AAD_BYTES
            || spec.plaintext.len() > MAX_CRYPTO_PAYLOAD_BYTES
        {
            return Err(Error::InvalidInput("crypto envelope bounds"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let key = load_key_with_secret(&tx, spec.key_id)?.ok_or(Error::NotFound)?;
        let profile = require_operational_profile(&key.view.algorithm)
            .map_err(CryptoFailure::into_service_error)?;
        if profile.kind != CryptoOperationKind::Aead {
            return Err(Error::InvalidInput(
                "selected key is not an AEAD symmetric key",
            ));
        }

        let aad_hex = encode_hex(spec.aad);
        if let Some(existing) = load_envelope_row(&tx, spec.envelope_id)? {
            return replay_aead_envelope(tx, &existing, spec, &key, &profile.id, &aad_hex);
        }

        let (nonce, nonce_hex) = resolve_nonce(spec.nonce_hex)?;
        record_nonce_or_refuse(&tx, &profile.id, spec.key_id, &nonce_hex)?;
        let ciphertext = aead_seal(
            &profile.id,
            key.secret.as_slice(),
            &nonce,
            spec.aad,
            spec.plaintext,
        )
        .map_err(CryptoFailure::into_service_error)?;
        let view = CryptoEnvelopeView {
            id: spec.envelope_id.to_owned(),
            profile_id: profile.id,
            key_id: spec.key_id.to_owned(),
            aad_hex,
            nonce_hex,
            kem_ciphertext_hex: None,
            ephemeral_pk_hex: None,
            ciphertext_hex: encode_hex(&ciphertext),
            verification_status: "sealed_authenticated".to_owned(),
            created_ms: spec.now_ms,
        };
        insert_envelope(&tx, &view)?;
        tx.commit()?;
        Ok(view)
    }

    /// Seal a hybrid `X25519 + ML-KEM-768` + `AES-256-GCM-SIV` envelope against a recipient key.
    ///
    /// # Errors
    /// Fails closed on missing/non-hybrid key, replay conflicts, or sealing failures.
    pub fn seal_hybrid_envelope(
        &mut self,
        envelope_id: &str,
        key_id: &str,
        aad: &[u8],
        plaintext: &[u8],
        now_ms: i64,
    ) -> Result<CryptoEnvelopeView> {
        validate_key(envelope_id, "crypto envelope id")?;
        validate_key(key_id, "crypto key id")?;
        if now_ms < 0
            || aad.len() > MAX_CRYPTO_AAD_BYTES
            || plaintext.len() > MAX_CRYPTO_PAYLOAD_BYTES
        {
            return Err(Error::InvalidInput("hybrid envelope bounds"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let key = load_key_with_secret(&tx, key_id)?.ok_or(Error::NotFound)?;
        let profile = require_operational_profile(&key.view.algorithm)
            .map_err(CryptoFailure::into_service_error)?;
        if profile.kind != CryptoOperationKind::HybridKemAead {
            return Err(Error::InvalidInput(
                "selected key is not a hybrid KEM profile",
            ));
        }

        let aad_hex = encode_hex(aad);
        if let Some(existing) = load_envelope_row(&tx, envelope_id)? {
            return replay_hybrid_envelope(
                tx,
                &existing,
                &key,
                &profile.id,
                &aad_hex,
                aad,
                plaintext,
            );
        }

        let sealed = hybrid_kem_seal(&key.view.public_key_hex, aad, plaintext)
            .map_err(CryptoFailure::into_service_error)?;
        let view = CryptoEnvelopeView {
            id: envelope_id.to_owned(),
            profile_id: sealed.profile_id,
            key_id: key_id.to_owned(),
            aad_hex,
            nonce_hex: encode_hex(&sealed.nonce),
            kem_ciphertext_hex: Some(encode_hex(&sealed.kem_ciphertext)),
            ephemeral_pk_hex: Some(encode_hex(&sealed.ephemeral_pk)),
            ciphertext_hex: encode_hex(&sealed.aead_ciphertext),
            verification_status: "sealed_pq_hybrid".to_owned(),
            created_ms: now_ms,
        };
        insert_envelope(&tx, &view)?;
        tx.commit()?;
        Ok(view)
    }

    /// Atomically verify and open a stored AEAD or hybrid PQ KEM envelope.
    ///
    /// # Errors
    /// Fails closed on missing envelope/key, AAD mismatch, or tampered ciphertext/tag/KEM CT.
    pub fn open_crypto_envelope(
        &self,
        envelope_id: &str,
        aad_override: Option<&[u8]>,
    ) -> Result<CryptoOpenResult> {
        let env = load_envelope_row(&self.connection, envelope_id)?.ok_or(Error::NotFound)?;
        let key = load_key_with_secret(&self.connection, &env.key_id)?.ok_or(Error::NotFound)?;
        let aad = match aad_override {
            Some(bytes) => bytes.to_vec(),
            None => decode_hex(&env.aad_hex)?,
        };
        let nonce_vec = decode_hex(&env.nonce_hex)?;
        let nonce: [u8; 12] = nonce_vec.try_into().map_err(|_| Error::CatalogIntegrity)?;
        let ct = decode_hex(&env.ciphertext_hex)?;

        let pt = match (
            env.kem_ciphertext_hex.as_deref(),
            env.ephemeral_pk_hex.as_deref(),
        ) {
            (Some(kem_ct_hex), Some(eph_hex)) => {
                let hybrid = HybridSealedEnvelope {
                    profile_id: env.profile_id.clone(),
                    nonce,
                    ephemeral_pk: decode_hex(eph_hex)?,
                    kem_ciphertext: decode_hex(kem_ct_hex)?,
                    aead_ciphertext: ct,
                };
                hybrid_kem_open(&key.view.public_key_hex, &key.secret, &aad, &hybrid)
                    .map_err(CryptoFailure::into_service_error)?
            }
            (None, None) => aead_open(&env.profile_id, key.secret.as_slice(), &nonce, &aad, &ct)
                .map_err(CryptoFailure::into_service_error)?,
            _ => return Err(Error::CatalogIntegrity),
        };

        Ok(CryptoOpenResult {
            envelope_id: env.id,
            profile_id: env.profile_id,
            key_id: env.key_id,
            verification_status: "verified_authentic".to_owned(),
            plaintext_utf8: String::from_utf8(pt.clone()).ok(),
            plaintext_hex: encode_hex(&pt),
        })
    }

    /// Sign a demonstration message using a stored demonstration signing key.
    ///
    /// # Errors
    /// Fails closed on missing key or invalid signature key profile.
    pub fn sign_demo_with_key(&self, key_id: &str, message: &[u8]) -> Result<CryptoSignResult> {
        let key = load_key_with_secret(&self.connection, key_id)?.ok_or(Error::NotFound)?;
        let sig = sign_message(&key.view.algorithm, &key.secret, message)
            .map_err(CryptoFailure::into_service_error)?;
        Ok(CryptoSignResult {
            key_id: key.view.id,
            algorithm: key.view.algorithm,
            public_fingerprint_sha256: key.view.public_fingerprint_sha256,
            signature_hex: encode_hex(&sig),
        })
    }

    /// Verify a demonstration signature using the stored public key (fails closed on tampering).
    ///
    /// # Errors
    /// Fails closed on missing key, malformed hex, or verification failure.
    pub fn verify_demo_with_key(
        &self,
        key_id: &str,
        message: &[u8],
        signature_hex: &str,
    ) -> Result<CryptoVerifyResult> {
        let key = load_key_with_secret(&self.connection, key_id)?.ok_or(Error::NotFound)?;
        let pub_bytes = decode_hex(&key.view.public_key_hex)?;
        let sig_bytes = decode_hex(signature_hex)?;
        verify_signature(&key.view.algorithm, &pub_bytes, message, &sig_bytes)
            .map_err(CryptoFailure::into_service_error)?;
        Ok(CryptoVerifyResult {
            key_id: key.view.id,
            algorithm: key.view.algorithm,
            public_fingerprint_sha256: key.view.public_fingerprint_sha256,
            valid: true,
            status: "signature_verified".to_owned(),
        })
    }
}

fn replay_aead_envelope(
    tx: Transaction<'_>,
    existing: &CryptoEnvelopeView,
    spec: &SealAeadSpec<'_>,
    key: &StoredKeyRecord,
    profile_id: &str,
    aad_hex: &str,
) -> Result<CryptoEnvelopeView> {
    if existing.key_id != spec.key_id
        || existing.profile_id != profile_id
        || existing.aad_hex != aad_hex
    {
        return Err(Error::IdempotencyConflict);
    }
    if let Some(req_nonce) = spec.nonce_hex
        && !req_nonce.trim().eq_ignore_ascii_case(&existing.nonce_hex)
    {
        return Err(Error::IdempotencyConflict);
    }
    let nonce_vec = decode_hex(&existing.nonce_hex)?;
    let nonce: [u8; 12] = nonce_vec.try_into().map_err(|_| Error::CatalogIntegrity)?;
    let ct = decode_hex(&existing.ciphertext_hex)?;
    let opened = aead_open(profile_id, key.secret.as_slice(), &nonce, spec.aad, &ct)
        .map_err(|_| Error::IdempotencyConflict)?;
    if opened != spec.plaintext {
        return Err(Error::IdempotencyConflict);
    }
    tx.commit()?;
    Ok(existing.clone())
}

fn replay_hybrid_envelope(
    tx: Transaction<'_>,
    existing: &CryptoEnvelopeView,
    key: &StoredKeyRecord,
    profile_id: &str,
    aad_hex: &str,
    aad: &[u8],
    plaintext: &[u8],
) -> Result<CryptoEnvelopeView> {
    if existing.key_id != key.view.id
        || existing.profile_id != profile_id
        || existing.aad_hex != aad_hex
    {
        return Err(Error::IdempotencyConflict);
    }
    let (Some(kem_ct_hex), Some(eph_hex)) = (
        existing.kem_ciphertext_hex.as_deref(),
        existing.ephemeral_pk_hex.as_deref(),
    ) else {
        return Err(Error::IdempotencyConflict);
    };
    let nonce_vec = decode_hex(&existing.nonce_hex)?;
    let nonce: [u8; 12] = nonce_vec.try_into().map_err(|_| Error::CatalogIntegrity)?;
    let hybrid = HybridSealedEnvelope {
        profile_id: existing.profile_id.clone(),
        nonce,
        ephemeral_pk: decode_hex(eph_hex)?,
        kem_ciphertext: decode_hex(kem_ct_hex)?,
        aead_ciphertext: decode_hex(&existing.ciphertext_hex)?,
    };
    let opened = hybrid_kem_open(&key.view.public_key_hex, &key.secret, aad, &hybrid)
        .map_err(|_| Error::IdempotencyConflict)?;
    if opened != plaintext {
        return Err(Error::IdempotencyConflict);
    }
    tx.commit()?;
    Ok(existing.clone())
}

fn insert_envelope(tx: &Transaction<'_>, view: &CryptoEnvelopeView) -> Result<()> {
    tx.execute(
        "INSERT INTO crypto_envelopes(
            id, profile_id, key_id, aad_hex, nonce_hex, kem_ciphertext_hex,
            ephemeral_pk_hex, ciphertext_hex, verification_status, created_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            view.id,
            view.profile_id,
            view.key_id,
            view.aad_hex,
            view.nonce_hex,
            view.kem_ciphertext_hex,
            view.ephemeral_pk_hex,
            view.ciphertext_hex,
            view.verification_status,
            view.created_ms,
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_enforces_nonce_uniqueness_hybrid_open_and_pq_signatures() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("catalog.sqlite");
        let mut store = Store::open(&db)?;
        let gcm = store.generate_demo_key("k-gcm", "aes-256-gcm", 10)?;
        assert_eq!(gcm.scope, KeyScope::Demonstration);
        let nonce_fixed = "000102030405060708090a0b";
        let env1 = store.seal_aead_envelope(&SealAeadSpec {
            envelope_id: "env-1",
            key_id: "k-gcm",
            nonce_hex: Some(nonce_fixed),
            aad: b"hdr",
            plaintext: b"msg1",
            now_ms: 11,
        })?;
        // Reopen catalog and verify nonce reuse STILL fails closed across restarts.
        drop(store);
        let mut store = Store::open(&db)?;
        // Reusing same nonce under different envelope ID fails closed for aes-256-gcm.
        assert!(
            store
                .seal_aead_envelope(&SealAeadSpec {
                    envelope_id: "env-2",
                    key_id: "k-gcm",
                    nonce_hex: Some(nonce_fixed),
                    aad: b"hdr",
                    plaintext: b"msg2",
                    now_ms: 12,
                })
                .is_err()
        );
        let opened = store.open_crypto_envelope(&env1.id, None)?;
        assert_eq!(opened.plaintext_utf8.as_deref(), Some("msg1"));
        assert!(
            store
                .open_crypto_envelope(&env1.id, Some(b"bad-aad"))
                .is_err()
        );

        let _ = store.generate_demo_key(
            "k-hyb",
            "x25519-ml-kem-768-hkdf-sha256-aes-256-gcm-siv",
            20,
        )?;
        let hyb_env = store.seal_hybrid_envelope("hyb-1", "k-hyb", b"meta", b"pq data", 21)?;
        let hyb_open = store.open_crypto_envelope(&hyb_env.id, None)?;
        assert_eq!(hyb_open.plaintext_utf8.as_deref(), Some("pq data"));

        let _ = store.generate_demo_key("k-mldsa", "ml-dsa-65", 30)?;
        let sig = store.sign_demo_with_key("k-mldsa", b"release-note")?;
        let ver = store.verify_demo_with_key("k-mldsa", b"release-note", &sig.signature_hex)?;
        assert!(ver.valid);
        assert!(
            store
                .verify_demo_with_key("k-mldsa", b"tampered", &sig.signature_hex)
                .is_err()
        );

        // Idempotent replay accepts matching plaintext/nonce and refuses conflicting payloads.
        let replayed = store.seal_aead_envelope(&SealAeadSpec {
            envelope_id: "env-1",
            key_id: "k-gcm",
            nonce_hex: Some(nonce_fixed),
            aad: b"hdr",
            plaintext: b"msg1",
            now_ms: 99,
        })?;
        assert_eq!(replayed.ciphertext_hex, env1.ciphertext_hex);
        assert!(matches!(
            store.seal_aead_envelope(&SealAeadSpec {
                envelope_id: "env-1",
                key_id: "k-gcm",
                nonce_hex: Some(nonce_fixed),
                aad: b"hdr",
                plaintext: b"different-msg",
                now_ms: 99,
            }),
            Err(Error::IdempotencyConflict)
        ));
        assert!(matches!(
            store.seal_aead_envelope(&SealAeadSpec {
                envelope_id: "env-1",
                key_id: "k-gcm",
                nonce_hex: Some("0f0e0d0c0b0a090807060504"),
                aad: b"hdr",
                plaintext: b"msg1",
                now_ms: 99,
            }),
            Err(Error::IdempotencyConflict)
        ));

        let hyb_replay = store.seal_hybrid_envelope("hyb-1", "k-hyb", b"meta", b"pq data", 99)?;
        assert_eq!(hyb_replay.ciphertext_hex, hyb_env.ciphertext_hex);
        assert!(matches!(
            store.seal_hybrid_envelope("hyb-1", "k-hyb", b"meta", b"different pq", 99),
            Err(Error::IdempotencyConflict)
        ));
        Ok(())
    }

    #[test]
    fn schema_v66_migration_and_rollback_cycle() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("catalog.sqlite");
        {
            let store = Store::open(&db)?;
            drop(store);
        }
        let raw = Connection::open(&db)?;
        revert_066_for_tests(&raw)?;
        let ver: u32 = raw.pragma_query_value(None, "user_version", |row| row.get(0))?;
        assert_eq!(ver, 65);
        drop(raw);

        let migrated = Store::open(&db)?;
        assert_eq!(migrated.get_workbench_guidance()?.country_code, "US");
        Ok(())
    }
}

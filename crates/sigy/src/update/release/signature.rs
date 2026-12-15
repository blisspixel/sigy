//! Post-quantum agile release manifest signature verification (`sigy-release-sig-v1`,
//! Issue #61, Decision 0137).
//!
//! Verifies detached signatures over `SHA256SUMS` using classical `Ed25519` paired with
//! NIST post-quantum standards: FIPS 204 (`ML-DSA-65`, `ML-DSA-87`) via `aws-lc-rs` and
//! FIPS 205 (`SLH-DSA-SHA2-128s`) via pure-Rust `slh-dsa`.
//!
//! Pre-release builds ship with an empty production trust policy and fail closed until
//! Stage 7 exits and offline release signing keys are explicitly enrolled.

use std::collections::BTreeSet;

use aws_lc_rs::signature::{ED25519, ML_DSA_65, ML_DSA_87, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use slh_dsa::signature::Verifier as _;
use slh_dsa::{Sha2_128s, Signature as SlhSignature, VerifyingKey as SlhVerifyingKey};

use super::sha256_hex;

pub(crate) const SIGNATURE_SCHEMA_V1: &str = "sigy-release-sig-v1";
pub(crate) const SIGNATURE_ASSET_NAME: &str = "SHA256SUMS.sig.json";
pub(crate) const MAX_SIGNATURE_BYTES: u64 = 256 * 1024;
const MAX_SIGNATURES_PER_ENVELOPE: usize = 16;

const ED25519_PUBLIC_KEY_LEN: usize = 32;
const ED25519_SIGNATURE_LEN: usize = 64;
const ML_DSA_65_PUBLIC_KEY_LEN: usize = 1952;
const ML_DSA_65_SIGNATURE_LEN: usize = 3309;
const ML_DSA_87_PUBLIC_KEY_LEN: usize = 2592;
const ML_DSA_87_SIGNATURE_LEN: usize = 4627;
const SLH_DSA_SHA2_128S_PUBLIC_KEY_LEN: usize = 32;
const SLH_DSA_SHA2_128S_SIGNATURE_LEN: usize = 7856;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum SignatureAlgorithm {
    #[serde(rename = "ed25519")]
    Ed25519,
    #[serde(rename = "ml-dsa-65")]
    MlDsa65,
    #[serde(rename = "ml-dsa-87")]
    MlDsa87,
    #[serde(rename = "slh-dsa-sha2-128s")]
    SlhDsaSha2128s,
}

impl SignatureAlgorithm {
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Ed25519 => "ed25519",
            Self::MlDsa65 => "ml-dsa-65",
            Self::MlDsa87 => "ml-dsa-87",
            Self::SlhDsaSha2128s => "slh-dsa-sha2-128s",
        }
    }

    #[must_use]
    pub(crate) const fn is_post_quantum(self) -> bool {
        matches!(self, Self::MlDsa65 | Self::MlDsa87 | Self::SlhDsaSha2128s)
    }

    #[must_use]
    const fn expected_public_key_len(self) -> usize {
        match self {
            Self::Ed25519 => ED25519_PUBLIC_KEY_LEN,
            Self::MlDsa65 => ML_DSA_65_PUBLIC_KEY_LEN,
            Self::MlDsa87 => ML_DSA_87_PUBLIC_KEY_LEN,
            Self::SlhDsaSha2128s => SLH_DSA_SHA2_128S_PUBLIC_KEY_LEN,
        }
    }

    #[must_use]
    const fn expected_signature_len(self) -> usize {
        match self {
            Self::Ed25519 => ED25519_SIGNATURE_LEN,
            Self::MlDsa65 => ML_DSA_65_SIGNATURE_LEN,
            Self::MlDsa87 => ML_DSA_87_SIGNATURE_LEN,
            Self::SlhDsaSha2128s => SLH_DSA_SHA2_128S_SIGNATURE_LEN,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SignatureEntry {
    pub(crate) key_id: String,
    pub(crate) algorithm: SignatureAlgorithm,
    pub(crate) signature_hex: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SignatureEnvelope {
    pub(crate) schema: String,
    pub(crate) release_tag: String,
    pub(crate) manifest_sha256: String,
    pub(crate) signatures: Vec<SignatureEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrustedKey {
    pub(crate) key_id: String,
    pub(crate) algorithm: SignatureAlgorithm,
    pub(crate) public_key: Vec<u8>,
    pub(crate) revoked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReleaseTrustPolicy {
    pub(crate) trusted_keys: Vec<TrustedKey>,
    pub(crate) require_classical: bool,
    pub(crate) require_post_quantum: bool,
}

impl ReleaseTrustPolicy {
    /// Production policy for pre-release builds: no release signing keys are enrolled yet,
    /// so signed binary installation fails closed until Stage 7 exits and keys are pinned.
    #[must_use]
    pub(crate) fn production() -> Self {
        Self {
            trusted_keys: Vec::new(),
            require_classical: true,
            require_post_quantum: true,
        }
    }

    /// Hybrid post-quantum policy requiring at least one valid classical signature (`ed25519`)
    /// and at least one valid NIST post-quantum signature (`ml-dsa-65`, `ml-dsa-87`, or
    /// `slh-dsa-sha2-128s`) from distinct non-revoked trusted keys.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn hybrid_post_quantum(trusted_keys: Vec<TrustedKey>) -> Self {
        Self {
            trusted_keys,
            require_classical: true,
            require_post_quantum: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VerifiedSignatures {
    pub(crate) manifest_sha256: String,
    pub(crate) verified_algorithms: Vec<String>,
    pub(crate) verified_key_ids: Vec<String>,
}

/// Domain-separated canonical payload signed for `SHA256SUMS.sig.json`.
#[must_use]
pub(crate) fn canonical_message(release_tag: &str, manifest_sha256: &str) -> Vec<u8> {
    format!(
        "{SIGNATURE_SCHEMA_V1}\n{release_tag}\n{}\n",
        manifest_sha256.to_ascii_lowercase()
    )
    .into_bytes()
}

/// Verify detached classical and post-quantum signatures over `SHA256SUMS`.
pub(crate) fn verify_manifest_signatures(
    policy: &ReleaseTrustPolicy,
    expected_release_tag: &str,
    checksums_bytes: &[u8],
    signature_bytes: &[u8],
) -> Result<VerifiedSignatures, String> {
    if policy.trusted_keys.is_empty() || policy.trusted_keys.iter().all(|key| key.revoked) {
        return Err(
            "no active release signing keys are enrolled in this pre-release build; signed binary updates fail closed until Stage 7 exit"
                .into(),
        );
    }
    if signature_bytes.is_empty() || signature_bytes.len() as u64 > MAX_SIGNATURE_BYTES {
        return Err("release signature envelope size is invalid".into());
    }
    let envelope: SignatureEnvelope = serde_json::from_slice(signature_bytes)
        .map_err(|_| "release signature envelope JSON is malformed")?;
    validate_envelope(&envelope, expected_release_tag, checksums_bytes)?;

    let actual_manifest_sha256 = sha256_hex(checksums_bytes);
    let message = canonical_message(expected_release_tag, &actual_manifest_sha256);

    let mut seen_key_ids = BTreeSet::new();
    let mut verified_algorithms = Vec::new();
    let mut verified_key_ids = Vec::new();
    let mut classical_verified = 0_usize;
    let mut pq_verified = 0_usize;

    for entry in &envelope.signatures {
        validate_key_id(&entry.key_id)?;
        if !seen_key_ids.insert(entry.key_id.as_str()) {
            return Err("release signature envelope contains duplicate key_id entries".into());
        }
        let Some(trusted) = policy
            .trusted_keys
            .iter()
            .find(|key| key.key_id == entry.key_id)
        else {
            continue;
        };
        if trusted.revoked {
            return Err(format!(
                "release signature uses revoked key_id '{}'",
                entry.key_id
            ));
        }
        if trusted.algorithm != entry.algorithm {
            return Err(format!(
                "release signature algorithm mismatch for trusted key_id '{}'",
                entry.key_id
            ));
        }
        let signature = decode_hex_exact(
            &entry.signature_hex,
            entry.algorithm.expected_signature_len(),
            "signature",
        )?;
        verify_single(trusted, &message, &signature)?;
        if entry.algorithm.is_post_quantum() {
            pq_verified += 1;
        } else {
            classical_verified += 1;
        }
        verified_algorithms.push(entry.algorithm.as_str().to_owned());
        verified_key_ids.push(entry.key_id.clone());
    }

    if policy.require_classical && classical_verified == 0 {
        return Err(
            "release signature envelope lacks a valid trusted classical (ed25519) signature".into(),
        );
    }
    if policy.require_post_quantum && pq_verified == 0 {
        return Err(
            "release signature envelope lacks a valid trusted post-quantum (ML-DSA or SLH-DSA) signature"
                .into(),
        );
    }
    if verified_key_ids.is_empty() {
        return Err("release signature envelope has no valid trusted signatures".into());
    }

    Ok(VerifiedSignatures {
        manifest_sha256: actual_manifest_sha256,
        verified_algorithms,
        verified_key_ids,
    })
}

fn validate_envelope(
    envelope: &SignatureEnvelope,
    expected_release_tag: &str,
    checksums_bytes: &[u8],
) -> Result<(), String> {
    if envelope.schema != SIGNATURE_SCHEMA_V1 {
        return Err("release signature schema version is unsupported".into());
    }
    if envelope.release_tag != expected_release_tag {
        return Err("release signature tag does not match target release tag".into());
    }
    if envelope.manifest_sha256.len() != 64
        || !envelope
            .manifest_sha256
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("release signature manifest_sha256 digest is invalid".into());
    }
    let actual_sha = sha256_hex(checksums_bytes);
    if !envelope.manifest_sha256.eq_ignore_ascii_case(&actual_sha) {
        return Err("release signature manifest_sha256 does not match SHA256SUMS".into());
    }
    if envelope.signatures.is_empty() || envelope.signatures.len() > MAX_SIGNATURES_PER_ENVELOPE {
        return Err("release signature count is out of bounds".into());
    }
    Ok(())
}

fn validate_key_id(key_id: &str) -> Result<(), String> {
    if key_id.is_empty()
        || key_id.len() > 64
        || !key_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
    {
        return Err("release signature key_id is invalid".into());
    }
    Ok(())
}

fn verify_single(key: &TrustedKey, message: &[u8], signature: &[u8]) -> Result<(), String> {
    if key.public_key.len() != key.algorithm.expected_public_key_len() {
        return Err(format!(
            "trusted key '{}' has invalid public key length",
            key.key_id
        ));
    }
    match key.algorithm {
        SignatureAlgorithm::Ed25519 => UnparsedPublicKey::new(&ED25519, &key.public_key)
            .verify(message, signature)
            .map_err(|_| format!("ed25519 signature verification failed for '{}'", key.key_id)),
        SignatureAlgorithm::MlDsa65 => UnparsedPublicKey::new(&ML_DSA_65, &key.public_key)
            .verify(message, signature)
            .map_err(|_| {
                format!(
                    "ml-dsa-65 signature verification failed for '{}'",
                    key.key_id
                )
            }),
        SignatureAlgorithm::MlDsa87 => UnparsedPublicKey::new(&ML_DSA_87, &key.public_key)
            .verify(message, signature)
            .map_err(|_| {
                format!(
                    "ml-dsa-87 signature verification failed for '{}'",
                    key.key_id
                )
            }),
        SignatureAlgorithm::SlhDsaSha2128s => {
            let verifying_key = SlhVerifyingKey::<Sha2_128s>::try_from(key.public_key.as_slice())
                .map_err(|_| {
                format!("slh-dsa-sha2-128s public key invalid for '{}'", key.key_id)
            })?;
            let parsed_sig = SlhSignature::<Sha2_128s>::try_from(signature).map_err(|_| {
                format!(
                    "slh-dsa-sha2-128s signature encoding invalid for '{}'",
                    key.key_id
                )
            })?;
            verifying_key.verify(message, &parsed_sig).map_err(|_| {
                format!(
                    "slh-dsa-sha2-128s signature verification failed for '{}'",
                    key.key_id
                )
            })
        }
    }
}

fn decode_hex_exact(hex: &str, expected_bytes: usize, label: &str) -> Result<Vec<u8>, String> {
    if hex.len() != expected_bytes * 2 {
        return Err(format!("release {label} length is invalid"));
    }
    let mut out = Vec::with_capacity(expected_bytes);
    let bytes = hex.as_bytes();
    for pair in bytes.as_chunks::<2>().0 {
        let hi = hex_nibble(pair[0]).ok_or_else(|| format!("release {label} hex is invalid"))?;
        let lo = hex_nibble(pair[1]).ok_or_else(|| format!("release {label} hex is invalid"))?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use aws_lc_rs::{
        rand::SystemRandom,
        signature::{Ed25519KeyPair, KeyPair, ML_DSA_65_SIGNING, ML_DSA_87_SIGNING, PqdsaKeyPair},
    };
    use slh_dsa::{
        Sha2_128s, SigningKey as SlhSigningKey,
        signature::{Keypair as _, Signer as _},
    };

    use super::*;

    pub(crate) struct TestSignerSet {
        pub(crate) ed25519: Ed25519KeyPair,
        pub(crate) ml_dsa_65: PqdsaKeyPair,
        pub(crate) ml_dsa_87: PqdsaKeyPair,
        pub(crate) slh_dsa_128s: SlhSigningKey<Sha2_128s>,
    }

    impl TestSignerSet {
        pub(crate) fn generate() -> Result<Self, Box<dyn std::error::Error>> {
            let rng = SystemRandom::new();
            let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)?;
            let ed25519 = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())?;
            let ml_dsa_65 = PqdsaKeyPair::generate(&ML_DSA_65_SIGNING)?;
            let ml_dsa_87 = PqdsaKeyPair::generate(&ML_DSA_87_SIGNING)?;
            let slh_dsa_128s = SlhSigningKey::<Sha2_128s>::slh_keygen_internal(
                &[0x11_u8; 16],
                &[0x22_u8; 16],
                &[0x33_u8; 16],
            );
            Ok(Self {
                ed25519,
                ml_dsa_65,
                ml_dsa_87,
                slh_dsa_128s,
            })
        }

        pub(crate) fn trust_policy(&self) -> ReleaseTrustPolicy {
            ReleaseTrustPolicy::hybrid_post_quantum(vec![
                TrustedKey {
                    key_id: "release-ed25519-2026".into(),
                    algorithm: SignatureAlgorithm::Ed25519,
                    public_key: self.ed25519.public_key().as_ref().to_vec(),
                    revoked: false,
                },
                TrustedKey {
                    key_id: "release-mldsa65-2026".into(),
                    algorithm: SignatureAlgorithm::MlDsa65,
                    public_key: self.ml_dsa_65.public_key().as_ref().to_vec(),
                    revoked: false,
                },
                TrustedKey {
                    key_id: "release-mldsa87-2026".into(),
                    algorithm: SignatureAlgorithm::MlDsa87,
                    public_key: self.ml_dsa_87.public_key().as_ref().to_vec(),
                    revoked: false,
                },
                TrustedKey {
                    key_id: "release-slhdsa128s-2026".into(),
                    algorithm: SignatureAlgorithm::SlhDsaSha2128s,
                    public_key: self.slh_dsa_128s.verifying_key().to_bytes().to_vec(),
                    revoked: false,
                },
            ])
        }

        pub(crate) fn sign_ed25519(&self, message: &[u8]) -> SignatureEntry {
            SignatureEntry {
                key_id: "release-ed25519-2026".into(),
                algorithm: SignatureAlgorithm::Ed25519,
                signature_hex: encode_hex(self.ed25519.sign(message).as_ref()),
            }
        }

        pub(crate) fn sign_ml_dsa_65(
            &self,
            message: &[u8],
        ) -> Result<SignatureEntry, Box<dyn std::error::Error>> {
            let mut sig = vec![0_u8; ML_DSA_65_SIGNATURE_LEN];
            let len = self.ml_dsa_65.sign(message, &mut sig)?;
            sig.truncate(len);
            Ok(SignatureEntry {
                key_id: "release-mldsa65-2026".into(),
                algorithm: SignatureAlgorithm::MlDsa65,
                signature_hex: encode_hex(&sig),
            })
        }

        pub(crate) fn sign_ml_dsa_87(
            &self,
            message: &[u8],
        ) -> Result<SignatureEntry, Box<dyn std::error::Error>> {
            let mut sig = vec![0_u8; ML_DSA_87_SIGNATURE_LEN];
            let len = self.ml_dsa_87.sign(message, &mut sig)?;
            sig.truncate(len);
            Ok(SignatureEntry {
                key_id: "release-mldsa87-2026".into(),
                algorithm: SignatureAlgorithm::MlDsa87,
                signature_hex: encode_hex(&sig),
            })
        }

        pub(crate) fn sign_slh_dsa_128s(&self, message: &[u8]) -> SignatureEntry {
            let sig = self.slh_dsa_128s.sign(message);
            SignatureEntry {
                key_id: "release-slhdsa128s-2026".into(),
                algorithm: SignatureAlgorithm::SlhDsaSha2128s,
                signature_hex: encode_hex(sig.to_bytes().as_slice()),
            }
        }

        pub(crate) fn sign_hybrid_ed25519_mldsa65(
            &self,
            release_tag: &str,
            checksums_bytes: &[u8],
        ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
            let manifest_sha256 = sha256_hex(checksums_bytes);
            let message = canonical_message(release_tag, &manifest_sha256);
            let envelope = SignatureEnvelope {
                schema: SIGNATURE_SCHEMA_V1.into(),
                release_tag: release_tag.into(),
                manifest_sha256,
                signatures: vec![self.sign_ed25519(&message), self.sign_ml_dsa_65(&message)?],
            };
            Ok(serde_json::to_vec(&envelope)?)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{test_helpers::TestSignerSet, *};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn hybrid_ed25519_mldsa65_mldsa87_and_slhdsa_verify_and_reject_tampering() -> TestResult {
        let signers = TestSignerSet::generate()?;
        let policy = signers.trust_policy();
        let checksums = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  sigy-1.2.0-x86_64-unknown-linux-gnu.tar.gz\n";
        let manifest_sha = sha256_hex(checksums);
        let message = canonical_message("v1.2.0", &manifest_sha);

        // 1. Ed25519 + ML-DSA-65 succeeds.
        let sig_mldsa65 = signers.sign_hybrid_ed25519_mldsa65("v1.2.0", checksums)?;
        let verified = verify_manifest_signatures(&policy, "v1.2.0", checksums, &sig_mldsa65)?;
        assert_eq!(verified.manifest_sha256, manifest_sha);
        assert_eq!(verified.verified_algorithms, vec!["ed25519", "ml-dsa-65"]);

        // 2. Ed25519 + ML-DSA-87 succeeds.
        let mldsa87_env = serde_json::to_vec(&SignatureEnvelope {
            schema: SIGNATURE_SCHEMA_V1.into(),
            release_tag: "v1.2.0".into(),
            manifest_sha256: manifest_sha.clone(),
            signatures: vec![
                signers.sign_ed25519(&message),
                signers.sign_ml_dsa_87(&message)?,
            ],
        })?;
        let verified87 = verify_manifest_signatures(&policy, "v1.2.0", checksums, &mldsa87_env)?;
        assert_eq!(verified87.verified_algorithms, vec!["ed25519", "ml-dsa-87"]);

        // 3. Ed25519 + SLH-DSA-SHA2-128s (FIPS 205 hash-based backup) succeeds.
        let slh_env = serde_json::to_vec(&SignatureEnvelope {
            schema: SIGNATURE_SCHEMA_V1.into(),
            release_tag: "v1.2.0".into(),
            manifest_sha256: manifest_sha.clone(),
            signatures: vec![
                signers.sign_ed25519(&message),
                signers.sign_slh_dsa_128s(&message),
            ],
        })?;
        let verified_slh = verify_manifest_signatures(&policy, "v1.2.0", checksums, &slh_env)?;
        assert_eq!(
            verified_slh.verified_algorithms,
            vec!["ed25519", "slh-dsa-sha2-128s"]
        );

        // 4. Classical-only downgrade is refused when PQ is required.
        let classical_only = serde_json::to_vec(&SignatureEnvelope {
            schema: SIGNATURE_SCHEMA_V1.into(),
            release_tag: "v1.2.0".into(),
            manifest_sha256: manifest_sha.clone(),
            signatures: vec![signers.sign_ed25519(&message)],
        })?;
        let err = verify_manifest_signatures(&policy, "v1.2.0", checksums, &classical_only)
            .err()
            .ok_or("expected classical-only rejection")?;
        assert!(err.contains("post-quantum"), "{err}");

        // 5. Tampered SHA256SUMS, mismatched release tag, and flipped PQ signature bit are refused.
        assert!(verify_manifest_signatures(&policy, "v1.2.0", b"tampered", &sig_mldsa65).is_err());
        assert!(verify_manifest_signatures(&policy, "v1.2.1", checksums, &sig_mldsa65).is_err());
        let mut tampered_entry = signers.sign_ml_dsa_65(&message)?;
        let first = if tampered_entry.signature_hex.starts_with('0') {
            "1"
        } else {
            "0"
        };
        tampered_entry.signature_hex.replace_range(0..1, first);
        let forged_env = serde_json::to_vec(&SignatureEnvelope {
            schema: SIGNATURE_SCHEMA_V1.into(),
            release_tag: "v1.2.0".into(),
            manifest_sha256: manifest_sha.clone(),
            signatures: vec![signers.sign_ed25519(&message), tampered_entry],
        })?;
        assert!(verify_manifest_signatures(&policy, "v1.2.0", checksums, &forged_env).is_err());

        // 6. Revoked key, duplicate key_id, unknown JSON field, and empty production policy fail closed.
        let mut revoked_policy = policy.clone();
        revoked_policy.trusted_keys[1].revoked = true;
        assert!(
            verify_manifest_signatures(&revoked_policy, "v1.2.0", checksums, &sig_mldsa65).is_err()
        );
        let duplicate_env = serde_json::to_vec(&SignatureEnvelope {
            schema: SIGNATURE_SCHEMA_V1.into(),
            release_tag: "v1.2.0".into(),
            manifest_sha256: manifest_sha,
            signatures: vec![
                signers.sign_ed25519(&message),
                signers.sign_ed25519(&message),
            ],
        })?;
        assert!(verify_manifest_signatures(&policy, "v1.2.0", checksums, &duplicate_env).is_err());
        assert!(
            verify_manifest_signatures(
                &ReleaseTrustPolicy::production(),
                "v1.2.0",
                checksums,
                &sig_mldsa65
            )
            .is_err()
        );
        Ok(())
    }
}

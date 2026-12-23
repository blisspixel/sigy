//! Stage 12 modern authenticated encryption and NIST post-quantum cryptography domain.
//!
//! Uses vetted `aws-lc-rs` (FIPS 203 `ML-KEM`, FIPS 204 `ML-DSA`, RFC 8452 `AES-256-GCM-SIV`,
//! RFC 8439 `ChaCha20-Poly1305`, NIST SP 800-38D `AES-256-GCM`, NIST SP 800-227 hybrid
//! `X25519+ML-KEM-768`) and `slh-dsa` (FIPS 205 `SLH-DSA-SHA2-128s`).
//! Secret key bytes stay strictly out of user views, JSON snapshots, and `Debug` output.

pub mod aead;
pub mod kem;
pub mod sign;

use core::fmt;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// Maximum message/payload bytes accepted in one offline crypto demonstration call (2 MiB).
pub const MAX_CRYPTO_PAYLOAD_BYTES: usize = 2 * 1024 * 1024;
/// Maximum associated data length accepted on AEAD and hybrid KEM envelopes (16 KiB).
pub const MAX_CRYPTO_AAD_BYTES: usize = 16 * 1024;

/// Distinction between vetted finalized standards and non-operational research trackers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CryptoProfileStatus {
    FinalizedOperational,
    ResearchTrackerOnly,
}

/// Primary primitive family for a cryptographic profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CryptoOperationKind {
    Aead,
    Kem,
    HybridKemAead,
    Signature,
    ResearchTracker,
}

/// Distinct fail-closed failure classification returned by Stage 12 crypto helpers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CryptoErrorKind {
    UnsupportedProfile,
    MalformedPayload,
    WrongKeyOrTamperedTag,
    NonceReuseRefused,
}

/// Typed cryptographic failure carrying explicit fail-closed category.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CryptoFailure {
    pub kind: CryptoErrorKind,
    pub detail: String,
}

impl CryptoFailure {
    pub(crate) fn new(kind: CryptoErrorKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }

    /// Convert a fail-closed crypto domain error into a [`crate::Error`].
    #[must_use]
    pub fn into_service_error(self) -> Error {
        let _ = self.detail;
        match self.kind {
            CryptoErrorKind::UnsupportedProfile => {
                Error::InvalidInput("unsupported crypto profile")
            }
            CryptoErrorKind::MalformedPayload => Error::InvalidInput("malformed crypto payload"),
            CryptoErrorKind::WrongKeyOrTamperedTag => {
                Error::InvalidInput("cryptographic authentication or signature failed")
            }
            CryptoErrorKind::NonceReuseRefused => {
                Error::InvalidInput("aead nonce reuse refused for this key")
            }
        }
    }
}

/// Metadata summary describing one supported profile or non-operational research tracker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CryptoProfileView {
    pub id: String,
    pub status: CryptoProfileStatus,
    pub kind: CryptoOperationKind,
    pub standard: String,
    pub implementation: String,
    pub nonce_misuse_resistant: bool,
    pub operational_allowed: bool,
    pub summary: String,
}

/// Key scope marker enforcing demonstration-key isolation from any production identity claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyScope {
    Demonstration,
}

/// Public-only key view (secret material is NEVER serialized or displayed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CryptoKeyView {
    pub id: String,
    pub algorithm: String,
    pub scope: KeyScope,
    pub public_key_hex: String,
    pub public_fingerprint_sha256: String,
    pub created_ms: i64,
}

/// Redacted holder for secret key bytes (`Debug` never prints key bytes).
#[derive(Clone, PartialEq, Eq)]
pub struct SecretKeyBytes {
    bytes: Vec<u8>,
}

impl SecretKeyBytes {
    /// Wrap raw secret key bytes without exposing them in `Debug` or serialization.
    #[must_use]
    pub fn from_vec(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }

    /// Borrow inner secret bytes only inside vetted service crypto operations.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes
    }
}

impl fmt::Debug for SecretKeyBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretKeyBytes(<redacted>)")
    }
}

/// Persisted AEAD or hybrid PQ KEM sealed envelope metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CryptoEnvelopeView {
    pub id: String,
    pub profile_id: String,
    pub key_id: String,
    pub aad_hex: String,
    pub nonce_hex: String,
    pub kem_ciphertext_hex: Option<String>,
    pub ephemeral_pk_hex: Option<String>,
    pub ciphertext_hex: String,
    pub verification_status: String,
    pub created_ms: i64,
}

/// Result of atomic verification + decryption (`open`) with no partial release on failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CryptoOpenResult {
    pub envelope_id: String,
    pub profile_id: String,
    pub key_id: String,
    pub verification_status: String,
    pub plaintext_utf8: Option<String>,
    pub plaintext_hex: String,
}

/// Result of a demonstration digital signature operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CryptoSignResult {
    pub key_id: String,
    pub algorithm: String,
    pub public_fingerprint_sha256: String,
    pub signature_hex: String,
}

/// Result of independent demonstration signature verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CryptoVerifyResult {
    pub key_id: String,
    pub algorithm: String,
    pub public_fingerprint_sha256: String,
    pub valid: bool,
    pub status: String,
}

/// Aggregate snapshot returned by `crypto` IPC and CLI commands.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CryptoSnapshot {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<CryptoProfileView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<CryptoKeyView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_key: Option<CryptoKeyView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed: Option<CryptoEnvelopeView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened: Option<CryptoOpenResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed: Option<CryptoSignResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<CryptoVerifyResult>,
}

fn profile_entry(
    id: &str,
    status: CryptoProfileStatus,
    kind: CryptoOperationKind,
    standard: &str,
    implementation: &str,
    nonce_misuse_resistant: bool,
    summary: &str,
) -> CryptoProfileView {
    CryptoProfileView {
        id: id.to_owned(),
        status,
        kind,
        standard: standard.to_owned(),
        implementation: implementation.to_owned(),
        nonce_misuse_resistant,
        operational_allowed: matches!(status, CryptoProfileStatus::FinalizedOperational),
        summary: summary.to_owned(),
    }
}

fn finalized_profiles() -> Vec<CryptoProfileView> {
    let mut profiles = finalized_aead_and_kem_profiles();
    profiles.extend(finalized_signature_profiles());
    profiles
}

fn finalized_aead_and_kem_profiles() -> Vec<CryptoProfileView> {
    use CryptoOperationKind::{Aead, HybridKemAead, Kem};
    use CryptoProfileStatus::FinalizedOperational;

    vec![
        profile_entry(
            "aes-256-gcm-siv",
            FinalizedOperational,
            Aead,
            "RFC 8452",
            "aws-lc-rs 1.20.0",
            true,
            "Nonce-misuse-resistant 256-bit AEAD with synthetic POLYVAL IV.",
        ),
        profile_entry(
            "aes-256-gcm",
            FinalizedOperational,
            Aead,
            "NIST SP 800-38D",
            "aws-lc-rs 1.20.0",
            false,
            "256-bit AES-GCM (strictly unique nonces enforced per key in storage).",
        ),
        profile_entry(
            "chacha20-poly1305",
            FinalizedOperational,
            Aead,
            "RFC 8439",
            "aws-lc-rs 1.20.0",
            false,
            "ChaCha20-Poly1305 AEAD (strictly unique nonces enforced per key in storage).",
        ),
        profile_entry(
            "ml-kem-768",
            FinalizedOperational,
            Kem,
            "NIST FIPS 203",
            "aws-lc-rs 1.20.0",
            true,
            "FIPS 203 ML-KEM-768 key encapsulation with implicit rejection.",
        ),
        profile_entry(
            "ml-kem-1024",
            FinalizedOperational,
            Kem,
            "NIST FIPS 203",
            "aws-lc-rs 1.20.0",
            true,
            "FIPS 203 ML-KEM-1024 CNSA-tier key encapsulation.",
        ),
        profile_entry(
            "x25519-ml-kem-768-hkdf-sha256-aes-256-gcm-siv",
            FinalizedOperational,
            HybridKemAead,
            "NIST SP 800-227 + FIPS 203 + RFC 8452",
            "aws-lc-rs 1.20.0",
            true,
            "Domain-separated X25519 + ML-KEM-768 hybrid KEM + HKDF-SHA256 + AES-256-GCM-SIV envelope.",
        ),
    ]
}

fn finalized_signature_profiles() -> Vec<CryptoProfileView> {
    use CryptoOperationKind::Signature;
    use CryptoProfileStatus::FinalizedOperational;

    vec![
        profile_entry(
            "ed25519",
            FinalizedOperational,
            Signature,
            "RFC 8032",
            "aws-lc-rs 1.20.0",
            true,
            "Classical Ed25519 demonstration signatures.",
        ),
        profile_entry(
            "ml-dsa-65",
            FinalizedOperational,
            Signature,
            "NIST FIPS 204",
            "aws-lc-rs 1.20.0",
            true,
            "Module-lattice post-quantum signatures (ML-DSA-65).",
        ),
        profile_entry(
            "ml-dsa-87",
            FinalizedOperational,
            Signature,
            "NIST FIPS 204",
            "aws-lc-rs 1.20.0",
            true,
            "Module-lattice post-quantum signatures (ML-DSA-87, Category 5).",
        ),
        profile_entry(
            "slh-dsa-sha2-128f",
            FinalizedOperational,
            Signature,
            "NIST FIPS 205",
            "slh-dsa 0.2.0",
            true,
            "Stateless hash-based post-quantum signatures (SLH-DSA-SHA2-128f, fast signing).",
        ),
        profile_entry(
            "slh-dsa-sha2-128s",
            FinalizedOperational,
            Signature,
            "NIST FIPS 205",
            "slh-dsa 0.2.0",
            true,
            "Stateless hash-based post-quantum signatures (SLH-DSA-SHA2-128s, small signature).",
        ),
    ]
}

fn research_tracker_profiles() -> Vec<CryptoProfileView> {
    use CryptoOperationKind::ResearchTracker;
    use CryptoProfileStatus::ResearchTrackerOnly;

    vec![
        profile_entry(
            "hqc-draft",
            ResearchTrackerOnly,
            ResearchTracker,
            "NIST HQC draft",
            "unselected-tracker",
            false,
            "Code-based KEM selected by NIST Mar 2025; fails closed pending final FIPS and vetted crate support.",
        ),
        profile_entry(
            "fn-dsa-fips206-draft",
            ResearchTrackerOnly,
            ResearchTracker,
            "NIST FIPS 206 draft",
            "unselected-tracker",
            false,
            "Draft compact NTRU signature tracker; operational operations refused.",
        ),
        profile_entry(
            "nist-ir-8610-round3",
            ResearchTrackerOnly,
            ResearchTracker,
            "NIST IR 8610 (May 2026)",
            "unselected-tracker",
            false,
            "Additional signatures Round 3 tracker (note: HAWK was withdrawn July 2026); operational operations refused.",
        ),
    ]
}

/// Return finalized operational Stage 12 profiles alongside non-operational research trackers.
#[must_use]
pub fn builtin_profiles() -> Vec<CryptoProfileView> {
    let mut all = finalized_profiles();
    all.extend(research_tracker_profiles());
    all
}

/// Encode arbitrary bytes as lowercase hex.
#[must_use]
pub fn encode_hex(bytes: &[u8]) -> String {
    use core::fmt::Write as _;

    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Decode hex string into raw bytes, rejecting odd lengths or non-hex digits.
///
/// # Errors
/// Fails closed if `raw` contains invalid hex digits or an odd length.
pub fn decode_hex(raw: &str) -> Result<Vec<u8>> {
    let trimmed = raw.trim();
    if !trimmed.len().is_multiple_of(2) {
        return Err(Error::InvalidInput("hex input must have even length"));
    }
    let mut out = Vec::with_capacity(trimmed.len() / 2);
    let (chunks, _) = trimmed.as_bytes().as_chunks::<2>();
    for chunk in chunks {
        let pair = core::str::from_utf8(chunk).map_err(|_| Error::InvalidInput("hex encoding"))?;
        let val = u8::from_str_radix(pair, 16).map_err(|_| Error::InvalidInput("hex digit"))?;
        out.push(val);
    }
    Ok(out)
}

/// Refuse any profile outside finalized operational Stage 12 profiles.
///
/// # Errors
/// Returns [`CryptoFailure`] with [`CryptoErrorKind::UnsupportedProfile`] on unknown or
/// research-tracker profiles (`hqc-draft`, `fn-dsa-fips206-draft`, etc.).
pub fn require_operational_profile(
    id: &str,
) -> std::result::Result<CryptoProfileView, CryptoFailure> {
    let normalized = id.trim().to_ascii_lowercase();
    match builtin_profiles().into_iter().find(|p| p.id == normalized) {
        Some(profile) if profile.operational_allowed => Ok(profile),
        Some(tracker) => Err(CryptoFailure::new(
            CryptoErrorKind::UnsupportedProfile,
            format!(
                "profile '{}' is research-tracker-only and refused for operational use",
                tracker.id
            ),
        )),
        None => Err(CryptoFailure::new(
            CryptoErrorKind::UnsupportedProfile,
            format!("unknown crypto profile '{normalized}'"),
        )),
    }
}

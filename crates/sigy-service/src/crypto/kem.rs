//! FIPS 203 `ML-KEM` encapsulation/decapsulation and NIST SP 800-227 domain-separated
//! hybrid `X25519 + ML-KEM-768` -> `HKDF-SHA256` -> `AES-256-GCM-SIV` envelope operations.

use aws_lc_rs::{
    agreement::{self, UnparsedPublicKey, X25519},
    hkdf::{HKDF_SHA256, Salt},
    kem::{self, Ciphertext, DecapsulationKey, EncapsulationKey, ML_KEM_768, ML_KEM_1024},
};

use super::{
    CryptoErrorKind, CryptoFailure, SecretKeyBytes,
    aead::{aead_open, aead_seal, generate_nonce},
    decode_hex, encode_hex, require_operational_profile,
};
use crate::recognition::sha256_hex;

const X25519_KEY_LEN: usize = 32;
const MLKEM768_EK_LEN: usize = 1_184;
const MLKEM768_DK_LEN: usize = 2_400;
const HYBRID_SALT: &[u8] = b"sigy-hybrid-kem-v1";
const HYBRID_LABEL: &[u8] = b"sigy-pq-envelope-v1";
const HYBRID_PROFILE: &str = "x25519-ml-kem-768-hkdf-sha256-aes-256-gcm-siv";

/// Sealed hybrid KEM envelope pieces encoded as raw bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HybridSealedEnvelope {
    pub profile_id: String,
    pub nonce: [u8; 12],
    pub ephemeral_pk: Vec<u8>,
    pub kem_ciphertext: Vec<u8>,
    pub aead_ciphertext: Vec<u8>,
}

/// Generate a pure FIPS 203 `ML-KEM` or hybrid `X25519 + ML-KEM-768` demonstration keypair.
///
/// Returns `(public_key_bytes, redacted_secret_key_bytes, sha256_fingerprint_hex)`.
///
/// # Errors
/// Fails closed on unsupported profiles or underlying `aws-lc-rs` key generation errors.
pub fn generate_kem_keypair(
    profile_id: &str,
) -> Result<(Vec<u8>, SecretKeyBytes, String), CryptoFailure> {
    let _ = require_operational_profile(profile_id)?;
    let normalized = profile_id.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "ml-kem-768" => generate_pure_mlkem(&ML_KEM_768),
        "ml-kem-1024" => generate_pure_mlkem(&ML_KEM_1024),
        HYBRID_PROFILE => {
            let mut x25519_sk_bytes = [0_u8; X25519_KEY_LEN];
            getrandom::fill(&mut x25519_sk_bytes).map_err(|_| {
                CryptoFailure::new(CryptoErrorKind::MalformedPayload, "csprng failure")
            })?;
            let ecdh_secret = agreement::PrivateKey::from_private_key(&X25519, &x25519_sk_bytes)
                .map_err(|_| {
                    CryptoFailure::new(CryptoErrorKind::MalformedPayload, "x25519 keygen failed")
                })?;
            let ecdh_public = ecdh_secret.compute_public_key().map_err(|_| {
                CryptoFailure::new(
                    CryptoErrorKind::MalformedPayload,
                    "x25519 public key failed",
                )
            })?;
            let (kem_encap_key, kem_decap_key, _) = generate_pure_mlkem(&ML_KEM_768)?;

            let mut pub_bytes = Vec::with_capacity(X25519_KEY_LEN + kem_encap_key.len());
            pub_bytes.extend_from_slice(ecdh_public.as_ref());
            pub_bytes.extend_from_slice(&kem_encap_key);

            let mut sec_bytes = Vec::with_capacity(X25519_KEY_LEN + kem_decap_key.as_slice().len());
            sec_bytes.extend_from_slice(&x25519_sk_bytes);
            sec_bytes.extend_from_slice(kem_decap_key.as_slice());

            let fp = sha256_hex(&pub_bytes);
            Ok((pub_bytes, SecretKeyBytes::from_vec(sec_bytes), fp))
        }
        _ => Err(CryptoFailure::new(
            CryptoErrorKind::UnsupportedProfile,
            "profile is not a KEM profile",
        )),
    }
}

fn generate_pure_mlkem(
    alg: &'static kem::Algorithm<kem::AlgorithmId>,
) -> Result<(Vec<u8>, SecretKeyBytes, String), CryptoFailure> {
    let dk = DecapsulationKey::generate(alg).map_err(|_| {
        CryptoFailure::new(CryptoErrorKind::MalformedPayload, "ML-KEM keygen failed")
    })?;
    let ek = dk.encapsulation_key().map_err(|_| {
        CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "ML-KEM ek extract failed",
        )
    })?;
    let ek_bytes = ek.key_bytes().map_err(|_| {
        CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "ML-KEM ek serialize failed",
        )
    })?;
    let dk_bytes = dk.key_bytes().map_err(|_| {
        CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "ML-KEM dk serialize failed",
        )
    })?;
    let pub_vec = ek_bytes.as_ref().to_vec();
    let fp = sha256_hex(&pub_vec);
    Ok((
        pub_vec,
        SecretKeyBytes::from_vec(dk_bytes.as_ref().to_vec()),
        fp,
    ))
}

fn mlkem_alg(profile_id: &str) -> Result<&'static kem::Algorithm<kem::AlgorithmId>, CryptoFailure> {
    let _ = require_operational_profile(profile_id)?;
    match profile_id.trim().to_ascii_lowercase().as_str() {
        "ml-kem-768" => Ok(&ML_KEM_768),
        "ml-kem-1024" => Ok(&ML_KEM_1024),
        _ => Err(CryptoFailure::new(
            CryptoErrorKind::UnsupportedProfile,
            "expected ml-kem-768 or ml-kem-1024",
        )),
    }
}

/// Encapsulate a FIPS 203 shared secret using a stored public encapsulation key.
///
/// # Errors
/// Fails closed if `public_key` is invalid or `profile_id` is unsupported.
pub fn mlkem_encapsulate(
    profile_id: &str,
    public_key: &[u8],
) -> Result<(Vec<u8>, SecretKeyBytes), CryptoFailure> {
    let alg = mlkem_alg(profile_id)?;
    let ek = EncapsulationKey::new(alg, public_key).map_err(|_| {
        CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "invalid ML-KEM public key",
        )
    })?;
    let (ct, ss) = ek.encapsulate().map_err(|_| {
        CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "ML-KEM encapsulate failed",
        )
    })?;
    Ok((
        ct.as_ref().to_vec(),
        SecretKeyBytes::from_vec(ss.as_ref().to_vec()),
    ))
}

/// Decapsulate a FIPS 203 shared secret (corrupted fixed-length ciphertexts produce an
/// implicitly rejected pseudo-random key per FIPS 203).
///
/// # Errors
/// Fails closed on unsupported profile, malformed secret key, or wrong ciphertext size.
pub fn mlkem_decapsulate(
    profile_id: &str,
    secret_key: &SecretKeyBytes,
    ciphertext: &[u8],
) -> Result<SecretKeyBytes, CryptoFailure> {
    let alg = mlkem_alg(profile_id)?;
    let dk = DecapsulationKey::new(alg, secret_key.as_slice()).map_err(|_| {
        CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "invalid ML-KEM secret key",
        )
    })?;
    let ss = dk.decapsulate(Ciphertext::from(ciphertext)).map_err(|_| {
        CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "invalid ML-KEM ciphertext",
        )
    })?;
    Ok(SecretKeyBytes::from_vec(ss.as_ref().to_vec()))
}

fn derive_hybrid_aead_key(
    x25519_ss: &[u8],
    mlkem_ss: &[u8],
    eph_x25519_pk: &[u8],
    recipient_x25519_pk: &[u8],
    mlkem_ct: &[u8],
) -> Result<[u8; 32], CryptoFailure> {
    let ct_digest = sha256_hex(mlkem_ct);
    let mut ikm = Vec::with_capacity(x25519_ss.len() + mlkem_ss.len());
    ikm.extend_from_slice(x25519_ss);
    ikm.extend_from_slice(mlkem_ss);

    let salt = Salt::new(HKDF_SHA256, HYBRID_SALT);
    let prk = salt.extract(&ikm);
    let info = [
        HYBRID_LABEL,
        eph_x25519_pk,
        recipient_x25519_pk,
        ct_digest.as_bytes(),
    ];
    let okm = prk
        .expand(&info, HKDF_SHA256)
        .map_err(|_| CryptoFailure::new(CryptoErrorKind::MalformedPayload, "hkdf expand failed"))?;
    let mut key = [0_u8; 32];
    okm.fill(&mut key)
        .map_err(|_| CryptoFailure::new(CryptoErrorKind::MalformedPayload, "hkdf fill failed"))?;
    Ok(key)
}

/// Seal plaintext under `X25519 + ML-KEM-768` + `HKDF-SHA256` + `AES-256-GCM-SIV`.
///
/// # Errors
/// Fails closed if recipient public key length is invalid or encryption fails.
pub fn hybrid_kem_seal(
    recipient_public_key_hex: &str,
    aad: &[u8],
    plaintext: &[u8],
) -> Result<HybridSealedEnvelope, CryptoFailure> {
    let recipient_pub = decode_hex(recipient_public_key_hex)
        .map_err(|_| CryptoFailure::new(CryptoErrorKind::MalformedPayload, "bad recipient hex"))?;
    if recipient_pub.len() != X25519_KEY_LEN + MLKEM768_EK_LEN {
        return Err(CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "hybrid recipient public key must be X25519 (32B) || ML-KEM-768 (1184B)",
        ));
    }
    let (recip_x25519_pk, recip_mlkem_ek) = recipient_pub.split_at(X25519_KEY_LEN);

    let mut eph_sk_bytes = [0_u8; X25519_KEY_LEN];
    getrandom::fill(&mut eph_sk_bytes)
        .map_err(|_| CryptoFailure::new(CryptoErrorKind::MalformedPayload, "csprng failure"))?;
    let ephemeral_secret = agreement::PrivateKey::from_private_key(&X25519, &eph_sk_bytes)
        .map_err(|_| {
            CryptoFailure::new(
                CryptoErrorKind::MalformedPayload,
                "ephemeral x25519 keygen failed",
            )
        })?;
    let ephemeral_public = ephemeral_secret.compute_public_key().map_err(|_| {
        CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "ephemeral x25519 pub failed",
        )
    })?;
    let x25519_ss = agreement::agree(
        &ephemeral_secret,
        UnparsedPublicKey::new(&X25519, recip_x25519_pk),
        CryptoFailure::new(CryptoErrorKind::MalformedPayload, "x25519 agreement failed"),
        |ss| Ok(ss.to_vec()),
    )?;

    let (mlkem_ct, mlkem_ss) = mlkem_encapsulate("ml-kem-768", recip_mlkem_ek)?;
    let sym_key = derive_hybrid_aead_key(
        &x25519_ss,
        mlkem_ss.as_slice(),
        ephemeral_public.as_ref(),
        recip_x25519_pk,
        &mlkem_ct,
    )?;
    let nonce = generate_nonce()?;
    let aead_ciphertext = aead_seal("aes-256-gcm-siv", &sym_key, &nonce, aad, plaintext)?;

    Ok(HybridSealedEnvelope {
        profile_id: HYBRID_PROFILE.to_owned(),
        nonce,
        ephemeral_pk: ephemeral_public.as_ref().to_vec(),
        kem_ciphertext: mlkem_ct,
        aead_ciphertext,
    })
}

/// Decapsulate hybrid `X25519 + ML-KEM-768` envelope and atomically open the `AES-256-GCM-SIV` payload.
///
/// # Errors
/// Fails closed with [`CryptoErrorKind::WrongKeyOrTamperedTag`] when any part (ephemeral key,
/// `ML-KEM` ciphertext causing implicit rejection, AAD, or AEAD tag) is wrong or tampered.
pub fn hybrid_kem_open(
    recipient_public_key_hex: &str,
    recipient_secret_key: &SecretKeyBytes,
    aad: &[u8],
    envelope: &HybridSealedEnvelope,
) -> Result<Vec<u8>, CryptoFailure> {
    if envelope.profile_id != HYBRID_PROFILE {
        return Err(CryptoFailure::new(
            CryptoErrorKind::UnsupportedProfile,
            "unexpected hybrid KEM envelope profile",
        ));
    }
    let sec = recipient_secret_key.as_slice();
    if sec.len() != X25519_KEY_LEN + MLKEM768_DK_LEN {
        return Err(CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "hybrid recipient secret key length mismatch",
        ));
    }
    let recipient_pub = decode_hex(recipient_public_key_hex)
        .map_err(|_| CryptoFailure::new(CryptoErrorKind::MalformedPayload, "bad recipient hex"))?;
    if recipient_pub.len() != X25519_KEY_LEN + MLKEM768_EK_LEN {
        return Err(CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "hybrid recipient public key length mismatch",
        ));
    }
    let (recipient_ecdh_public, _) = recipient_pub.split_at(X25519_KEY_LEN);
    let (recipient_ecdh_secret, recip_mlkem_dk) = sec.split_at(X25519_KEY_LEN);

    let x25519_priv = agreement::PrivateKey::from_private_key(&X25519, recipient_ecdh_secret)
        .map_err(|_| CryptoFailure::new(CryptoErrorKind::MalformedPayload, "bad x25519 secret"))?;
    let x25519_ss = agreement::agree(
        &x25519_priv,
        UnparsedPublicKey::new(&X25519, &envelope.ephemeral_pk),
        CryptoFailure::new(
            CryptoErrorKind::WrongKeyOrTamperedTag,
            "invalid ephemeral X25519 key",
        ),
        |ss| Ok(ss.to_vec()),
    )?;

    let mlkem_ss = mlkem_decapsulate(
        "ml-kem-768",
        &SecretKeyBytes::from_vec(recip_mlkem_dk.to_vec()),
        &envelope.kem_ciphertext,
    )?;
    let sym_key = derive_hybrid_aead_key(
        &x25519_ss,
        mlkem_ss.as_slice(),
        &envelope.ephemeral_pk,
        recipient_ecdh_public,
        &envelope.kem_ciphertext,
    )?;
    aead_open(
        "aes-256-gcm-siv",
        &sym_key,
        &envelope.nonce,
        aad,
        &envelope.aead_ciphertext,
    )
}

/// Format public key hex for [`encode_hex`].
#[must_use]
pub fn format_kem_public_hex(bytes: &[u8]) -> String {
    encode_hex(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestRes = crate::Result<()>;

    #[test]
    fn mlkem_768_and_1024_implicit_rejection_and_hybrid_envelope() -> TestRes {
        let (ek768, dk768, _) =
            generate_kem_keypair("ml-kem-768").map_err(CryptoFailure::into_service_error)?;
        let (mut ct, ss_enc) =
            mlkem_encapsulate("ml-kem-768", &ek768).map_err(CryptoFailure::into_service_error)?;
        let ss_dec = mlkem_decapsulate("ml-kem-768", &dk768, &ct)
            .map_err(CryptoFailure::into_service_error)?;
        assert_eq!(ss_enc.as_slice(), ss_dec.as_slice());

        // FIPS 203 implicit rejection: flipping one bit in valid-length ciphertext yields a
        // different pseudo-random shared secret without exposing an oracle.
        ct[0] ^= 0x01;
        let ss_rejected = mlkem_decapsulate("ml-kem-768", &dk768, &ct)
            .map_err(CryptoFailure::into_service_error)?;
        assert_ne!(ss_enc.as_slice(), ss_rejected.as_slice());

        let (ek1024, dk1024, _) =
            generate_kem_keypair("ml-kem-1024").map_err(CryptoFailure::into_service_error)?;
        let (ct1024, ss1024) =
            mlkem_encapsulate("ml-kem-1024", &ek1024).map_err(CryptoFailure::into_service_error)?;
        let dec1024 = mlkem_decapsulate("ml-kem-1024", &dk1024, &ct1024)
            .map_err(CryptoFailure::into_service_error)?;
        assert_eq!(ss1024.as_slice(), dec1024.as_slice());

        // Hybrid X25519 + ML-KEM-768 roundtrip and tamper rejection.
        let (hybrid_pub, hybrid_sec, _) =
            generate_kem_keypair(HYBRID_PROFILE).map_err(CryptoFailure::into_service_error)?;
        let hybrid_pub_hex = format_kem_public_hex(&hybrid_pub);
        let env = hybrid_kem_seal(&hybrid_pub_hex, b"ctx", b"pq hybrid message")
            .map_err(CryptoFailure::into_service_error)?;
        let pt = hybrid_kem_open(&hybrid_pub_hex, &hybrid_sec, b"ctx", &env)
            .map_err(CryptoFailure::into_service_error)?;
        assert_eq!(pt, b"pq hybrid message");

        let mut tampered_ct = env.clone();
        tampered_ct.kem_ciphertext[0] ^= 0x01;
        assert_eq!(
            hybrid_kem_open(&hybrid_pub_hex, &hybrid_sec, b"ctx", &tampered_ct)
                .err()
                .map(|e| e.kind),
            Some(CryptoErrorKind::WrongKeyOrTamperedTag)
        );
        assert_eq!(
            hybrid_kem_open(&hybrid_pub_hex, &hybrid_sec, b"wrong-ctx", &env)
                .err()
                .map(|e| e.kind),
            Some(CryptoErrorKind::WrongKeyOrTamperedTag)
        );
        let mut tampered_eph = env;
        tampered_eph.ephemeral_pk[0] ^= 0x01;
        assert_eq!(
            hybrid_kem_open(&hybrid_pub_hex, &hybrid_sec, b"ctx", &tampered_eph)
                .err()
                .map(|e| e.kind),
            Some(CryptoErrorKind::WrongKeyOrTamperedTag)
        );
        Ok(())
    }
}

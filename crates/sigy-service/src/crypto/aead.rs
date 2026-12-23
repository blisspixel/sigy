//! Vetted AEAD encryption and atomic verification using `aws-lc-rs`.
//!
//! Supports `aes-256-gcm-siv` (RFC 8452), `aes-256-gcm` (NIST SP 800-38D), and
//! `chacha20-poly1305` (RFC 8439), enforcing strict 12-byte nonces and atomic opening.

use aws_lc_rs::aead::{
    AES_256_GCM, AES_256_GCM_SIV, Aad, Algorithm, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey,
};

use super::{
    CryptoErrorKind, CryptoFailure, MAX_CRYPTO_AAD_BYTES, MAX_CRYPTO_PAYLOAD_BYTES,
    require_operational_profile,
};

const TAG_LEN: usize = 16;
const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;

fn aead_algorithm(profile_id: &str) -> Result<&'static Algorithm, CryptoFailure> {
    let _ = require_operational_profile(profile_id)?;
    match profile_id.trim().to_ascii_lowercase().as_str() {
        "aes-256-gcm-siv" => Ok(&AES_256_GCM_SIV),
        "aes-256-gcm" => Ok(&AES_256_GCM),
        "chacha20-poly1305" => Ok(&CHACHA20_POLY1305),
        _ => Err(CryptoFailure::new(
            CryptoErrorKind::UnsupportedProfile,
            "profile is not an AEAD algorithm",
        )),
    }
}

/// Generate a fresh 32-byte demonstration symmetric AEAD key via OS CSPRNG (`getrandom`).
///
/// # Errors
/// Fails closed if CSPRNG entropy cannot be read.
pub fn generate_aead_key() -> Result<[u8; KEY_LEN], CryptoFailure> {
    let mut key = [0_u8; KEY_LEN];
    getrandom::fill(&mut key)
        .map_err(|_| CryptoFailure::new(CryptoErrorKind::MalformedPayload, "csprng failure"))?;
    Ok(key)
}

/// Generate a fresh 12-byte random AEAD nonce via OS CSPRNG (`getrandom`).
///
/// # Errors
/// Fails closed if CSPRNG entropy cannot be read.
pub fn generate_nonce() -> Result<[u8; NONCE_LEN], CryptoFailure> {
    let mut nonce = [0_u8; NONCE_LEN];
    getrandom::fill(&mut nonce)
        .map_err(|_| CryptoFailure::new(CryptoErrorKind::MalformedPayload, "csprng failure"))?;
    Ok(nonce)
}

/// Returns `true` when `profile_id` requires strictly unique nonces per key (`aes-256-gcm` /
/// `chacha20-poly1305`).
#[must_use]
pub fn requires_unique_nonce(profile_id: &str) -> bool {
    matches!(
        profile_id.trim().to_ascii_lowercase().as_str(),
        "aes-256-gcm" | "chacha20-poly1305"
    )
}

fn validate_key_nonce_aad(
    key: &[u8],
    nonce: &[u8],
    aad: &[u8],
) -> Result<[u8; NONCE_LEN], CryptoFailure> {
    if key.len() != KEY_LEN {
        return Err(CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "AEAD key must be 32 bytes",
        ));
    }
    if aad.len() > MAX_CRYPTO_AAD_BYTES {
        return Err(CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "AAD exceeds maximum length",
        ));
    }
    let arr: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| {
        CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "AEAD nonce must be 12 bytes",
        )
    })?;
    Ok(arr)
}

/// Seal plaintext + optional `aad` under `profile_id` appending the 16-byte authentication tag.
///
/// # Errors
/// Fails closed on unsupported/research profiles or invalid key/nonce/payload sizes.
pub fn aead_seal(
    profile_id: &str,
    key: &[u8],
    nonce: &[u8],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoFailure> {
    let alg = aead_algorithm(profile_id)?;
    let nonce_arr = validate_key_nonce_aad(key, nonce, aad)?;
    if plaintext.len() > MAX_CRYPTO_PAYLOAD_BYTES {
        return Err(CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "plaintext exceeds bounded limit",
        ));
    }
    let unbound = UnboundKey::new(alg, key).map_err(|_| {
        CryptoFailure::new(CryptoErrorKind::MalformedPayload, "invalid AEAD key bytes")
    })?;
    let sealing_key = LessSafeKey::new(unbound);
    let mut in_out = Vec::with_capacity(plaintext.len() + TAG_LEN);
    in_out.extend_from_slice(plaintext);
    sealing_key
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce_arr),
            Aad::from(aad),
            &mut in_out,
        )
        .map_err(|_| {
            CryptoFailure::new(CryptoErrorKind::WrongKeyOrTamperedTag, "AEAD seal failed")
        })?;
    Ok(in_out)
}

/// Atomically verify and open a ciphertext+tag buffer, returning ZERO plaintext on tag/AAD mismatch.
///
/// # Errors
/// Fails closed with [`CryptoErrorKind::WrongKeyOrTamperedTag`] when key, nonce, AAD, or tag
/// fail verification, [`CryptoErrorKind::MalformedPayload`] on truncated/invalid lengths, or
/// [`CryptoErrorKind::UnsupportedProfile`] on unsupported/research profiles.
pub fn aead_open(
    profile_id: &str,
    key: &[u8],
    nonce: &[u8],
    aad: &[u8],
    ciphertext_and_tag: &[u8],
) -> Result<Vec<u8>, CryptoFailure> {
    let alg = aead_algorithm(profile_id)?;
    let nonce_arr = validate_key_nonce_aad(key, nonce, aad)?;
    if ciphertext_and_tag.len() < TAG_LEN
        || ciphertext_and_tag.len() > MAX_CRYPTO_PAYLOAD_BYTES + TAG_LEN
    {
        return Err(CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "ciphertext truncated or exceeds maximum bounds",
        ));
    }
    let unbound = UnboundKey::new(alg, key).map_err(|_| {
        CryptoFailure::new(CryptoErrorKind::MalformedPayload, "invalid AEAD key bytes")
    })?;
    let opening_key = LessSafeKey::new(unbound);
    let mut buf = ciphertext_and_tag.to_vec();
    let pt_len = {
        let pt = opening_key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce_arr),
                Aad::from(aad),
                &mut buf,
            )
            .map_err(|_| {
                CryptoFailure::new(
                    CryptoErrorKind::WrongKeyOrTamperedTag,
                    "AEAD authentication tag verification failed",
                )
            })?;
        pt.len()
    };
    buf.truncate(pt_len);
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{decode_hex, encode_hex};

    type TestRes = crate::Result<()>;

    #[test]
    fn rfc8452_appendix_c2_aes256_gcm_siv_kat_vectors() -> TestRes {
        let key = decode_hex("0100000000000000000000000000000000000000000000000000000000000000")?;
        let nonce = decode_hex("030000000000000000000000")?;

        let c1 = aead_seal("aes-256-gcm-siv", &key, &nonce, b"", b"")
            .map_err(CryptoFailure::into_service_error)?;
        assert_eq!(encode_hex(&c1), "07f5f4169bbf55a8400cd47ea6fd400f");
        assert_eq!(
            aead_open("aes-256-gcm-siv", &key, &nonce, b"", &c1)
                .map_err(CryptoFailure::into_service_error)?
                .as_slice(),
            b""
        );

        let p2 = decode_hex("0100000000000000")?;
        let c2 = aead_seal("aes-256-gcm-siv", &key, &nonce, b"", &p2)
            .map_err(CryptoFailure::into_service_error)?;
        assert_eq!(
            encode_hex(&c2),
            "c2ef328e5c71c83b843122130f7364b761e0b97427e3df28"
        );
        assert_eq!(
            aead_open("aes-256-gcm-siv", &key, &nonce, b"", &c2)
                .map_err(CryptoFailure::into_service_error)?,
            p2
        );
        Ok(())
    }

    #[test]
    fn rfc8439_chacha20_poly1305_and_nist_sp800_38d_kat_vectors() -> TestRes {
        let c20_key =
            decode_hex("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f")?;
        let c20_nonce = decode_hex("070000004041424344454647")?;
        let c20_aad = decode_hex("50515253c0c1c2c3c4c5c6c7")?;
        let c20_pt = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let c20_sealed = aead_seal("chacha20-poly1305", &c20_key, &c20_nonce, &c20_aad, c20_pt)
            .map_err(CryptoFailure::into_service_error)?;
        let expected_c20 = "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d6\
            3dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b36\
            92ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc\
            3ff4def08e4b7a9de576d26586cec64b61161ae10b594f09e26a7e902ecbd0600691";
        assert_eq!(encode_hex(&c20_sealed), expected_c20);
        assert_eq!(
            aead_open(
                "chacha20-poly1305",
                &c20_key,
                &c20_nonce,
                &c20_aad,
                &c20_sealed
            )
            .map_err(CryptoFailure::into_service_error)?,
            c20_pt
        );

        let gcm_key =
            decode_hex("feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308")?;
        let gcm_iv = decode_hex("cafebabefacedbaddecaf888")?;
        let gcm_aad = decode_hex("feedfacedeadbeeffeedfacedeadbeefabaddad2")?;
        let gcm_pt = decode_hex(
            "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a72\
             1c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39",
        )?;
        let gcm_sealed = aead_seal("aes-256-gcm", &gcm_key, &gcm_iv, &gcm_aad, &gcm_pt)
            .map_err(CryptoFailure::into_service_error)?;
        let expected_gcm = "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa\
            8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f66276fc6ece0f4e1768cddf8853bb2d551b";
        assert_eq!(encode_hex(&gcm_sealed), expected_gcm);
        Ok(())
    }

    #[test]
    fn negative_tamper_wrong_key_truncation_and_research_tracker_refusal() -> TestRes {
        let key = generate_aead_key().map_err(CryptoFailure::into_service_error)?;
        let wrong_key = generate_aead_key().map_err(CryptoFailure::into_service_error)?;
        let nonce = generate_nonce().map_err(CryptoFailure::into_service_error)?;
        let sealed = aead_seal(
            "aes-256-gcm-siv",
            &key,
            &nonce,
            b"header",
            b"secret message",
        )
        .map_err(CryptoFailure::into_service_error)?;

        let mut bad_tag = sealed.clone();
        bad_tag[sealed.len() - 1] ^= 0x01;
        assert_eq!(
            aead_open("aes-256-gcm-siv", &key, &nonce, b"header", &bad_tag)
                .err()
                .map(|e| e.kind),
            Some(CryptoErrorKind::WrongKeyOrTamperedTag)
        );
        assert_eq!(
            aead_open("aes-256-gcm-siv", &key, &nonce, b"tampered", &sealed)
                .err()
                .map(|e| e.kind),
            Some(CryptoErrorKind::WrongKeyOrTamperedTag)
        );
        assert_eq!(
            aead_open("aes-256-gcm-siv", &wrong_key, &nonce, b"header", &sealed)
                .err()
                .map(|e| e.kind),
            Some(CryptoErrorKind::WrongKeyOrTamperedTag)
        );
        assert_eq!(
            aead_open("aes-256-gcm-siv", &key, &nonce, b"header", &sealed[..10])
                .err()
                .map(|e| e.kind),
            Some(CryptoErrorKind::MalformedPayload)
        );
        assert_eq!(
            aead_seal("hqc-draft", &key, &nonce, b"", b"hi")
                .err()
                .map(|e| e.kind),
            Some(CryptoErrorKind::UnsupportedProfile)
        );
        Ok(())
    }
}

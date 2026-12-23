//! Demonstration digital signatures across classical (`Ed25519`) and finalized NIST
//! post-quantum standards (`FIPS 204` `ML-DSA-65`/`87` and `FIPS 205` `SLH-DSA-SHA2-128f`/`128s`).

use aws_lc_rs::{
    rand::SystemRandom,
    signature::{
        ED25519, Ed25519KeyPair, KeyPair, ML_DSA_65, ML_DSA_65_SIGNING, ML_DSA_87,
        ML_DSA_87_SIGNING, PqdsaKeyPair, UnparsedPublicKey,
    },
};
use slh_dsa::{
    ParameterSet, Sha2_128f, Sha2_128s, Signature as SlhSignature, SigningKey as SlhSigningKey,
    VerifyingKey as SlhVerifyingKey,
    signature::{Keypair as _, Verifier as _},
};

use super::{
    CryptoErrorKind, CryptoFailure, MAX_CRYPTO_PAYLOAD_BYTES, SecretKeyBytes,
    require_operational_profile,
};
use crate::recognition::sha256_hex;

/// Generate a demonstration signing keypair without revealing secret bytes in public views.
///
/// # Errors
/// Fails closed on unsupported/research profiles or CSPRNG/key-generation failures.
pub fn generate_signing_keypair(
    algorithm: &str,
) -> Result<(Vec<u8>, SecretKeyBytes, String), CryptoFailure> {
    let _ = require_operational_profile(algorithm)?;
    match algorithm.trim().to_ascii_lowercase().as_str() {
        "ed25519" => {
            let rng = SystemRandom::new();
            let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| {
                CryptoFailure::new(CryptoErrorKind::MalformedPayload, "ed25519 keygen failed")
            })?;
            let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| {
                CryptoFailure::new(CryptoErrorKind::MalformedPayload, "ed25519 parse failed")
            })?;
            let pub_bytes = pair.public_key().as_ref().to_vec();
            let fp = sha256_hex(&pub_bytes);
            Ok((
                pub_bytes,
                SecretKeyBytes::from_vec(pkcs8.as_ref().to_vec()),
                fp,
            ))
        }
        "ml-dsa-65" => generate_pqdsa(&ML_DSA_65_SIGNING),
        "ml-dsa-87" => generate_pqdsa(&ML_DSA_87_SIGNING),
        "slh-dsa-sha2-128f" => generate_slhdsa::<Sha2_128f>(),
        "slh-dsa-sha2-128s" => generate_slhdsa::<Sha2_128s>(),
        _ => Err(CryptoFailure::new(
            CryptoErrorKind::UnsupportedProfile,
            "profile is not a signature algorithm",
        )),
    }
}

fn generate_slhdsa<P: ParameterSet>() -> Result<(Vec<u8>, SecretKeyBytes, String), CryptoFailure> {
    let mut seed = [0_u8; 48];
    getrandom::fill(&mut seed).map_err(|_| {
        CryptoFailure::new(CryptoErrorKind::MalformedPayload, "slh-dsa csprng failure")
    })?;
    let sk = SlhSigningKey::<P>::slh_keygen_internal(&seed[..16], &seed[16..32], &seed[32..48]);
    let pub_bytes = sk.verifying_key().to_bytes().to_vec();
    let fp = sha256_hex(&pub_bytes);
    Ok((
        pub_bytes,
        SecretKeyBytes::from_vec(sk.to_bytes().to_vec()),
        fp,
    ))
}

fn generate_pqdsa(
    alg: &'static aws_lc_rs::signature::PqdsaSigningAlgorithm,
) -> Result<(Vec<u8>, SecretKeyBytes, String), CryptoFailure> {
    let pair = PqdsaKeyPair::generate(alg).map_err(|_| {
        CryptoFailure::new(CryptoErrorKind::MalformedPayload, "ML-DSA keygen failed")
    })?;
    let pkcs8 = pair.to_pkcs8v1().map_err(|_| {
        CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "ML-DSA pkcs8 encode failed",
        )
    })?;
    let pub_bytes = pair.public_key().as_ref().to_vec();
    let fp = sha256_hex(&pub_bytes);
    Ok((
        pub_bytes,
        SecretKeyBytes::from_vec(pkcs8.as_ref().to_vec()),
        fp,
    ))
}

/// Sign `message` with a stored demonstration signing key.
///
/// # Errors
/// Fails closed if `message` exceeds payload limits, `algorithm` is unsupported, or key parsing fails.
pub fn sign_message(
    algorithm: &str,
    secret_key: &SecretKeyBytes,
    message: &[u8],
) -> Result<Vec<u8>, CryptoFailure> {
    let _ = require_operational_profile(algorithm)?;
    if message.len() > MAX_CRYPTO_PAYLOAD_BYTES {
        return Err(CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "signed message exceeds bounded limit",
        ));
    }
    match algorithm.trim().to_ascii_lowercase().as_str() {
        "ed25519" => {
            let pair = Ed25519KeyPair::from_pkcs8(secret_key.as_slice()).map_err(|_| {
                CryptoFailure::new(CryptoErrorKind::MalformedPayload, "invalid ed25519 pkcs8")
            })?;
            Ok(pair.sign(message).as_ref().to_vec())
        }
        "ml-dsa-65" => sign_pqdsa(&ML_DSA_65_SIGNING, 3_309, secret_key, message),
        "ml-dsa-87" => sign_pqdsa(&ML_DSA_87_SIGNING, 4_627, secret_key, message),
        "slh-dsa-sha2-128f" => sign_slhdsa::<Sha2_128f>(secret_key, message),
        "slh-dsa-sha2-128s" => sign_slhdsa::<Sha2_128s>(secret_key, message),
        _ => Err(CryptoFailure::new(
            CryptoErrorKind::UnsupportedProfile,
            "profile is not a signature algorithm",
        )),
    }
}

fn sign_slhdsa<P: ParameterSet>(
    secret_key: &SecretKeyBytes,
    message: &[u8],
) -> Result<Vec<u8>, CryptoFailure>
where
    SlhSigningKey<P>: for<'a> TryFrom<&'a [u8]>,
{
    let sk = SlhSigningKey::<P>::try_from(secret_key.as_slice()).map_err(|_| {
        CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "invalid slh-dsa secret key",
        )
    })?;
    let mut opt_rand = [0_u8; 16];
    getrandom::fill(&mut opt_rand)
        .map_err(|_| CryptoFailure::new(CryptoErrorKind::MalformedPayload, "csprng failure"))?;
    let sig = sk
        .try_sign_with_context(message, &[], Some(&opt_rand))
        .map_err(|_| {
            CryptoFailure::new(CryptoErrorKind::MalformedPayload, "slh-dsa sign failed")
        })?;
    Ok(sig.to_bytes().to_vec())
}

fn sign_pqdsa(
    alg: &'static aws_lc_rs::signature::PqdsaSigningAlgorithm,
    max_sig_len: usize,
    secret_key: &SecretKeyBytes,
    message: &[u8],
) -> Result<Vec<u8>, CryptoFailure> {
    let pair = PqdsaKeyPair::from_pkcs8(alg, secret_key.as_slice()).map_err(|_| {
        CryptoFailure::new(CryptoErrorKind::MalformedPayload, "invalid ML-DSA pkcs8")
    })?;
    let mut sig = vec![0_u8; max_sig_len];
    let len = pair
        .sign(message, &mut sig)
        .map_err(|_| CryptoFailure::new(CryptoErrorKind::MalformedPayload, "ML-DSA sign failed"))?;
    sig.truncate(len);
    Ok(sig)
}

/// Independently verify a demonstration signature over `message` against `public_key`.
///
/// # Errors
/// Fails closed on tampered signature/message/wrong key (`WrongKeyOrTamperedTag`) or bad profile.
pub fn verify_signature(
    algorithm: &str,
    public_key: &[u8],
    message: &[u8],
    signature: &[u8],
) -> Result<(), CryptoFailure> {
    let _ = require_operational_profile(algorithm)?;
    match algorithm.trim().to_ascii_lowercase().as_str() {
        "ed25519" => UnparsedPublicKey::new(&ED25519, public_key)
            .verify(message, signature)
            .map_err(|_| {
                CryptoFailure::new(
                    CryptoErrorKind::WrongKeyOrTamperedTag,
                    "ed25519 signature verification failed",
                )
            }),
        "ml-dsa-65" => UnparsedPublicKey::new(&ML_DSA_65, public_key)
            .verify(message, signature)
            .map_err(|_| {
                CryptoFailure::new(
                    CryptoErrorKind::WrongKeyOrTamperedTag,
                    "ML-DSA-65 signature verification failed",
                )
            }),
        "ml-dsa-87" => UnparsedPublicKey::new(&ML_DSA_87, public_key)
            .verify(message, signature)
            .map_err(|_| {
                CryptoFailure::new(
                    CryptoErrorKind::WrongKeyOrTamperedTag,
                    "ML-DSA-87 signature verification failed",
                )
            }),
        "slh-dsa-sha2-128f" => verify_slhdsa::<Sha2_128f>(public_key, message, signature),
        "slh-dsa-sha2-128s" => verify_slhdsa::<Sha2_128s>(public_key, message, signature),
        _ => Err(CryptoFailure::new(
            CryptoErrorKind::UnsupportedProfile,
            "profile is not a signature algorithm",
        )),
    }
}

fn verify_slhdsa<P: ParameterSet>(
    public_key: &[u8],
    message: &[u8],
    signature: &[u8],
) -> Result<(), CryptoFailure>
where
    SlhVerifyingKey<P>: for<'a> TryFrom<&'a [u8]>,
    SlhSignature<P>: for<'a> TryFrom<&'a [u8]>,
{
    let vk = SlhVerifyingKey::<P>::try_from(public_key).map_err(|_| {
        CryptoFailure::new(
            CryptoErrorKind::MalformedPayload,
            "invalid slh-dsa public key",
        )
    })?;
    let sig = SlhSignature::<P>::try_from(signature).map_err(|_| {
        CryptoFailure::new(
            CryptoErrorKind::WrongKeyOrTamperedTag,
            "malformed slh-dsa signature",
        )
    })?;
    vk.verify(message, &sig).map_err(|_| {
        CryptoFailure::new(
            CryptoErrorKind::WrongKeyOrTamperedTag,
            "SLH-DSA signature verification failed",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestRes = crate::Result<()>;

    #[test]
    fn pq_and_classical_signatures_verify_and_reject_tampering() -> TestRes {
        for alg in [
            "ed25519",
            "ml-dsa-65",
            "ml-dsa-87",
            "slh-dsa-sha2-128f",
            "slh-dsa-sha2-128s",
        ] {
            let (pk, sk, _) =
                generate_signing_keypair(alg).map_err(CryptoFailure::into_service_error)?;
            let mut sig = sign_message(alg, &sk, b"authentic payload")
                .map_err(CryptoFailure::into_service_error)?;
            verify_signature(alg, &pk, b"authentic payload", &sig)
                .map_err(CryptoFailure::into_service_error)?;
            assert_eq!(
                verify_signature(alg, &pk, b"altered payload", &sig)
                    .err()
                    .map(|e| e.kind),
                Some(CryptoErrorKind::WrongKeyOrTamperedTag)
            );
            sig[0] ^= 0x01;
            assert_eq!(
                verify_signature(alg, &pk, b"authentic payload", &sig)
                    .err()
                    .map(|e| e.kind),
                Some(CryptoErrorKind::WrongKeyOrTamperedTag)
            );
        }
        assert_eq!(
            generate_signing_keypair("fn-dsa-fips206-draft")
                .err()
                .map(|e| e.kind),
            Some(CryptoErrorKind::UnsupportedProfile)
        );
        Ok(())
    }
}

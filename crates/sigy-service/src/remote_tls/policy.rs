//! Explicit key-exchange vs peer-authentication policy and offline qualification harness.
//!
//! Keeps TLS 1.3 hybrid key exchange separate from X.509 certificate authentication and
//! reports pinned provider capabilities honestly without weakening strict KEX defaults.

use std::{collections::BTreeSet, path::PathBuf, sync::Arc};

use serde::{Deserialize, Serialize};
use tokio_rustls::rustls::{
    CertificateError, ClientConfig, DistinguishedName, Error as RustlsError, NamedGroup,
    RootCertStore, ServerConfig, SignatureScheme,
    client::{
        WebPkiServerVerifier,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::{CryptoProvider, aws_lc_rs},
    pki_types::{CertificateDer, CertificateRevocationListDer, ServerName, UnixTime},
    server::{
        WebPkiClientVerifier,
        danger::{ClientCertVerified, ClientCertVerifier},
    },
    version::TLS13,
};

use super::{
    REMOTE_CONTROL_ALPN, RemoteTlsClientConfig, RemoteTlsServerConfig,
    x509_inspect::{
        CertSignatureFamily, InspectedCertificate, PeerAuthSummary, inspect_certificate_der,
        inspect_certificate_der_with_public_key, normalize_serial_hex, summarize_chain,
    },
};

const HIGH_ASSURANCE_PQ_SCHEMES: &[SignatureScheme] =
    &[SignatureScheme::ML_DSA_87, SignatureScheme::ML_DSA_65];

/// Explicit TLS 1.3 key-exchange policy, separate from certificate authentication.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyExchangePolicy {
    /// Strict RFC 10024 hybrid key exchange (`X25519MLKEM768` only).
    #[default]
    StrictX25519MlKem768,
    /// Strict CNSA 2.0 hybrid key exchange (`secp384r1MLKEM1024` only).
    StrictSecP384r1MlKem1024,
    /// Explicit opt-out permitting classical TLS 1.3 key exchange alongside `X25519MLKEM768`.
    AllowClassicalFallback,
}

/// Explicit peer certificate authentication profile, independent of TLS key exchange.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerAuthProfile {
    /// Preserves existing verified X.509 mTLS behavior (classical or PQ certificates allowed).
    #[default]
    ClassicalVerified,
    /// Fail-closed high-assurance post-quantum peer authentication requiring verified
    /// FIPS 204 `ML-DSA-65`/`ML-DSA-87` (or provider-supported RFC 10073 composite) leaf
    /// and intermediate certificates plus PQ TLS 1.3 `CertificateVerify` proof-of-possession.
    PqAuthRequired,
    /// Fail-closed RFC 10073 composite authentication profile. Fails closed honestly against
    /// the pinned `rustls`/`rustls-webpki`/`aws-lc-rs` stack until native composite X.509
    /// and TLS verification is supported upstream.
    Rfc10073CompositeRequired,
}

/// Combined remote mTLS policy separating key exchange, peer authentication, and revocation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteTlsPolicy {
    pub key_exchange: KeyExchangePolicy,
    pub peer_auth: PeerAuthProfile,
    pub revoked_serials: Vec<String>,
    pub crl_paths: Vec<PathBuf>,
}

/// Explicit support status for a cryptographic capability in the pinned TLS/X.509 provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityStatus {
    Supported,
    Unsupported,
}

impl CapabilityStatus {
    /// Returns true when the capability is supported natively by the pinned provider.
    #[must_use]
    pub const fn is_supported(self) -> bool {
        matches!(self, Self::Supported)
    }

    const fn from_bool(supported: bool) -> Self {
        if supported {
            Self::Supported
        } else {
            Self::Unsupported
        }
    }
}

/// Factual capability inventory derived directly from the pinned `rustls`/`aws-lc-rs` provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderCapabilities {
    pub provider_name: String,
    pub tls13_only_enforced: bool,
    pub default_kx_groups: Vec<String>,
    pub available_kx_groups: Vec<String>,
    pub x25519_mlkem768: CapabilityStatus,
    pub secp384r1_mlkem1024: CapabilityStatus,
    pub supported_tls_signature_schemes: Vec<String>,
    pub ml_dsa_44: CapabilityStatus,
    pub ml_dsa_65: CapabilityStatus,
    pub ml_dsa_87: CapabilityStatus,
    pub rfc10073_composite: CapabilityStatus,
    pub slh_dsa_x509: CapabilityStatus,
    pub crl_revocation: CapabilityStatus,
    pub fips_validated_module: bool,
}

/// Typed fail-closed errors for peer authentication policy and offline qualification.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PeerAuthError {
    #[error("empty certificate chain")]
    EmptyCertificateChain,
    #[error("malformed X.509 certificate at chain index {index}: {reason}")]
    MalformedCertificate { index: usize, reason: String },
    #[error(
        "certificate at chain index {index} is expired (not_after={not_after_unix}, now={now_unix})"
    )]
    CertificateExpired {
        index: usize,
        not_after_unix: i64,
        now_unix: i64,
    },
    #[error(
        "certificate at chain index {index} is not yet valid (not_before={not_before_unix}, now={now_unix})"
    )]
    CertificateNotYetValid {
        index: usize,
        not_before_unix: i64,
        now_unix: i64,
    },
    #[error("certificate serial {serial_hex} at chain index {index} is revoked by deny-list")]
    RevokedSerial { index: usize, serial_hex: String },
    #[error("certificate is revoked by CRL: {detail}")]
    RevokedByCrl { detail: String },
    #[error("classical-only certificate ({oid}) at chain index {index} refused by {profile:?}")]
    ClassicalAuthRefused {
        index: usize,
        oid: String,
        profile: PeerAuthProfile,
    },
    #[error(
        "missing required post-quantum or composite component at chain index {index}: {detail}"
    )]
    MissingRequiredComponent { index: usize, detail: String },
    #[error(
        "algorithm {oid} ({family:?}) at chain index {index} is unsupported by pinned TLS/X.509 provider: {detail}"
    )]
    UnsupportedProviderAlgorithm {
        index: usize,
        oid: String,
        family: CertSignatureFamily,
        detail: String,
    },
    #[error("proof-of-possession missing or rejected: {detail}")]
    ProofOfPossessionFailed { detail: String },
    #[error("trust path or identity verification failed: {detail}")]
    UntrustedChain { detail: String },
    #[error("invalid TLS credential, trust store, or policy configuration: {detail}")]
    InvalidConfig { detail: String },
}

/// Role under which an offline certificate chain is qualified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerAuthRole<'a> {
    Server { dns_name: &'a str },
    Client,
}

/// Proof-of-possession material evaluated during offline qualification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofOfPossessionInput<'a> {
    Missing,
    Tls13Signature {
        message: &'a [u8],
        scheme: SignatureScheme,
        signature: &'a [u8],
    },
}

/// Offline qualification request for a peer certificate chain, roots, revocation inputs, and proof of possession.
#[derive(Debug, Clone, Copy)]
pub struct OfflinePeerAuthInput<'a> {
    pub role: PeerAuthRole<'a>,
    pub profile: PeerAuthProfile,
    pub end_entity: &'a CertificateDer<'a>,
    pub intermediates: &'a [CertificateDer<'a>],
    pub trust_roots: &'a [CertificateDer<'a>],
    pub crls: &'a [CertificateRevocationListDer<'a>],
    pub revoked_serials: &'a [String],
    pub now: UnixTime,
    pub proof_of_possession: ProofOfPossessionInput<'a>,
}

/// Structured offline qualification receipt separating KEX posture from peer auth posture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerAuthQualificationReceipt {
    pub profile: PeerAuthProfile,
    pub key_exchange_separate: bool,
    pub summary: PeerAuthSummary,
    pub leaf: InspectedCertificate,
    pub intermediates: Vec<InspectedCertificate>,
    pub trust_root_count: usize,
    pub crl_count: usize,
    pub provider: ProviderCapabilities,
}

/// Query the live pinned `rustls`/`rustls-webpki`/`aws-lc-rs` provider for its exact capabilities.
#[must_use]
pub fn provider_capabilities() -> ProviderCapabilities {
    let default_provider = aws_lc_rs::default_provider();
    let default_kx_groups: Vec<String> = default_provider
        .kx_groups
        .iter()
        .map(|g| format!("{:?}", g.name()))
        .collect();
    let available_kx_groups: Vec<String> = aws_lc_rs::ALL_KX_GROUPS
        .iter()
        .map(|g| format!("{:?}", g.name()))
        .collect();
    let schemes = default_provider
        .signature_verification_algorithms
        .supported_schemes();
    let supported_tls_signature_schemes: Vec<String> =
        schemes.iter().map(|s| format!("{s:?}")).collect();

    ProviderCapabilities {
        provider_name: "rustls-aws-lc-rs".to_owned(),
        tls13_only_enforced: true,
        default_kx_groups,
        available_kx_groups,
        x25519_mlkem768: CapabilityStatus::from_bool(
            aws_lc_rs::ALL_KX_GROUPS
                .iter()
                .any(|g| g.name() == NamedGroup::X25519MLKEM768),
        ),
        secp384r1_mlkem1024: CapabilityStatus::from_bool(
            aws_lc_rs::ALL_KX_GROUPS
                .iter()
                .any(|g| g.name() == NamedGroup::secp384r1MLKEM1024),
        ),
        supported_tls_signature_schemes,
        ml_dsa_44: CapabilityStatus::from_bool(schemes.contains(&SignatureScheme::ML_DSA_44)),
        ml_dsa_65: CapabilityStatus::from_bool(schemes.contains(&SignatureScheme::ML_DSA_65)),
        ml_dsa_87: CapabilityStatus::from_bool(schemes.contains(&SignatureScheme::ML_DSA_87)),
        // Pinned rustls 0.23.49 / rustls-webpki 0.103.17 / aws-lc-rs 1.20.0 do not
        // define RFC 10073 composite or FIPS 205 SLH-DSA X.509/TLS verification algorithms.
        rfc10073_composite: CapabilityStatus::Unsupported,
        slh_dsa_x509: CapabilityStatus::Unsupported,
        crl_revocation: CapabilityStatus::Supported,
        fips_validated_module: default_provider.fips(),
    }
}

/// Build an `aws-lc-rs` [`CryptoProvider`] enforcing the requested [`KeyExchangePolicy`].
///
/// # Errors
/// Fails closed if the requested hybrid key-exchange group is unavailable in the provider.
pub fn build_crypto_provider_for_policy(
    policy: KeyExchangePolicy,
) -> std::result::Result<CryptoProvider, PeerAuthError> {
    let mut provider = aws_lc_rs::default_provider();
    match policy {
        KeyExchangePolicy::StrictX25519MlKem768 => {
            if !provider
                .kx_groups
                .iter()
                .any(|g| g.name() == NamedGroup::X25519MLKEM768)
            {
                return Err(PeerAuthError::InvalidConfig {
                    detail: "TLS provider lacks RFC 10024 X25519MLKEM768".to_owned(),
                });
            }
            provider
                .kx_groups
                .retain(|g| g.name() == NamedGroup::X25519MLKEM768);
        }
        KeyExchangePolicy::StrictSecP384r1MlKem1024 => {
            let Some(group) = aws_lc_rs::ALL_KX_GROUPS
                .iter()
                .copied()
                .find(|g| g.name() == NamedGroup::secp384r1MLKEM1024)
            else {
                return Err(PeerAuthError::InvalidConfig {
                    detail: "TLS provider lacks CNSA 2.0 secp384r1MLKEM1024".to_owned(),
                });
            };
            provider.kx_groups = vec![group];
        }
        KeyExchangePolicy::AllowClassicalFallback => {
            if !provider
                .kx_groups
                .iter()
                .any(|g| g.name() == NamedGroup::X25519MLKEM768)
            {
                return Err(PeerAuthError::InvalidConfig {
                    detail: "TLS provider lacks RFC 10024 X25519MLKEM768".to_owned(),
                });
            }
        }
    }
    Ok(provider)
}

/// Build a TLS 1.3-only `ServerConfig` enforcing both [`KeyExchangePolicy`] and [`PeerAuthProfile`].
///
/// # Errors
/// Fails closed with a typed [`PeerAuthError`] if credentials, roots, CRLs, deny-list serials,
/// or the requested authentication profile cannot be satisfied by the pinned provider.
pub fn build_server_config_with_policy(
    cfg: &RemoteTlsServerConfig,
    policy: &RemoteTlsPolicy,
) -> std::result::Result<ServerConfig, PeerAuthError> {
    validate_profile_provider_readiness(policy.peer_auth)?;
    let provider = Arc::new(build_crypto_provider_for_policy(policy.key_exchange)?);
    let certs = super::load_certificates(&cfg.cert_chain_path).map_err(|err| {
        PeerAuthError::InvalidConfig {
            detail: err.to_string(),
        }
    })?;
    let key = super::load_private_key(&cfg.private_key_path).map_err(|err| {
        PeerAuthError::InvalidConfig {
            detail: err.to_string(),
        }
    })?;
    let client_roots = super::load_root_store(&cfg.client_ca_path).map_err(|err| {
        PeerAuthError::InvalidConfig {
            detail: err.to_string(),
        }
    })?;
    let crls = load_crls(&policy.crl_paths)?;
    let revoked_serials = normalize_serial_set(&policy.revoked_serials)?;
    if policy.peer_auth != PeerAuthProfile::ClassicalVerified {
        let now = UnixTime::now();
        let (leaf, intermediates) = certs
            .split_first()
            .ok_or(PeerAuthError::EmptyCertificateChain)?;
        let _ =
            inspect_and_check_chain(leaf, intermediates, now, policy.peer_auth, &revoked_serials)?;
    }

    let verifier = build_policy_client_verifier(
        Arc::new(client_roots),
        Arc::clone(&provider),
        policy.peer_auth,
        revoked_serials,
        crls,
    )?;
    let mut server = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])
        .map_err(|err| PeerAuthError::InvalidConfig {
            detail: format!("TLS 1.3 server initialization failed: {err}"),
        })?
        .with_client_cert_verifier(verifier)
        .with_single_cert(certs, key)
        .map_err(|err| PeerAuthError::InvalidConfig {
            detail: format!("invalid remote mTLS server certificate or key: {err}"),
        })?;
    server.alpn_protocols = vec![REMOTE_CONTROL_ALPN.to_vec()];
    Ok(server)
}

/// Build a TLS 1.3-only `ClientConfig` enforcing both [`KeyExchangePolicy`] and [`PeerAuthProfile`].
///
/// # Errors
/// Fails closed with a typed [`PeerAuthError`] if credentials, roots, CRLs, deny-list serials,
/// or the requested authentication profile cannot be satisfied by the pinned provider.
pub fn build_client_config_with_policy(
    cfg: &RemoteTlsClientConfig,
    policy: &RemoteTlsPolicy,
) -> std::result::Result<ClientConfig, PeerAuthError> {
    validate_profile_provider_readiness(policy.peer_auth)?;
    let provider = Arc::new(build_crypto_provider_for_policy(policy.key_exchange)?);
    let roots =
        super::load_root_store(&cfg.ca_cert_path).map_err(|err| PeerAuthError::InvalidConfig {
            detail: err.to_string(),
        })?;
    let client_certs = super::load_certificates(&cfg.client_cert_path).map_err(|err| {
        PeerAuthError::InvalidConfig {
            detail: err.to_string(),
        }
    })?;
    let client_key = super::load_private_key(&cfg.client_key_path).map_err(|err| {
        PeerAuthError::InvalidConfig {
            detail: err.to_string(),
        }
    })?;
    let crls = load_crls(&policy.crl_paths)?;
    let revoked_serials = normalize_serial_set(&policy.revoked_serials)?;
    if policy.peer_auth != PeerAuthProfile::ClassicalVerified {
        let now = UnixTime::now();
        let (leaf, intermediates) = client_certs
            .split_first()
            .ok_or(PeerAuthError::EmptyCertificateChain)?;
        let _ =
            inspect_and_check_chain(leaf, intermediates, now, policy.peer_auth, &revoked_serials)?;
    }

    let verifier = build_policy_server_verifier(
        Arc::new(roots),
        Arc::clone(&provider),
        policy.peer_auth,
        revoked_serials,
        crls,
    )?;
    let mut client = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])
        .map_err(|err| PeerAuthError::InvalidConfig {
            detail: format!("TLS 1.3 client initialization failed: {err}"),
        })?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(client_certs, client_key)
        .map_err(|err| PeerAuthError::InvalidConfig {
            detail: format!("invalid remote mTLS client certificate or key: {err}"),
        })?;
    client.alpn_protocols = vec![REMOTE_CONTROL_ALPN.to_vec()];
    Ok(client)
}

/// Qualify a peer certificate chain offline against trust roots, CRLs, serial deny-lists,
/// validity timestamps, [`PeerAuthProfile`], and TLS 1.3 proof-of-possession.
///
/// # Errors
/// Returns a typed [`PeerAuthError`] explaining the exact failure class without falling back
/// to classical authentication or silently ignoring unsupported algorithms.
pub fn qualify_peer_auth_offline(
    input: &OfflinePeerAuthInput<'_>,
) -> std::result::Result<PeerAuthQualificationReceipt, PeerAuthError> {
    let provider_caps = provider_capabilities();
    let revoked_serials = normalize_serial_set(input.revoked_serials)?;
    let inspected = inspect_and_check_chain(
        input.end_entity,
        input.intermediates,
        input.now,
        input.profile,
        &revoked_serials,
    )?;
    validate_profile_provider_readiness(input.profile)?;

    let mut root_store = RootCertStore::empty();
    let owned_roots: Vec<CertificateDer<'static>> = input
        .trust_roots
        .iter()
        .map(|cert| cert.clone().into_owned())
        .collect();
    let (added, _) = root_store.add_parsable_certificates(owned_roots);
    if added == 0 {
        return Err(PeerAuthError::InvalidConfig {
            detail: "empty trust root bundle".to_owned(),
        });
    }
    let owned_crls: Vec<CertificateRevocationListDer<'static>> = input
        .crls
        .iter()
        .map(|crl| CertificateRevocationListDer::from(crl.as_ref().to_vec()))
        .collect();
    let provider = Arc::new(aws_lc_rs::default_provider());
    let (leaf_inspected, leaf_pub_key) =
        inspect_certificate_der_with_public_key(input.end_entity.as_ref()).map_err(|err| {
            PeerAuthError::MalformedCertificate {
                index: 0,
                reason: err.to_string(),
            }
        })?;
    let pop_verified = verify_chain_and_pop_offline(
        input,
        Arc::new(root_store),
        provider,
        owned_crls,
        &leaf_inspected,
        &leaf_pub_key,
    )?;

    let summary =
        summarize_chain(&inspected, pop_verified).ok_or(PeerAuthError::EmptyCertificateChain)?;
    let (leaf, intermediates) = inspected
        .split_first()
        .ok_or(PeerAuthError::EmptyCertificateChain)?;

    Ok(PeerAuthQualificationReceipt {
        profile: input.profile,
        key_exchange_separate: true,
        summary,
        leaf: leaf.clone(),
        intermediates: intermediates.to_vec(),
        trust_root_count: added,
        crl_count: input.crls.len(),
        provider: provider_caps,
    })
}

fn verify_chain_and_pop_offline(
    input: &OfflinePeerAuthInput<'_>,
    roots: Arc<RootCertStore>,
    provider: Arc<CryptoProvider>,
    crls: Vec<CertificateRevocationListDer<'static>>,
    leaf_inspected: &InspectedCertificate,
    leaf_pub_key: &[u8],
) -> std::result::Result<bool, PeerAuthError> {
    match input.role {
        PeerAuthRole::Server { dns_name } => {
            let server_name = ServerName::try_from(dns_name.to_owned()).map_err(|_| {
                PeerAuthError::InvalidConfig {
                    detail: format!("invalid server name: {dns_name}"),
                }
            })?;
            let mut builder = WebPkiServerVerifier::builder_with_provider(roots, provider);
            if !crls.is_empty() {
                builder = builder.with_crls(crls).enforce_revocation_expiration();
            }
            let verifier = builder
                .build()
                .map_err(|err| PeerAuthError::InvalidConfig {
                    detail: format!("server verifier build failed: {err}"),
                })?;
            verifier
                .verify_server_cert(
                    input.end_entity,
                    input.intermediates,
                    &server_name,
                    &[],
                    input.now,
                )
                .map_err(|err| map_rustls_cert_error(&err))?;
            verify_offline_pop(input, leaf_inspected, leaf_pub_key)
        }
        PeerAuthRole::Client => {
            let mut builder = WebPkiClientVerifier::builder_with_provider(roots, provider);
            if !crls.is_empty() {
                builder = builder.with_crls(crls).enforce_revocation_expiration();
            }
            let verifier = builder
                .build()
                .map_err(|err| PeerAuthError::InvalidConfig {
                    detail: format!("client verifier build failed: {err}"),
                })?;
            verifier
                .verify_client_cert(input.end_entity, input.intermediates, input.now)
                .map_err(|err| map_rustls_cert_error(&err))?;
            verify_offline_pop(input, leaf_inspected, leaf_pub_key)
        }
    }
}

fn verify_offline_pop(
    input: &OfflinePeerAuthInput<'_>,
    leaf_inspected: &InspectedCertificate,
    leaf_pub_key: &[u8],
) -> std::result::Result<bool, PeerAuthError> {
    match input.proof_of_possession {
        ProofOfPossessionInput::Missing => {
            if input.profile == PeerAuthProfile::ClassicalVerified {
                Ok(false)
            } else {
                Err(PeerAuthError::ProofOfPossessionFailed {
                    detail: "post-quantum authentication profile requires verified TLS 1.3 proof-of-possession".to_owned(),
                })
            }
        }
        ProofOfPossessionInput::Tls13Signature {
            message,
            scheme,
            signature,
        } => {
            if !is_scheme_allowed_for_profile(scheme, input.profile) {
                return Err(PeerAuthError::ProofOfPossessionFailed {
                    detail: format!(
                        "signature scheme {scheme:?} is not permitted under {:?}",
                        input.profile
                    ),
                });
            }
            let alg = verification_algorithm_for_leaf(scheme, leaf_inspected)?;
            ::aws_lc_rs::signature::UnparsedPublicKey::new(alg, leaf_pub_key)
                .verify(message, signature)
                .map_err(|_| PeerAuthError::ProofOfPossessionFailed {
                    detail: format!(
                        "TLS 1.3 proof-of-possession signature verification failed for {scheme:?}"
                    ),
                })?;
            Ok(true)
        }
    }
}

fn verification_algorithm_for_leaf(
    scheme: SignatureScheme,
    leaf: &InspectedCertificate,
) -> std::result::Result<&'static dyn ::aws_lc_rs::signature::VerificationAlgorithm, PeerAuthError>
{
    match (scheme, leaf.spki_family, leaf.spki_curve_oid.as_deref()) {
        (SignatureScheme::ML_DSA_87, CertSignatureFamily::MlDsa87, _) => {
            Ok(&::aws_lc_rs::signature::ML_DSA_87)
        }
        (SignatureScheme::ML_DSA_65, CertSignatureFamily::MlDsa65, _) => {
            Ok(&::aws_lc_rs::signature::ML_DSA_65)
        }
        (SignatureScheme::ML_DSA_44, CertSignatureFamily::MlDsa44, _) => {
            Ok(&::aws_lc_rs::signature::ML_DSA_44)
        }
        (
            SignatureScheme::ECDSA_NISTP256_SHA256,
            CertSignatureFamily::ClassicalEcPublicKey,
            Some("1.2.840.10045.3.1.7"),
        ) => Ok(&::aws_lc_rs::signature::ECDSA_P256_SHA256_ASN1),
        (
            SignatureScheme::ECDSA_NISTP384_SHA384,
            CertSignatureFamily::ClassicalEcPublicKey,
            Some("1.3.132.0.34"),
        ) => Ok(&::aws_lc_rs::signature::ECDSA_P384_SHA384_ASN1),
        (
            SignatureScheme::ECDSA_NISTP521_SHA512,
            CertSignatureFamily::ClassicalEcPublicKey,
            Some("1.3.132.0.35"),
        ) => Ok(&::aws_lc_rs::signature::ECDSA_P521_SHA512_ASN1),
        (SignatureScheme::ED25519, CertSignatureFamily::ClassicalEd25519, _) => {
            Ok(&::aws_lc_rs::signature::ED25519)
        }
        (SignatureScheme::RSA_PSS_SHA256, CertSignatureFamily::ClassicalRsaPublicKey, _) => {
            Ok(&::aws_lc_rs::signature::RSA_PSS_2048_8192_SHA256)
        }
        (SignatureScheme::RSA_PSS_SHA384, CertSignatureFamily::ClassicalRsaPublicKey, _) => {
            Ok(&::aws_lc_rs::signature::RSA_PSS_2048_8192_SHA384)
        }
        (SignatureScheme::RSA_PSS_SHA512, CertSignatureFamily::ClassicalRsaPublicKey, _) => {
            Ok(&::aws_lc_rs::signature::RSA_PSS_2048_8192_SHA512)
        }
        (SignatureScheme::RSA_PKCS1_SHA256, CertSignatureFamily::ClassicalRsaPublicKey, _) => {
            Ok(&::aws_lc_rs::signature::RSA_PKCS1_2048_8192_SHA256)
        }
        (SignatureScheme::RSA_PKCS1_SHA384, CertSignatureFamily::ClassicalRsaPublicKey, _) => {
            Ok(&::aws_lc_rs::signature::RSA_PKCS1_2048_8192_SHA384)
        }
        (SignatureScheme::RSA_PKCS1_SHA512, CertSignatureFamily::ClassicalRsaPublicKey, _) => {
            Ok(&::aws_lc_rs::signature::RSA_PKCS1_2048_8192_SHA512)
        }
        _ => Err(PeerAuthError::ProofOfPossessionFailed {
            detail: format!(
                "signature scheme {scheme:?} does not match leaf SPKI family {:?}",
                leaf.spki_family
            ),
        }),
    }
}

fn validate_profile_provider_readiness(
    profile: PeerAuthProfile,
) -> std::result::Result<(), PeerAuthError> {
    let caps = provider_capabilities();
    match profile {
        PeerAuthProfile::ClassicalVerified => Ok(()),
        PeerAuthProfile::PqAuthRequired => {
            if caps.ml_dsa_87.is_supported() || caps.ml_dsa_65.is_supported() {
                Ok(())
            } else {
                Err(PeerAuthError::UnsupportedProviderAlgorithm {
                    index: 0,
                    oid: "2.16.840.1.101.3.4.3.19".to_owned(),
                    family: CertSignatureFamily::MlDsa87,
                    detail: "pinned provider lacks FIPS 204 ML-DSA-65/87 verification".to_owned(),
                })
            }
        }
        PeerAuthProfile::Rfc10073CompositeRequired => {
            if caps.rfc10073_composite.is_supported() {
                Ok(())
            } else {
                Err(PeerAuthError::UnsupportedProviderAlgorithm {
                    index: 0,
                    oid: "1.3.6.1.5.5.7.6.49".to_owned(),
                    family: CertSignatureFamily::Rfc10073Composite,
                    detail: "pinned rustls 0.23.49 / rustls-webpki 0.103.17 / aws-lc-rs 1.20.0 do not natively support RFC 10073 composite X.509 or TLS signatures".to_owned(),
                })
            }
        }
    }
}

fn inspect_and_check_chain(
    end_entity: &CertificateDer<'_>,
    intermediates: &[CertificateDer<'_>],
    now: UnixTime,
    profile: PeerAuthProfile,
    revoked_serials: &BTreeSet<String>,
) -> std::result::Result<Vec<InspectedCertificate>, PeerAuthError> {
    let now_unix = i64::try_from(now.as_secs()).map_err(|_| PeerAuthError::InvalidConfig {
        detail: "evaluation timestamp exceeds i64 seconds".to_owned(),
    })?;
    let mut inspected = Vec::with_capacity(1 + intermediates.len());
    for (index, cert) in std::iter::once(end_entity)
        .chain(intermediates.iter())
        .enumerate()
    {
        let parsed = inspect_certificate_der(cert.as_ref()).map_err(|err| {
            PeerAuthError::MalformedCertificate {
                index,
                reason: err.to_string(),
            }
        })?;
        if now_unix < parsed.not_before_unix {
            return Err(PeerAuthError::CertificateNotYetValid {
                index,
                not_before_unix: parsed.not_before_unix,
                now_unix,
            });
        }
        if now_unix > parsed.not_after_unix {
            return Err(PeerAuthError::CertificateExpired {
                index,
                not_after_unix: parsed.not_after_unix,
                now_unix,
            });
        }
        if revoked_serials.contains(&parsed.serial_hex) {
            return Err(PeerAuthError::RevokedSerial {
                index,
                serial_hex: parsed.serial_hex,
            });
        }
        check_cert_against_profile(index, &parsed, profile)?;
        inspected.push(parsed);
    }
    check_chain_consistency(&inspected, profile)?;
    Ok(inspected)
}

fn check_cert_against_profile(
    index: usize,
    cert: &InspectedCertificate,
    profile: PeerAuthProfile,
) -> std::result::Result<(), PeerAuthError> {
    if cert.has_missing_composite_component() {
        return Err(PeerAuthError::MissingRequiredComponent {
            index,
            detail: format!(
                "RFC 10073 composite certificate ({}) is missing required public-key or signature component bytes",
                cert.signature_oid
            ),
        });
    }
    if cert.signature_family == CertSignatureFamily::Rfc10073Composite
        || cert.spki_family == CertSignatureFamily::Rfc10073Composite
    {
        return Err(PeerAuthError::UnsupportedProviderAlgorithm {
            index,
            oid: cert.signature_oid.clone(),
            family: CertSignatureFamily::Rfc10073Composite,
            detail: "RFC 10073 composite certificate verification is not supported natively by pinned rustls/rustls-webpki/aws-lc-rs".to_owned(),
        });
    }
    if cert.signature_family == CertSignatureFamily::SlhDsa
        || cert.spki_family == CertSignatureFamily::SlhDsa
    {
        return Err(PeerAuthError::UnsupportedProviderAlgorithm {
            index,
            oid: cert.signature_oid.clone(),
            family: CertSignatureFamily::SlhDsa,
            detail: "FIPS 205 SLH-DSA X.509 certificate verification is not supported by pinned rustls/rustls-webpki/aws-lc-rs".to_owned(),
        });
    }

    match profile {
        PeerAuthProfile::ClassicalVerified => Ok(()),
        PeerAuthProfile::PqAuthRequired => check_pq_required_cert(index, cert, profile),
        PeerAuthProfile::Rfc10073CompositeRequired => {
            if cert.signature_family.is_classical() || cert.spki_family.is_classical() {
                return Err(PeerAuthError::ClassicalAuthRefused {
                    index,
                    oid: cert.signature_oid.clone(),
                    profile,
                });
            }
            Err(PeerAuthError::MissingRequiredComponent {
                index,
                detail: format!(
                    "RFC 10073 composite profile requires both PQ and classical composite components; found {:?}",
                    cert.signature_family
                ),
            })
        }
    }
}

fn check_pq_required_cert(
    index: usize,
    cert: &InspectedCertificate,
    profile: PeerAuthProfile,
) -> std::result::Result<(), PeerAuthError> {
    if cert.signature_family.is_classical() && cert.spki_family.is_classical() {
        return Err(PeerAuthError::ClassicalAuthRefused {
            index,
            oid: cert.signature_oid.clone(),
            profile,
        });
    }
    if cert.signature_family.is_classical() || cert.spki_family.is_classical() {
        return Err(PeerAuthError::MissingRequiredComponent {
            index,
            detail: format!(
                "mixed classical/PQ certificate (sig={:?}, spki={:?}) refused by {:?}",
                cert.signature_family, cert.spki_family, profile
            ),
        });
    }
    if cert.signature_family == CertSignatureFamily::MlDsa44
        || cert.spki_family == CertSignatureFamily::MlDsa44
    {
        return Err(PeerAuthError::MissingRequiredComponent {
            index,
            detail: "ML-DSA-44 is below the high-assurance ML-DSA-65/87 floor".to_owned(),
        });
    }
    if !cert.signature_family.is_high_assurance_ml_dsa()
        || !cert.spki_family.is_high_assurance_ml_dsa()
    {
        return Err(PeerAuthError::UnsupportedProviderAlgorithm {
            index,
            oid: cert.signature_oid.clone(),
            family: cert.signature_family,
            detail: "certificate algorithm is not a supported high-assurance PQ signature family"
                .to_owned(),
        });
    }
    Ok(())
}

fn check_chain_consistency(
    chain: &[InspectedCertificate],
    profile: PeerAuthProfile,
) -> std::result::Result<(), PeerAuthError> {
    if profile == PeerAuthProfile::ClassicalVerified {
        return Ok(());
    }
    for (index, cert) in chain.iter().enumerate() {
        if !cert.signature_family.is_high_assurance_ml_dsa()
            || !cert.spki_family.is_high_assurance_ml_dsa()
        {
            return Err(PeerAuthError::MissingRequiredComponent {
                index,
                detail: format!(
                    "certificate at chain index {index} lacks required high-assurance PQ signature/key"
                ),
            });
        }
    }
    Ok(())
}

fn is_scheme_allowed_for_profile(scheme: SignatureScheme, profile: PeerAuthProfile) -> bool {
    match profile {
        PeerAuthProfile::ClassicalVerified => true,
        PeerAuthProfile::PqAuthRequired => HIGH_ASSURANCE_PQ_SCHEMES.contains(&scheme),
        PeerAuthProfile::Rfc10073CompositeRequired => false,
    }
}

fn normalize_serial_set(
    serials: &[String],
) -> std::result::Result<BTreeSet<String>, PeerAuthError> {
    let mut set = BTreeSet::new();
    for raw in serials {
        let normalized =
            normalize_serial_hex(raw).map_err(|detail| PeerAuthError::InvalidConfig {
                detail: format!("{detail}: {raw}"),
            })?;
        set.insert(normalized);
    }
    Ok(set)
}

fn load_crls(
    paths: &[PathBuf],
) -> std::result::Result<Vec<CertificateRevocationListDer<'static>>, PeerAuthError> {
    let mut out = Vec::new();
    for path in paths {
        let bytes =
            super::read_tls_file_bounded(path).map_err(|err| PeerAuthError::InvalidConfig {
                detail: format!("failed to read CRL: {err}"),
            })?;
        if let Ok(text) = std::str::from_utf8(&bytes)
            && text.contains("-----BEGIN X509 CRL-----")
        {
            let blocks = super::parse_pem_blocks(text, "X509 CRL").map_err(|err| {
                PeerAuthError::InvalidConfig {
                    detail: format!("failed to parse PEM CRL: {err}"),
                }
            })?;
            for block in blocks {
                out.push(CertificateRevocationListDer::from(block));
            }
        } else {
            out.push(CertificateRevocationListDer::from(bytes));
        }
    }
    Ok(out)
}

fn build_policy_client_verifier(
    roots: Arc<RootCertStore>,
    provider: Arc<CryptoProvider>,
    profile: PeerAuthProfile,
    revoked_serials: BTreeSet<String>,
    crls: Vec<CertificateRevocationListDer<'static>>,
) -> std::result::Result<Arc<dyn ClientCertVerifier>, PeerAuthError> {
    let mut builder = WebPkiClientVerifier::builder_with_provider(roots, provider);
    if !crls.is_empty() {
        builder = builder.with_crls(crls).enforce_revocation_expiration();
    }
    let inner = builder
        .build()
        .map_err(|err| PeerAuthError::InvalidConfig {
            detail: format!("mTLS client verifier initialization failed: {err}"),
        })?;
    let verify_schemes = match profile {
        PeerAuthProfile::ClassicalVerified => inner.supported_verify_schemes(),
        PeerAuthProfile::PqAuthRequired => HIGH_ASSURANCE_PQ_SCHEMES.to_vec(),
        PeerAuthProfile::Rfc10073CompositeRequired => Vec::new(),
    };
    Ok(Arc::new(PolicyClientCertVerifier {
        inner,
        profile,
        revoked_serials,
        verify_schemes,
    }))
}

fn build_policy_server_verifier(
    roots: Arc<RootCertStore>,
    provider: Arc<CryptoProvider>,
    profile: PeerAuthProfile,
    revoked_serials: BTreeSet<String>,
    crls: Vec<CertificateRevocationListDer<'static>>,
) -> std::result::Result<Arc<dyn ServerCertVerifier>, PeerAuthError> {
    let mut builder = WebPkiServerVerifier::builder_with_provider(roots, provider);
    if !crls.is_empty() {
        builder = builder.with_crls(crls).enforce_revocation_expiration();
    }
    let inner = builder
        .build()
        .map_err(|err| PeerAuthError::InvalidConfig {
            detail: format!("mTLS server verifier initialization failed: {err}"),
        })?;
    let verify_schemes = match profile {
        PeerAuthProfile::ClassicalVerified => inner.supported_verify_schemes(),
        PeerAuthProfile::PqAuthRequired => HIGH_ASSURANCE_PQ_SCHEMES.to_vec(),
        PeerAuthProfile::Rfc10073CompositeRequired => Vec::new(),
    };
    Ok(Arc::new(PolicyServerCertVerifier {
        inner,
        profile,
        revoked_serials,
        verify_schemes,
    }))
}

fn map_policy_error_to_rustls(err: &PeerAuthError) -> RustlsError {
    match err {
        PeerAuthError::CertificateExpired { .. } => {
            RustlsError::InvalidCertificate(CertificateError::Expired)
        }
        PeerAuthError::CertificateNotYetValid { .. } => {
            RustlsError::InvalidCertificate(CertificateError::NotValidYet)
        }
        PeerAuthError::RevokedSerial { .. } | PeerAuthError::RevokedByCrl { .. } => {
            RustlsError::InvalidCertificate(CertificateError::Revoked)
        }
        PeerAuthError::MalformedCertificate { .. } | PeerAuthError::EmptyCertificateChain => {
            RustlsError::InvalidCertificate(CertificateError::BadEncoding)
        }
        _ => RustlsError::General(err.to_string()),
    }
}

fn map_rustls_cert_error(err: &RustlsError) -> PeerAuthError {
    match err {
        RustlsError::InvalidCertificate(
            CertificateError::Revoked
            | CertificateError::UnknownRevocationStatus
            | CertificateError::ExpiredRevocationList
            | CertificateError::ExpiredRevocationListContext { .. },
        ) => PeerAuthError::RevokedByCrl {
            detail: err.to_string(),
        },
        RustlsError::InvalidCertificate(
            CertificateError::Expired | CertificateError::ExpiredContext { .. },
        ) => PeerAuthError::CertificateExpired {
            index: 0,
            not_after_unix: 0,
            now_unix: 0,
        },
        RustlsError::InvalidCertificate(
            CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. },
        ) => PeerAuthError::CertificateNotYetValid {
            index: 0,
            not_before_unix: 0,
            now_unix: 0,
        },
        _ => PeerAuthError::UntrustedChain {
            detail: err.to_string(),
        },
    }
}

#[derive(Debug)]
struct PolicyClientCertVerifier {
    inner: Arc<dyn ClientCertVerifier>,
    profile: PeerAuthProfile,
    revoked_serials: BTreeSet<String>,
    verify_schemes: Vec<SignatureScheme>,
}

impl ClientCertVerifier for PolicyClientCertVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        self.inner.root_hint_subjects()
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        now: UnixTime,
    ) -> std::result::Result<ClientCertVerified, RustlsError> {
        inspect_and_check_chain(
            end_entity,
            intermediates,
            now,
            self.profile,
            &self.revoked_serials,
        )
        .map_err(|err| map_policy_error_to_rustls(&err))?;
        self.inner
            .verify_client_cert(end_entity, intermediates, now)
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &tokio_rustls::rustls::DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, RustlsError> {
        Err(RustlsError::General(
            "TLS 1.2 signatures refused by TLS 1.3 remote policy".to_owned(),
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &tokio_rustls::rustls::DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, RustlsError> {
        if !is_scheme_allowed_for_profile(dss.scheme, self.profile) {
            return Err(RustlsError::General(format!(
                "TLS 1.3 proof-of-possession scheme {:?} refused by {:?}",
                dss.scheme, self.profile
            )));
        }
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.verify_schemes.clone()
    }
}

#[derive(Debug)]
struct PolicyServerCertVerifier {
    inner: Arc<WebPkiServerVerifier>,
    profile: PeerAuthProfile,
    revoked_serials: BTreeSet<String>,
    verify_schemes: Vec<SignatureScheme>,
}

impl ServerCertVerifier for PolicyServerCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, RustlsError> {
        inspect_and_check_chain(
            end_entity,
            intermediates,
            now,
            self.profile,
            &self.revoked_serials,
        )
        .map_err(|err| map_policy_error_to_rustls(&err))?;
        self.inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &tokio_rustls::rustls::DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, RustlsError> {
        Err(RustlsError::General(
            "TLS 1.2 signatures refused by TLS 1.3 remote policy".to_owned(),
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &tokio_rustls::rustls::DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, RustlsError> {
        if !is_scheme_allowed_for_profile(dss.scheme, self.profile) {
            return Err(RustlsError::General(format!(
                "TLS 1.3 proof-of-possession scheme {:?} refused by {:?}",
                dss.scheme, self.profile
            )));
        }
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.verify_schemes.clone()
    }
}

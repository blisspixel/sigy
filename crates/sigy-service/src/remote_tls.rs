//! Opt-in PQ-hybrid mutual TLS (`X25519MLKEM768` + TLS 1.3) configuration for remote control,
//! with separate peer-authentication policy and offline qualification helpers.

mod policy;
mod x509_inspect;

use std::{
    fmt, fs,
    path::{Path, PathBuf},
    sync::Arc,
};

pub use policy::{
    CapabilityStatus, KeyExchangePolicy, OfflinePeerAuthInput, PeerAuthError, PeerAuthProfile,
    PeerAuthQualificationReceipt, PeerAuthRole, ProofOfPossessionInput, ProviderCapabilities,
    RemoteTlsPolicy, build_client_config_with_policy, build_crypto_provider_for_policy,
    build_server_config_with_policy, provider_capabilities, qualify_peer_auth_offline,
};
pub use x509_inspect::{
    CertSignatureFamily, DerInspectError, InspectedCertificate, PeerAuthPosture, PeerAuthSummary,
    classify_oid, inspect_certificate_der, inspect_peer_chain_summary, normalize_serial_hex,
    summarize_chain,
};

use serde::{Deserialize, Serialize};
use tokio_rustls::{
    TlsAcceptor, TlsConnector,
    rustls::{
        ClientConfig, CommonState, NamedGroup, ProtocolVersion, RootCertStore, ServerConfig,
        crypto::{CryptoProvider, aws_lc_rs},
        pki_types::{
            CertificateDer, PrivateKeyDer, PrivatePkcs1KeyDer, PrivatePkcs8KeyDer,
            PrivateSec1KeyDer,
        },
        server::WebPkiClientVerifier,
        version::TLS13,
    },
};

use crate::{Error, Result};

/// ALPN identifier negotiated by all Wave 17+ PQ-hybrid mTLS control channels.
pub const REMOTE_CONTROL_ALPN: &[u8] = b"sigy-control-v1";

const MAX_TLS_FILE_BYTES: usize = 256 * 1024;

/// Server-side PQ-hybrid mTLS configuration for an opt-in remote control listener.
#[derive(Clone, PartialEq, Eq)]
pub struct RemoteTlsServerConfig {
    pub cert_chain_path: PathBuf,
    pub private_key_path: PathBuf,
    pub client_ca_path: PathBuf,
    pub require_pq_hybrid: bool,
}

impl fmt::Debug for RemoteTlsServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteTlsServerConfig")
            .field("cert_chain_path", &self.cert_chain_path)
            .field("private_key_path", &"[REDACTED]")
            .field("client_ca_path", &self.client_ca_path)
            .field("require_pq_hybrid", &self.require_pq_hybrid)
            .finish()
    }
}

/// Client-side PQ-hybrid mTLS configuration for connecting to a remote `sigy-service`.
#[derive(Clone, PartialEq, Eq)]
pub struct RemoteTlsClientConfig {
    pub ca_cert_path: PathBuf,
    pub client_cert_path: PathBuf,
    pub client_key_path: PathBuf,
    pub require_pq_hybrid: bool,
}

impl fmt::Debug for RemoteTlsClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteTlsClientConfig")
            .field("ca_cert_path", &self.ca_cert_path)
            .field("client_cert_path", &self.client_cert_path)
            .field("client_key_path", &"[REDACTED]")
            .field("require_pq_hybrid", &self.require_pq_hybrid)
            .finish()
    }
}

/// Observable TLS handshake summary inspected immediately after mTLS negotiation.
///
/// Key-exchange posture (`protocol_version`, `key_exchange_group`, `pq_hybrid`) is tracked
/// separately from peer certificate authentication posture (`peer_auth`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NegotiatedTlsInfo {
    pub protocol_version: String,
    pub key_exchange_group: String,
    pub pq_hybrid: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alpn: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_auth: Option<PeerAuthSummary>,
}

/// Construct the `aws-lc-rs` crypto provider verifying RFC 10024 `X25519MLKEM768` availability.
///
/// When `require_pq_hybrid` is true, key exchange groups are restricted exclusively to
/// `X25519MLKEM768` so classical-only peers fail the TLS 1.3 handshake cleanly.
///
/// # Errors
/// Fails closed if `X25519MLKEM768` is absent from the `aws-lc-rs` provider.
pub fn build_crypto_provider(require_pq_hybrid: bool) -> Result<CryptoProvider> {
    let mut provider = aws_lc_rs::default_provider();
    if !provider
        .kx_groups
        .iter()
        .any(|group| group.name() == NamedGroup::X25519MLKEM768)
    {
        return Err(Error::Protocol(
            "TLS provider does not support RFC 10024 X25519MLKEM768",
        ));
    }
    if require_pq_hybrid {
        provider
            .kx_groups
            .retain(|group| group.name() == NamedGroup::X25519MLKEM768);
    }
    Ok(provider)
}

/// Build a TLS 1.3-only `ServerConfig` enforcing mutual TLS authentication and ALPN.
///
/// # Errors
/// Fails closed on symlink/oversized files, invalid certs/keys, empty CA roots, or TLS build errors.
pub fn build_server_config(cfg: &RemoteTlsServerConfig) -> Result<ServerConfig> {
    let provider = Arc::new(build_crypto_provider(cfg.require_pq_hybrid)?);
    let certs = load_certificates(&cfg.cert_chain_path)?;
    let key = load_private_key(&cfg.private_key_path)?;
    let client_roots = load_root_store(&cfg.client_ca_path)?;
    let verifier =
        WebPkiClientVerifier::builder_with_provider(Arc::new(client_roots), Arc::clone(&provider))
            .build()
            .map_err(|_| Error::Protocol("mTLS client verifier initialization failed"))?;
    let mut server = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])
        .map_err(|_| Error::Protocol("TLS 1.3 protocol initialization failed"))?
        .with_client_cert_verifier(verifier)
        .with_single_cert(certs, key)
        .map_err(|_| Error::Protocol("invalid remote mTLS server certificate or key"))?;
    server.alpn_protocols = vec![REMOTE_CONTROL_ALPN.to_vec()];
    Ok(server)
}

/// Wrap [`build_server_config`] into a `tokio_rustls::TlsAcceptor`.
///
/// # Errors
/// Propagates server TLS configuration errors.
pub fn build_server_acceptor(cfg: &RemoteTlsServerConfig) -> Result<TlsAcceptor> {
    Ok(TlsAcceptor::from(Arc::new(build_server_config(cfg)?)))
}

/// Wrap [`build_server_config_with_policy`] into a `tokio_rustls::TlsAcceptor`.
///
/// # Errors
/// Propagates typed [`PeerAuthError`] policy or configuration failures.
pub fn build_server_acceptor_with_policy(
    cfg: &RemoteTlsServerConfig,
    policy: &RemoteTlsPolicy,
) -> std::result::Result<TlsAcceptor, PeerAuthError> {
    Ok(TlsAcceptor::from(Arc::new(
        build_server_config_with_policy(cfg, policy)?,
    )))
}

/// Build a TLS 1.3-only `ClientConfig` authenticating both the server CA and client identity.
///
/// # Errors
/// Fails closed on symlink/oversized files, invalid certs/keys, or TLS build errors.
pub fn build_client_config(cfg: &RemoteTlsClientConfig) -> Result<ClientConfig> {
    let provider = Arc::new(build_crypto_provider(cfg.require_pq_hybrid)?);
    let roots = load_root_store(&cfg.ca_cert_path)?;
    let client_certs = load_certificates(&cfg.client_cert_path)?;
    let client_key = load_private_key(&cfg.client_key_path)?;
    let mut client = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])
        .map_err(|_| Error::Protocol("TLS 1.3 client initialization failed"))?
        .with_root_certificates(roots)
        .with_client_auth_cert(client_certs, client_key)
        .map_err(|_| Error::Protocol("invalid remote mTLS client certificate or key"))?;
    client.alpn_protocols = vec![REMOTE_CONTROL_ALPN.to_vec()];
    Ok(client)
}

/// Wrap [`build_client_config`] into a `tokio_rustls::TlsConnector`.
///
/// # Errors
/// Propagates client TLS configuration errors.
pub fn build_client_connector(cfg: &RemoteTlsClientConfig) -> Result<TlsConnector> {
    Ok(TlsConnector::from(Arc::new(build_client_config(cfg)?)))
}

/// Wrap [`build_client_config_with_policy`] into a `tokio_rustls::TlsConnector`.
///
/// # Errors
/// Propagates typed [`PeerAuthError`] policy or configuration failures.
pub fn build_client_connector_with_policy(
    cfg: &RemoteTlsClientConfig,
    policy: &RemoteTlsPolicy,
) -> std::result::Result<TlsConnector, PeerAuthError> {
    Ok(TlsConnector::from(Arc::new(
        build_client_config_with_policy(cfg, policy)?,
    )))
}

/// Inspect negotiated TLS protocol version, key exchange group, PQ hybrid state, ALPN,
/// and separately classified peer certificate authentication summary.
#[must_use]
pub fn inspect_connection(state: &CommonState) -> NegotiatedTlsInfo {
    let protocol_version = match state.protocol_version() {
        Some(ProtocolVersion::TLSv1_3) => "TLSv1.3".to_owned(),
        Some(ProtocolVersion::TLSv1_2) => "TLSv1.2".to_owned(),
        Some(other) => format!("{other:?}"),
        None => "unknown".to_owned(),
    };
    let group = state.negotiated_key_exchange_group();
    let pq_hybrid = group.is_some_and(|kx| {
        matches!(
            kx.name(),
            NamedGroup::X25519MLKEM768
                | NamedGroup::secp256r1MLKEM768
                | NamedGroup::secp384r1MLKEM1024
        )
    });
    let key_exchange_group =
        group.map_or_else(|| "unknown".to_owned(), |kx| format!("{:?}", kx.name()));
    let alpn = state
        .alpn_protocol()
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .map(ToOwned::to_owned);
    let peer_auth = state
        .peer_certificates()
        .and_then(|chain| inspect_peer_chain_summary(chain, !state.is_handshaking()));
    NegotiatedTlsInfo {
        protocol_version,
        key_exchange_group,
        pq_hybrid,
        alpn,
        peer_auth,
    }
}

fn load_root_store(path: &Path) -> Result<RootCertStore> {
    let certs = load_certificates(path)?;
    let mut store = RootCertStore::empty();
    let (added, _) = store.add_parsable_certificates(certs);
    if added == 0 {
        return Err(Error::InvalidInput("empty mTLS trust store"));
    }
    Ok(store)
}

fn load_certificates(path: &Path) -> Result<Vec<CertificateDer<'static>>> {
    let bytes = read_tls_file_bounded(path)?;
    if let Ok(text) = std::str::from_utf8(&bytes)
        && text.contains("-----BEGIN CERTIFICATE-----")
    {
        let blocks = parse_pem_blocks(text, "CERTIFICATE")?;
        if blocks.is_empty() {
            return Err(Error::InvalidInput("PEM certificate chain"));
        }
        return Ok(blocks.into_iter().map(CertificateDer::from).collect());
    }
    Ok(vec![CertificateDer::from(bytes)])
}

fn load_private_key(path: &Path) -> Result<PrivateKeyDer<'static>> {
    let bytes = read_tls_file_bounded(path)?;
    if let Ok(text) = std::str::from_utf8(&bytes)
        && text.contains("-----BEGIN ")
    {
        if let Some(der) = parse_pem_blocks(text, "PRIVATE KEY")?.into_iter().next() {
            return Ok(PrivatePkcs8KeyDer::from(der).into());
        }
        if let Some(der) = parse_pem_blocks(text, "EC PRIVATE KEY")?.into_iter().next() {
            return Ok(PrivateSec1KeyDer::from(der).into());
        }
        if let Some(der) = parse_pem_blocks(text, "RSA PRIVATE KEY")?
            .into_iter()
            .next()
        {
            return Ok(PrivatePkcs1KeyDer::from(der).into());
        }
        return Err(Error::InvalidInput("PEM private key"));
    }
    Ok(PrivatePkcs8KeyDer::from(bytes).into())
}

fn read_tls_file_bounded(path: &Path) -> Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(Error::InvalidInput("TLS credential must be a plain file"));
    }
    if meta.len() == 0 || meta.len() > MAX_TLS_FILE_BYTES as u64 {
        return Err(Error::InvalidInput("TLS credential size out of bounds"));
    }
    let bytes = fs::read(path)?;
    if bytes.is_empty() || bytes.len() > MAX_TLS_FILE_BYTES {
        return Err(Error::InvalidInput("TLS credential size out of bounds"));
    }
    Ok(bytes)
}

fn parse_pem_blocks(text: &str, label: &str) -> Result<Vec<Vec<u8>>> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let mut blocks = Vec::new();
    let mut current: Option<String> = None;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if let Some(buf) = current.as_mut() {
            if line == end {
                blocks.push(decode_base64(buf)?);
                current = None;
            } else if line.starts_with("-----BEGIN ") {
                return Err(Error::InvalidInput("malformed PEM block nesting"));
            } else {
                buf.push_str(line);
            }
        } else if line == begin {
            current = Some(String::new());
        }
    }
    if current.is_some() {
        return Err(Error::InvalidInput("unterminated PEM block"));
    }
    Ok(blocks)
}

fn decode_base64(input: &str) -> Result<Vec<u8>> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() || !clean.len().is_multiple_of(4) {
        return Err(Error::InvalidInput("invalid PEM base64 length"));
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    let (chunks, _) = clean.as_chunks::<4>();
    for (idx, chunk) in chunks.iter().enumerate() {
        let is_last = (idx + 1) * 4 == clean.len();
        if chunk.contains(&b'=')
            && (!is_last
                || chunk[0] == b'='
                || chunk[1] == b'='
                || (chunk[2] == b'=' && chunk[3] != b'='))
        {
            return Err(Error::InvalidInput("invalid PEM base64 padding"));
        }
        let mut vals = [0_u8; 4];
        for (slot, &byte) in vals.iter_mut().zip(chunk.iter()) {
            *slot = if byte == b'=' { 0 } else { base64_val(byte)? };
        }
        out.push((vals[0] << 2) | (vals[1] >> 4));
        if chunk[2] != b'=' {
            out.push((vals[1] << 4) | (vals[2] >> 2));
        }
        if chunk[3] != b'=' {
            out.push((vals[2] << 6) | vals[3]);
        }
    }
    Ok(out)
}

fn base64_val(byte: u8) -> Result<u8> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(Error::InvalidInput("invalid PEM base64 character")),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn provider_checks_x25519mlkem768_and_restricts_when_required() -> TestResult {
        let permissive = build_crypto_provider(false)?;
        assert!(
            permissive
                .kx_groups
                .iter()
                .any(|g| g.name() == NamedGroup::X25519MLKEM768)
        );
        assert!(permissive.kx_groups.len() > 1);

        let strict = build_crypto_provider(true)?;
        assert_eq!(strict.kx_groups.len(), 1);
        assert_eq!(strict.kx_groups[0].name(), NamedGroup::X25519MLKEM768);
        Ok(())
    }

    #[test]
    fn tls_configs_parse_der_and_pem_and_redact_private_key_debug() -> TestResult {
        let dir = tempfile::tempdir()?;
        let ca = dir.path().join("ca.der");
        let srv_cert = dir.path().join("srv.der");
        let srv_key = dir.path().join("srv-key.der");
        let cli_cert = dir.path().join("cli.der");
        let cli_key = dir.path().join("cli-key.der");
        fs::write(&ca, include_bytes!("../tests/fixtures/mtls/ca-cert.der"))?;
        fs::write(
            &srv_cert,
            include_bytes!("../tests/fixtures/mtls/server-cert.der"),
        )?;
        fs::write(
            &srv_key,
            include_bytes!("../tests/fixtures/mtls/server-key.der"),
        )?;
        fs::write(
            &cli_cert,
            include_bytes!("../tests/fixtures/mtls/client-cert.der"),
        )?;
        fs::write(
            &cli_key,
            include_bytes!("../tests/fixtures/mtls/client-key.der"),
        )?;

        let server_cfg = RemoteTlsServerConfig {
            cert_chain_path: srv_cert.clone(),
            private_key_path: srv_key,
            client_ca_path: ca.clone(),
            require_pq_hybrid: true,
        };
        let client_cfg = RemoteTlsClientConfig {
            ca_cert_path: ca,
            client_cert_path: cli_cert,
            client_key_path: cli_key,
            require_pq_hybrid: true,
        };
        assert!(format!("{server_cfg:?}").contains("[REDACTED]"));
        assert!(format!("{client_cfg:?}").contains("[REDACTED]"));
        assert!(build_server_config(&server_cfg).is_ok());
        assert!(build_client_config(&client_cfg).is_ok());

        // Exercise bounded size refusal cleanly.
        let huge = dir.path().join("huge.der");
        {
            let mut file = fs::File::create(&huge)?;
            file.write_all(&vec![0x30_u8; MAX_TLS_FILE_BYTES + 1])?;
        }
        assert!(read_tls_file_bounded(&huge).is_err());

        // Exercise PEM roundtrip on deterministic bytes.
        let pem = dir.path().join("sample.pem");
        fs::write(
            &pem,
            "-----BEGIN CERTIFICATE-----\nAQID\n-----END CERTIFICATE-----\n",
        )?;
        let loaded = load_certificates(&pem)?;
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].as_ref(), &[1, 2, 3]);
        Ok(())
    }

    #[test]
    fn decode_base64_rejects_interior_padding() {
        for malformed in ["=AAA", "A=AA", "AA=A", "AAA=BBBB"] {
            assert!(
                decode_base64(malformed).is_err(),
                "accepted malformed base64: {malformed}"
            );
        }
    }

    #[test]
    fn provider_capabilities_and_cnsa_kex_policy_report_honestly() -> TestResult {
        let caps = provider_capabilities();
        assert!(caps.tls13_only_enforced);
        assert!(caps.x25519_mlkem768.is_supported());
        assert!(caps.secp384r1_mlkem1024.is_supported());
        assert!(caps.ml_dsa_44.is_supported());
        assert!(caps.ml_dsa_65.is_supported());
        assert!(caps.ml_dsa_87.is_supported());
        assert!(!caps.rfc10073_composite.is_supported());
        assert!(!caps.slh_dsa_x509.is_supported());
        assert!(caps.crl_revocation.is_supported());
        assert!(!caps.fips_validated_module);

        let cnsa_provider =
            build_crypto_provider_for_policy(KeyExchangePolicy::StrictSecP384r1MlKem1024)?;
        assert_eq!(cnsa_provider.kx_groups.len(), 1);
        assert_eq!(
            cnsa_provider.kx_groups[0].name(),
            NamedGroup::secp384r1MLKEM1024
        );
        Ok(())
    }

    #[test]
    fn inspect_fixtures_identifies_classical_ecdsa_separately_from_kex() -> TestResult {
        let ca = inspect_certificate_der(include_bytes!("../tests/fixtures/mtls/ca-cert.der"))?;
        let srv =
            inspect_certificate_der(include_bytes!("../tests/fixtures/mtls/server-cert.der"))?;
        let cli =
            inspect_certificate_der(include_bytes!("../tests/fixtures/mtls/client-cert.der"))?;
        for cert in [&ca, &srv, &cli] {
            assert_eq!(
                cert.signature_family,
                CertSignatureFamily::ClassicalEcdsaSha256
            );
            assert_eq!(cert.signature_oid, "1.2.840.10045.4.3.2");
            assert_eq!(cert.spki_family, CertSignatureFamily::ClassicalEcPublicKey);
            assert_eq!(cert.spki_curve_oid.as_deref(), Some("1.2.840.10045.3.1.7"));
            assert!(cert.not_after_unix > cert.not_before_unix);
            assert_ne!(cert.serial_hex, "");
        }
        let summary = summarize_chain(&[srv], true).ok_or("missing summary")?;
        assert_eq!(summary.posture, PeerAuthPosture::ClassicalOnly);
        assert!(summary.proof_of_possession_verified);
        Ok(())
    }

    #[test]
    fn normalize_serial_and_oid_classification_cover_pq_and_composite_arcs() -> TestResult {
        assert_eq!(normalize_serial_hex("0x00:0a:bc")?, "0ABC");
        assert_eq!(normalize_serial_hex("00:00")?, "00");
        assert!(normalize_serial_hex("abc").is_err());
        assert!(normalize_serial_hex("zzzz").is_err());

        assert_eq!(
            classify_oid("2.16.840.1.101.3.4.3.17"),
            CertSignatureFamily::MlDsa44
        );
        assert_eq!(
            classify_oid("2.16.840.1.101.3.4.3.18"),
            CertSignatureFamily::MlDsa65
        );
        assert_eq!(
            classify_oid("2.16.840.1.101.3.4.3.19"),
            CertSignatureFamily::MlDsa87
        );
        assert_eq!(
            classify_oid("1.3.6.1.5.5.7.6.49"),
            CertSignatureFamily::Rfc10073Composite
        );
        assert_eq!(
            classify_oid("1.3.6.1.5.5.7.6.45"),
            CertSignatureFamily::Rfc10073Composite
        );
        assert_eq!(
            classify_oid("2.16.840.1.101.3.4.3.20"),
            CertSignatureFamily::SlhDsa
        );
        assert_eq!(classify_oid("1.3.9999.1"), CertSignatureFamily::Unknown);
        Ok(())
    }

    #[test]
    fn rfc10073_composite_profile_fails_closed_on_pinned_provider() -> TestResult {
        let dir = tempfile::tempdir()?;
        let ca = dir.path().join("ca.der");
        let srv_cert = dir.path().join("srv.der");
        let srv_key = dir.path().join("srv-key.der");
        fs::write(&ca, include_bytes!("../tests/fixtures/mtls/ca-cert.der"))?;
        fs::write(
            &srv_cert,
            include_bytes!("../tests/fixtures/mtls/server-cert.der"),
        )?;
        fs::write(
            &srv_key,
            include_bytes!("../tests/fixtures/mtls/server-key.der"),
        )?;

        let server_cfg = RemoteTlsServerConfig {
            cert_chain_path: srv_cert,
            private_key_path: srv_key,
            client_ca_path: ca,
            require_pq_hybrid: true,
        };
        let composite_policy = RemoteTlsPolicy {
            key_exchange: KeyExchangePolicy::StrictX25519MlKem768,
            peer_auth: PeerAuthProfile::Rfc10073CompositeRequired,
            revoked_serials: Vec::new(),
            crl_paths: Vec::new(),
        };
        let err = build_server_config_with_policy(&server_cfg, &composite_policy)
            .err()
            .ok_or("composite profile should fail closed")?;
        assert!(matches!(
            err,
            PeerAuthError::UnsupportedProviderAlgorithm {
                family: CertSignatureFamily::Rfc10073Composite,
                ..
            }
        ));

        let pq_policy = RemoteTlsPolicy {
            key_exchange: KeyExchangePolicy::StrictX25519MlKem768,
            peer_auth: PeerAuthProfile::PqAuthRequired,
            revoked_serials: Vec::new(),
            crl_paths: Vec::new(),
        };
        let classical_err = build_server_config_with_policy(&server_cfg, &pq_policy)
            .err()
            .ok_or("classical server cert should be refused under PqAuthRequired")?;
        assert!(matches!(
            classical_err,
            PeerAuthError::ClassicalAuthRefused {
                profile: PeerAuthProfile::PqAuthRequired,
                ..
            }
        ));
        Ok(())
    }
}

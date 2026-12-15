//! Explicit TLS 1.3 / 1.2 client configuration enforcing RFC 10024
//! `X25519MLKEM768` post-quantum hybrid key exchange preference over offline `WebPKI` roots.

use std::sync::Arc;

use rustls::{
    ClientConfig, NamedGroup, RootCertStore, crypto::aws_lc_rs, pki_types::CertificateDer,
};

use crate::{Error, Result};

/// Build the production HTTP client TLS configuration:
/// - `aws-lc-rs` crypto provider with RFC 10024 `X25519MLKEM768` (`0x11EC`) preferred first,
/// - classical `X25519` retained for interoperability with classical-only broadcasters,
/// - offline `webpki-root-certs` trust anchors only (never platform AIA/OCSP fetches),
/// - HTTP/1.1 ALPN matching `HttpAcquirer::open_once`.
///
/// # Errors
/// Fails closed if `X25519MLKEM768` is not the leading key-exchange group or if the
/// offline trust store cannot initialize.
pub fn client_config() -> Result<ClientConfig> {
    let mut roots = RootCertStore::empty();
    let (added, _) =
        roots.add_parsable_certificates(webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().cloned());
    if added == 0 {
        return Err(Error::Acquisition("TLS trust store initialization"));
    }
    client_config_from_store(roots)
}

/// Build the identical production TLS client configuration against explicit test/custom
/// root certificates. Used by loopback TLS verification fixtures.
///
/// # Errors
/// Fails closed if `X25519MLKEM768` is not preferred first or if any supplied certificate
/// cannot be added to the trust store.
pub fn client_config_for_roots(roots: &[CertificateDer<'static>]) -> Result<ClientConfig> {
    let mut store = RootCertStore::empty();
    for cert in roots {
        store
            .add(cert.clone())
            .map_err(|_| Error::Acquisition("TLS trust store initialization"))?;
    }
    client_config_from_store(store)
}

fn client_config_from_store(roots: RootCertStore) -> Result<ClientConfig> {
    let provider = aws_lc_rs::default_provider();
    if provider.kx_groups.first().map(|group| group.name()) != Some(NamedGroup::X25519MLKEM768) {
        return Err(Error::Acquisition(
            "TLS provider does not prefer RFC 10024 X25519MLKEM768",
        ));
    }
    let mut config = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|_| Error::Acquisition("TLS protocol initialization"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

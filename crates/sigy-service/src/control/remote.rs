//! Opt-in authenticated remote control transport over TLS 1.3 + `X25519MLKEM768` mTLS.

use std::{net::SocketAddr, sync::Arc};

use tokio::{
    io::AsyncWriteExt,
    net::TcpStream,
    sync::{broadcast, mpsc, watch},
    time::timeout,
};
use tokio_rustls::rustls::{NamedGroup, ProtocolVersion, pki_types::ServerName};

use super::{
    MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES, Operation, PROTOCOL_VERSION, REQUEST_TIMEOUT, Request,
    Response, Snapshot, actor::Message, frame, server::dispatch_request,
};
use crate::{
    Error, Result,
    remote_tls::{
        NegotiatedTlsInfo, REMOTE_CONTROL_ALPN, RemoteTlsClientConfig, build_client_connector,
        inspect_connection,
    },
};

pub(super) async fn handle_connection(
    tcp: TcpStream,
    acceptor: Arc<tokio_rustls::TlsAcceptor>,
    require_pq_hybrid: bool,
    catalog: mpsc::Sender<Message>,
    event_notify: broadcast::Sender<u64>,
    mut stopping: watch::Receiver<bool>,
) -> Result<()> {
    let mut tls = acceptor
        .accept(tcp)
        .await
        .map_err(|_| Error::Protocol("mTLS client handshake failed"))?;
    let (_, conn) = tls.get_ref();
    if conn.protocol_version() != Some(ProtocolVersion::TLSv1_3) {
        return Err(Error::Protocol("remote control requires TLS 1.3"));
    }
    if require_pq_hybrid
        && conn
            .negotiated_key_exchange_group()
            .map(tokio_rustls::rustls::crypto::SupportedKxGroup::name)
            != Some(NamedGroup::X25519MLKEM768)
    {
        return Err(Error::Protocol(
            "remote control requires X25519MLKEM768 key exchange",
        ));
    }
    if conn.alpn_protocol() != Some(REMOTE_CONTROL_ALPN) {
        return Err(Error::Protocol("remote control ALPN mismatch"));
    }

    let request: Request = frame::read(&mut tls, MAX_REQUEST_BYTES).await?;
    let response = dispatch_request(request, &catalog, &event_notify, &mut stopping).await?;
    frame::write(&mut tls, &response, MAX_RESPONSE_BYTES).await?;
    let _ = tls.shutdown().await;
    Ok(())
}

/// Issue one bounded control or metadata operation to an opt-in remote mTLS `sigy-service`.
///
/// # Errors
/// Fails closed on TLS/CA/client-cert rejection, classical-only downgrade when
/// `tls.require_pq_hybrid` is enabled, protocol mismatch, timeout, or service error.
pub async fn request_remote(
    addr: SocketAddr,
    server_name: &str,
    tls: &RemoteTlsClientConfig,
    operation: Operation,
) -> Result<(Snapshot, NegotiatedTlsInfo)> {
    let trimmed = server_name.trim();
    if trimmed.is_empty() || trimmed.len() > 253 {
        return Err(Error::InvalidInput("remote TLS server name"));
    }
    let sni = ServerName::try_from(trimmed.to_owned())
        .map_err(|_| Error::InvalidInput("remote TLS server name"))?;
    let connector = build_client_connector(tls)?;
    let require_pq = tls.require_pq_hybrid;

    Box::pin(timeout(REQUEST_TIMEOUT, async move {
        let tcp = TcpStream::connect(addr).await?;
        let mut stream = connector
            .connect(sni, tcp)
            .await
            .map_err(|_| Error::Protocol("remote mTLS server handshake failed"))?;
        let info = inspect_connection(stream.get_ref().1);
        if info.protocol_version != "TLSv1.3" {
            return Err(Error::Protocol("remote control requires TLS 1.3"));
        }
        if require_pq && !info.pq_hybrid {
            return Err(Error::Protocol(
                "remote server did not negotiate X25519MLKEM768",
            ));
        }
        frame::write(&mut stream, &Request::new(operation), MAX_REQUEST_BYTES).await?;
        let response: Response = frame::read(&mut stream, MAX_RESPONSE_BYTES).await?;
        let _ = stream.shutdown().await;
        if response.version != PROTOCOL_VERSION {
            return Err(Error::Protocol("unsupported service protocol version"));
        }
        let snapshot = response
            .result
            .map_err(|failure| Error::remote(failure.code, failure.message))?;
        Ok((snapshot, info))
    }))
    .await
    .map_err(|_| Error::Timeout)?
}

/// Issue one remote mTLS request returning only the verified [`Snapshot`].
///
/// # Errors
/// Propagates [`request_remote`] transport, mTLS, protocol, and service errors.
pub async fn request_remote_snapshot(
    addr: SocketAddr,
    server_name: &str,
    tls: &RemoteTlsClientConfig,
    operation: Operation,
) -> Result<Snapshot> {
    let (snapshot, _) = request_remote(addr, server_name, tls, operation).await?;
    Ok(snapshot)
}

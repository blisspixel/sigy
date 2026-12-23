//! Integration tests for opt-in PQ-hybrid mTLS remote control (`X25519MLKEM768` + TLS 1.3).

use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use sigy_service::{
    control::{self, Operation, WorkerOperation, remote::request_remote},
    library::Library,
    remote_tls::{RemoteTlsClientConfig, RemoteTlsServerConfig},
    worker_lease::ExecutorClass,
};
use tokio::{io::AsyncWriteExt, net::TcpStream, sync::oneshot, task::JoinHandle, time::timeout};
use tokio_rustls::{
    TlsConnector,
    rustls::{
        ClientConfig, RootCertStore,
        crypto::aws_lc_rs,
        pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName},
        version::TLS13,
    },
};

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

fn mtls_fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mtls")
}

fn server_cfg(require_pq_hybrid: bool) -> RemoteTlsServerConfig {
    let dir = mtls_fixture_dir();
    RemoteTlsServerConfig {
        cert_chain_path: dir.join("server-cert.der"),
        private_key_path: dir.join("server-key.der"),
        client_ca_path: dir.join("ca-cert.der"),
        require_pq_hybrid,
    }
}

fn client_cfg(require_pq_hybrid: bool, rogue: bool) -> RemoteTlsClientConfig {
    let dir = mtls_fixture_dir();
    let (cert, key) = if rogue {
        ("rogue-cert.der", "rogue-key.der")
    } else {
        ("client-cert.der", "client-key.der")
    };
    RemoteTlsClientConfig {
        ca_cert_path: dir.join("ca-cert.der"),
        client_cert_path: dir.join(cert),
        client_key_path: dir.join(key),
        require_pq_hybrid,
    }
}

struct RemoteServiceHarness {
    addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
    task: JoinHandle<sigy_service::Result<()>>,
}

impl RemoteServiceHarness {
    async fn start(
        data_dir: &std::path::Path,
        require_pq_hybrid: bool,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let library = Library::open(data_dir, true)?;
        let (shutdown, signal) = oneshot::channel();
        let (bound_tx, bound_rx) = oneshot::channel();
        let bind = SocketAddr::from(([127, 0, 0, 1], 0));
        let task = tokio::spawn(control::run_with_remote(
            library,
            bind,
            server_cfg(require_pq_hybrid),
            Some(bound_tx),
            async {
                let _ = signal.await;
            },
        ));
        let addr = timeout(Duration::from_secs(5), bound_rx).await??;
        Ok(Self {
            addr,
            shutdown: Some(shutdown),
            task,
        })
    }

    async fn stop(mut self) -> TestResult {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        timeout(Duration::from_secs(5), self.task).await???;
        Ok(())
    }
}

fn classical_only_connector() -> Result<TlsConnector, Box<dyn std::error::Error>> {
    let dir = mtls_fixture_dir();
    let mut provider = aws_lc_rs::default_provider();
    provider.kx_groups = vec![aws_lc_rs::kx_group::X25519];
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(std::fs::read(
        dir.join("ca-cert.der"),
    )?))?;
    let client_cert = CertificateDer::from(std::fs::read(dir.join("client-cert.der"))?);
    let client_key = PrivatePkcs8KeyDer::from(std::fs::read(dir.join("client-key.der"))?);
    let mut cfg = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&TLS13])?
        .with_root_certificates(roots)
        .with_client_auth_cert(vec![client_cert], client_key.into())?;
    cfg.alpn_protocols = vec![sigy_service::remote_tls::REMOTE_CONTROL_ALPN.to_vec()];
    Ok(TlsConnector::from(Arc::new(cfg)))
}

#[tokio::test]
async fn pq_hybrid_mtls_remote_control_negotiates_x25519mlkem768_and_executes_rpc() -> TestResult {
    let dir = tempfile::tempdir()?;
    let service = RemoteServiceHarness::start(dir.path(), true).await?;
    let cfg = client_cfg(true, false);

    let (status, info) = request_remote(
        service.addr,
        "sigy-remote.invalid",
        &cfg,
        Operation::Status {},
    )
    .await?;
    assert_eq!(info.protocol_version, "TLSv1.3");
    assert!(info.pq_hybrid);
    assert_eq!(info.key_exchange_group, "X25519MLKEM768");
    assert_eq!(info.alpn.as_deref(), Some("sigy-control-v1"));
    assert_eq!(status.budgets[0].limit_usd, "0.000000");

    let (registered, _) = request_remote(
        service.addr,
        "sigy-remote.invalid",
        &cfg,
        Operation::Worker {
            command: WorkerOperation::Register {
                id: "remote-gpu-1".to_owned(),
                executor_class: ExecutorClass::RemoteMtls,
                device_label: "radeon-780m".to_owned(),
                declared_profiles: vec!["turbo".to_owned(), "hy-mt2".to_owned()],
                max_concurrent_leases: 2,
            },
        },
    )
    .await?;
    let worker_view = registered.worker.ok_or("worker view missing")?;
    assert_eq!(worker_view.workers.len(), 1);
    assert_eq!(worker_view.workers[0].id, "remote-gpu-1");
    assert_eq!(
        worker_view.workers[0].executor_class,
        ExecutorClass::RemoteMtls
    );
    service.stop().await
}

#[tokio::test]
async fn rogue_client_cert_and_plaintext_tcp_are_rejected_without_crashing_service() -> TestResult {
    let dir = tempfile::tempdir()?;
    let service = RemoteServiceHarness::start(dir.path(), true).await?;

    // Untrusted self-signed client certificate must fail mTLS authentication.
    let rogue = client_cfg(true, true);
    assert!(
        request_remote(
            service.addr,
            "sigy-remote.invalid",
            &rogue,
            Operation::Status {}
        )
        .await
        .is_err()
    );

    // Raw unencrypted TCP probe must fail without crashing the service.
    let mut raw = TcpStream::connect(service.addr).await?;
    let _ = raw.write_all(b"GET / HTTP/1.1\r\n\r\n").await;
    drop(raw);

    // Valid PQ-hybrid mTLS client still succeeds afterwards.
    let valid = client_cfg(true, false);
    let (_, info) = request_remote(
        service.addr,
        "sigy-remote.invalid",
        &valid,
        Operation::Status {},
    )
    .await?;
    assert!(info.pq_hybrid);
    service.stop().await
}

#[tokio::test]
async fn classical_only_client_fails_strict_pq_and_succeeds_when_allowed() -> TestResult {
    let connector = classical_only_connector()?;
    let sni = ServerName::try_from("sigy-remote.invalid".to_owned())?;

    // Strict PQ server rejects X25519-only handshake cleanly.
    let strict_dir = tempfile::tempdir()?;
    let strict_service = RemoteServiceHarness::start(strict_dir.path(), true).await?;
    let tcp = TcpStream::connect(strict_service.addr).await?;
    assert!(connector.connect(sni.clone(), tcp).await.is_err());
    strict_service.stop().await?;

    // Permissive server accepts classical X25519 with explicit opt-out.
    let perm_dir = tempfile::tempdir()?;
    let perm_service = RemoteServiceHarness::start(perm_dir.path(), false).await?;
    let tcp_perm = TcpStream::connect(perm_service.addr).await?;
    let stream = connector.connect(sni, tcp_perm).await?;
    let info = sigy_service::remote_tls::inspect_connection(stream.get_ref().1);
    assert!(!info.pq_hybrid);
    assert_eq!(info.key_exchange_group, "X25519");
    drop(stream);
    perm_service.stop().await
}

#[tokio::test]
async fn stalled_remote_tcp_connections_do_not_starve_local_ipc() -> TestResult {
    let dir = tempfile::tempdir()?;
    let service = RemoteServiceHarness::start(dir.path(), true).await?;

    // Saturate remote TCP concurrency with stalled unauthenticated sockets.
    let mut stalled = Vec::new();
    for _ in 0..20 {
        stalled.push(TcpStream::connect(service.addr).await?);
    }

    // Local IPC must continue serving requests without starvation.
    let status = timeout(
        Duration::from_secs(2),
        control::request(dir.path(), Operation::Status {}),
    )
    .await??;
    assert_eq!(status.budgets[0].limit_usd, "0.000000");

    drop(stalled);
    service.stop().await
}

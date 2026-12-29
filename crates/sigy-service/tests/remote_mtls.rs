//! Integration tests for opt-in PQ-hybrid mTLS remote control (`X25519MLKEM768` + TLS 1.3)
//! and separate post-quantum peer certificate authentication qualification.

#[path = "fixtures/pq_x509.rs"]
mod pq_x509;

use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use pq_x509::{
    CertSpec, CertUsage, OID_RFC10073_MLDSA87_ECDSA_P384, OID_SLH_DSA_SHA2_128S, TestKey,
    build_synthetic_oid_cert, encode_pem, issue_cert, issue_crl,
};
use sigy_service::{
    control::{self, Operation, WorkerOperation, remote::request_remote},
    library::Library,
    remote_tls::{
        CertSignatureFamily, KeyExchangePolicy, OfflinePeerAuthInput, PeerAuthError,
        PeerAuthPosture, PeerAuthProfile, PeerAuthRole, ProofOfPossessionInput,
        RemoteTlsClientConfig, RemoteTlsPolicy, RemoteTlsServerConfig,
        build_client_connector_with_policy, build_server_acceptor_with_policy, inspect_connection,
        provider_capabilities, qualify_peer_auth_offline,
    },
    worker_lease::ExecutorClass,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::JoinHandle,
    time::timeout,
};
use tokio_rustls::{
    TlsConnector,
    rustls::{
        ClientConfig, RootCertStore, SignatureScheme,
        crypto::aws_lc_rs,
        pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
        version::TLS13,
    },
};

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

const VALID_NOW_SECS: u64 = 1_798_761_600; // 2027-01-01T00:00:00Z
const VALID_NOT_BEFORE: &str = "250101000000Z";
const VALID_NOT_AFTER: &str = "350101000000Z";
const EXPIRED_NOT_BEFORE: &str = "200101000000Z";
const EXPIRED_NOT_AFTER: &str = "210101000000Z";
const FUTURE_NOT_BEFORE: &str = "320101000000Z";
const FUTURE_NOT_AFTER: &str = "350101000000Z";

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
    let peer_auth = info.peer_auth.as_ref().ok_or("missing peer_auth summary")?;
    assert_eq!(peer_auth.posture, PeerAuthPosture::ClassicalOnly);
    assert_eq!(
        peer_auth.leaf_signature_family,
        CertSignatureFamily::ClassicalEcdsaSha256
    );
    assert_eq!(peer_auth.leaf_signature_oid, "1.2.840.10045.4.3.2");
    assert!(peer_auth.proof_of_possession_verified);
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

struct ClassicalFixtureSet {
    old_root_key: TestKey,
    old_leaf_key: TestKey,
    old_root: CertificateDer<'static>,
    new_root: CertificateDer<'static>,
    old_leaf: CertificateDer<'static>,
    new_leaf: CertificateDer<'static>,
    old_sig: Vec<u8>,
    new_sig: Vec<u8>,
}

fn build_classical_fixture_set(
    pop_msg: &[u8],
) -> Result<ClassicalFixtureSet, Box<dyn std::error::Error>> {
    let old_root_key = TestKey::generate_ecdsa_p256()?;
    let new_root_key = TestKey::generate_ecdsa_p256()?;
    let old_leaf_key = TestKey::generate_ecdsa_p256()?;
    let new_leaf_key = TestKey::generate_ecdsa_p256()?;

    let old_root = issue_cert(
        &CertSpec {
            serial: 1,
            subject_cn: "sigy-old-root.invalid",
            issuer_cn: "sigy-old-root.invalid",
            not_before_utc: VALID_NOT_BEFORE,
            not_after_utc: VALID_NOT_AFTER,
            usage: CertUsage::Ca,
        },
        &old_root_key,
        &old_root_key,
    )?;
    let new_root = issue_cert(
        &CertSpec {
            serial: 2,
            subject_cn: "sigy-new-root.invalid",
            issuer_cn: "sigy-new-root.invalid",
            not_before_utc: VALID_NOT_BEFORE,
            not_after_utc: VALID_NOT_AFTER,
            usage: CertUsage::Ca,
        },
        &new_root_key,
        &new_root_key,
    )?;
    let old_leaf = issue_cert(
        &CertSpec {
            serial: 0x1001,
            subject_cn: "sigy-remote.invalid",
            issuer_cn: "sigy-old-root.invalid",
            not_before_utc: VALID_NOT_BEFORE,
            not_after_utc: VALID_NOT_AFTER,
            usage: CertUsage::ServerLeaf {
                dns_name: "sigy-remote.invalid",
            },
        },
        &old_leaf_key,
        &old_root_key,
    )?;
    let new_leaf = issue_cert(
        &CertSpec {
            serial: 0x1002,
            subject_cn: "sigy-remote.invalid",
            issuer_cn: "sigy-new-root.invalid",
            not_before_utc: VALID_NOT_BEFORE,
            not_after_utc: VALID_NOT_AFTER,
            usage: CertUsage::ServerLeaf {
                dns_name: "sigy-remote.invalid",
            },
        },
        &new_leaf_key,
        &new_root_key,
    )?;
    let old_sig = old_leaf_key.sign(pop_msg)?;
    let new_sig = new_leaf_key.sign(pop_msg)?;
    Ok(ClassicalFixtureSet {
        old_root_key,
        old_leaf_key,
        old_root,
        new_root,
        old_leaf,
        new_leaf,
        old_sig,
        new_sig,
    })
}

fn qualify_server_offline<'a>(
    profile: PeerAuthProfile,
    end_entity: &'a CertificateDer<'a>,
    intermediates: &'a [CertificateDer<'a>],
    trust_roots: &'a [CertificateDer<'a>],
    crls: &'a [tokio_rustls::rustls::pki_types::CertificateRevocationListDer<'a>],
    revoked_serials: &'a [String],
    proof_of_possession: ProofOfPossessionInput<'a>,
) -> Result<sigy_service::remote_tls::PeerAuthQualificationReceipt, PeerAuthError> {
    qualify_peer_auth_offline(&OfflinePeerAuthInput {
        role: PeerAuthRole::Server {
            dns_name: "sigy-remote.invalid",
        },
        profile,
        end_entity,
        intermediates,
        trust_roots,
        crls,
        revoked_serials,
        now: UnixTime::since_unix_epoch(Duration::from_secs(VALID_NOW_SECS)),
        proof_of_possession,
    })
}

#[test]
fn offline_qualification_classical_validity_wrong_root_and_revocation() -> TestResult {
    let pop_msg = b"sigy-tls13-pop-transcript";
    let fx = build_classical_fixture_set(pop_msg)?;
    let old_pop = ProofOfPossessionInput::Tls13Signature {
        message: pop_msg,
        scheme: SignatureScheme::ECDSA_NISTP256_SHA256,
        signature: &fx.old_sig,
    };

    let receipt = qualify_server_offline(
        PeerAuthProfile::ClassicalVerified,
        &fx.old_leaf,
        &[],
        std::slice::from_ref(&fx.old_root),
        &[],
        &[],
        old_pop,
    )?;
    assert!(receipt.key_exchange_separate);
    assert_eq!(receipt.summary.posture, PeerAuthPosture::ClassicalOnly);
    assert!(receipt.summary.proof_of_possession_verified);

    assert!(matches!(
        qualify_server_offline(
            PeerAuthProfile::ClassicalVerified,
            &fx.old_leaf,
            &[],
            std::slice::from_ref(&fx.new_root),
            &[],
            &[],
            ProofOfPossessionInput::Missing,
        ),
        Err(PeerAuthError::UntrustedChain { .. })
    ));

    let expired = issue_cert(
        &CertSpec {
            serial: 0x1003,
            subject_cn: "sigy-remote.invalid",
            issuer_cn: "sigy-old-root.invalid",
            not_before_utc: EXPIRED_NOT_BEFORE,
            not_after_utc: EXPIRED_NOT_AFTER,
            usage: CertUsage::ServerLeaf {
                dns_name: "sigy-remote.invalid",
            },
        },
        &fx.old_leaf_key,
        &fx.old_root_key,
    )?;
    assert!(matches!(
        qualify_server_offline(
            PeerAuthProfile::ClassicalVerified,
            &expired,
            &[],
            std::slice::from_ref(&fx.old_root),
            &[],
            &[],
            ProofOfPossessionInput::Missing,
        ),
        Err(PeerAuthError::CertificateExpired { index: 0, .. })
    ));

    let future = issue_cert(
        &CertSpec {
            serial: 0x1004,
            subject_cn: "sigy-remote.invalid",
            issuer_cn: "sigy-old-root.invalid",
            not_before_utc: FUTURE_NOT_BEFORE,
            not_after_utc: FUTURE_NOT_AFTER,
            usage: CertUsage::ServerLeaf {
                dns_name: "sigy-remote.invalid",
            },
        },
        &fx.old_leaf_key,
        &fx.old_root_key,
    )?;
    assert!(matches!(
        qualify_server_offline(
            PeerAuthProfile::ClassicalVerified,
            &future,
            &[],
            std::slice::from_ref(&fx.old_root),
            &[],
            &[],
            ProofOfPossessionInput::Missing,
        ),
        Err(PeerAuthError::CertificateNotYetValid { index: 0, .. })
    ));
    Ok(())
}

#[test]
fn offline_qualification_classical_revocation_serial_and_crl() -> TestResult {
    let pop_msg = b"sigy-tls13-pop-transcript";
    let fx = build_classical_fixture_set(pop_msg)?;
    assert!(matches!(
        qualify_server_offline(
            PeerAuthProfile::ClassicalVerified,
            &fx.old_leaf,
            &[],
            std::slice::from_ref(&fx.old_root),
            &[],
            &["10:01".to_owned()],
            ProofOfPossessionInput::Missing,
        ),
        Err(PeerAuthError::RevokedSerial { index: 0, .. })
    ));
    let crl = issue_crl(
        "sigy-old-root.invalid",
        VALID_NOT_BEFORE,
        VALID_NOT_AFTER,
        &[(0x1001, "260101000000Z")],
        &fx.old_root_key,
    )?;
    assert!(matches!(
        qualify_server_offline(
            PeerAuthProfile::ClassicalVerified,
            &fx.old_leaf,
            &[],
            std::slice::from_ref(&fx.old_root),
            std::slice::from_ref(&crl),
            &[],
            ProofOfPossessionInput::Missing,
        ),
        Err(PeerAuthError::RevokedByCrl { .. })
    ));
    Ok(())
}

#[test]
fn offline_qualification_classical_rotation_and_pq_refusal() -> TestResult {
    let pop_msg = b"sigy-tls13-pop-transcript";
    let fx = build_classical_fixture_set(pop_msg)?;
    let old_pop = ProofOfPossessionInput::Tls13Signature {
        message: pop_msg,
        scheme: SignatureScheme::ECDSA_NISTP256_SHA256,
        signature: &fx.old_sig,
    };
    let new_pop = ProofOfPossessionInput::Tls13Signature {
        message: pop_msg,
        scheme: SignatureScheme::ECDSA_NISTP256_SHA256,
        signature: &fx.new_sig,
    };

    let dual = [fx.old_root.clone(), fx.new_root.clone()];
    for (leaf, pop) in [(&fx.old_leaf, old_pop), (&fx.new_leaf, new_pop)] {
        let rotated = qualify_server_offline(
            PeerAuthProfile::ClassicalVerified,
            leaf,
            &[],
            &dual,
            &[],
            &[],
            pop,
        )?;
        assert_eq!(rotated.trust_root_count, 2);
    }
    assert!(
        qualify_server_offline(
            PeerAuthProfile::ClassicalVerified,
            &fx.new_leaf,
            &[],
            std::slice::from_ref(&fx.new_root),
            &[],
            &[],
            new_pop,
        )
        .is_ok()
    );
    assert!(matches!(
        qualify_server_offline(
            PeerAuthProfile::PqAuthRequired,
            &fx.old_leaf,
            &[],
            std::slice::from_ref(&fx.old_root),
            &[],
            &[],
            old_pop,
        ),
        Err(PeerAuthError::ClassicalAuthRefused {
            index: 0,
            profile: PeerAuthProfile::PqAuthRequired,
            ..
        })
    ));
    Ok(())
}

struct MlDsa87FixtureSet {
    primary_root_key: TestKey,
    primary_inter_key: TestKey,
    primary_root: CertificateDer<'static>,
    primary_inter: CertificateDer<'static>,
    primary_leaf: CertificateDer<'static>,
    rotated_root: CertificateDer<'static>,
    rotated_leaf: CertificateDer<'static>,
    primary_sig: Vec<u8>,
    rotated_sig: Vec<u8>,
}

fn build_ml_dsa_87_fixture_set(
    pop_msg: &[u8],
) -> Result<MlDsa87FixtureSet, Box<dyn std::error::Error>> {
    let primary_root_key = TestKey::generate_ml_dsa_87()?;
    let primary_inter_key = TestKey::generate_ml_dsa_87()?;
    let primary_leaf_key = TestKey::generate_ml_dsa_87()?;
    let rotated_root_key = TestKey::generate_ml_dsa_87()?;
    let rotated_leaf_key = TestKey::generate_ml_dsa_87()?;

    let primary_root = issue_cert(
        &CertSpec {
            serial: 0x2001,
            subject_cn: "sigy-pq-root-a.invalid",
            issuer_cn: "sigy-pq-root-a.invalid",
            not_before_utc: VALID_NOT_BEFORE,
            not_after_utc: VALID_NOT_AFTER,
            usage: CertUsage::Ca,
        },
        &primary_root_key,
        &primary_root_key,
    )?;
    let primary_inter = issue_cert(
        &CertSpec {
            serial: 0x2002,
            subject_cn: "sigy-pq-inter-a.invalid",
            issuer_cn: "sigy-pq-root-a.invalid",
            not_before_utc: VALID_NOT_BEFORE,
            not_after_utc: VALID_NOT_AFTER,
            usage: CertUsage::Ca,
        },
        &primary_inter_key,
        &primary_root_key,
    )?;
    let primary_leaf = issue_cert(
        &CertSpec {
            serial: 0x2003,
            subject_cn: "sigy-remote.invalid",
            issuer_cn: "sigy-pq-inter-a.invalid",
            not_before_utc: VALID_NOT_BEFORE,
            not_after_utc: VALID_NOT_AFTER,
            usage: CertUsage::ServerLeaf {
                dns_name: "sigy-remote.invalid",
            },
        },
        &primary_leaf_key,
        &primary_inter_key,
    )?;
    let rotated_root = issue_cert(
        &CertSpec {
            serial: 0x3001,
            subject_cn: "sigy-pq-root-b.invalid",
            issuer_cn: "sigy-pq-root-b.invalid",
            not_before_utc: VALID_NOT_BEFORE,
            not_after_utc: VALID_NOT_AFTER,
            usage: CertUsage::Ca,
        },
        &rotated_root_key,
        &rotated_root_key,
    )?;
    let rotated_leaf = issue_cert(
        &CertSpec {
            serial: 0x3002,
            subject_cn: "sigy-remote.invalid",
            issuer_cn: "sigy-pq-root-b.invalid",
            not_before_utc: VALID_NOT_BEFORE,
            not_after_utc: VALID_NOT_AFTER,
            usage: CertUsage::ServerLeaf {
                dns_name: "sigy-remote.invalid",
            },
        },
        &rotated_leaf_key,
        &rotated_root_key,
    )?;
    let primary_sig = primary_leaf_key.sign(pop_msg)?;
    let rotated_sig = rotated_leaf_key.sign(pop_msg)?;
    Ok(MlDsa87FixtureSet {
        primary_root_key,
        primary_inter_key,
        primary_root,
        primary_inter,
        primary_leaf,
        rotated_root,
        rotated_leaf,
        primary_sig,
        rotated_sig,
    })
}

#[test]
fn offline_qualification_ml_dsa_87_three_tier_pop_and_revocation() -> TestResult {
    let pop_msg = b"sigy-pq-tls13-certificate-verify";
    let fx = build_ml_dsa_87_fixture_set(pop_msg)?;
    let primary_pop = ProofOfPossessionInput::Tls13Signature {
        message: pop_msg,
        scheme: SignatureScheme::ML_DSA_87,
        signature: &fx.primary_sig,
    };

    let receipt = qualify_server_offline(
        PeerAuthProfile::PqAuthRequired,
        &fx.primary_leaf,
        std::slice::from_ref(&fx.primary_inter),
        std::slice::from_ref(&fx.primary_root),
        &[],
        &[],
        primary_pop,
    )?;
    assert_eq!(receipt.summary.posture, PeerAuthPosture::PostQuantumMlDsa);
    assert_eq!(
        receipt.summary.leaf_signature_family,
        CertSignatureFamily::MlDsa87
    );
    assert_eq!(receipt.summary.chain_len, 2);
    assert!(receipt.summary.proof_of_possession_verified);
    assert!(receipt.provider.ml_dsa_87.is_supported());
    assert!(!receipt.provider.rfc10073_composite.is_supported());

    assert!(matches!(
        qualify_server_offline(
            PeerAuthProfile::PqAuthRequired,
            &fx.primary_leaf,
            std::slice::from_ref(&fx.primary_inter),
            std::slice::from_ref(&fx.primary_root),
            &[],
            &[],
            ProofOfPossessionInput::Missing,
        ),
        Err(PeerAuthError::ProofOfPossessionFailed { .. })
    ));
    let mut bad_sig = fx.primary_sig.clone();
    bad_sig[0] ^= 0xFF;
    assert!(matches!(
        qualify_server_offline(
            PeerAuthProfile::PqAuthRequired,
            &fx.primary_leaf,
            std::slice::from_ref(&fx.primary_inter),
            std::slice::from_ref(&fx.primary_root),
            &[],
            &[],
            ProofOfPossessionInput::Tls13Signature {
                message: pop_msg,
                scheme: SignatureScheme::ML_DSA_87,
                signature: &bad_sig,
            },
        ),
        Err(PeerAuthError::ProofOfPossessionFailed { .. })
    ));

    let root_crl = issue_crl(
        "sigy-pq-root-a.invalid",
        VALID_NOT_BEFORE,
        VALID_NOT_AFTER,
        &[],
        &fx.primary_root_key,
    )?;
    let inter_crl = issue_crl(
        "sigy-pq-inter-a.invalid",
        VALID_NOT_BEFORE,
        VALID_NOT_AFTER,
        &[(0x2003, "260601000000Z")],
        &fx.primary_inter_key,
    )?;
    assert!(matches!(
        qualify_server_offline(
            PeerAuthProfile::PqAuthRequired,
            &fx.primary_leaf,
            std::slice::from_ref(&fx.primary_inter),
            std::slice::from_ref(&fx.primary_root),
            &[root_crl, inter_crl],
            &[],
            primary_pop,
        ),
        Err(PeerAuthError::RevokedByCrl { .. })
    ));
    Ok(())
}

#[test]
fn offline_qualification_ml_dsa_87_trust_root_rotation() -> TestResult {
    let pop_msg = b"sigy-pq-tls13-certificate-verify";
    let fx = build_ml_dsa_87_fixture_set(pop_msg)?;
    let primary_pop = ProofOfPossessionInput::Tls13Signature {
        message: pop_msg,
        scheme: SignatureScheme::ML_DSA_87,
        signature: &fx.primary_sig,
    };
    let rotated_pop = ProofOfPossessionInput::Tls13Signature {
        message: pop_msg,
        scheme: SignatureScheme::ML_DSA_87,
        signature: &fx.rotated_sig,
    };

    let dual = [fx.primary_root, fx.rotated_root.clone()];
    assert!(
        qualify_server_offline(
            PeerAuthProfile::PqAuthRequired,
            &fx.primary_leaf,
            std::slice::from_ref(&fx.primary_inter),
            &dual,
            &[],
            &[],
            primary_pop,
        )
        .is_ok()
    );
    assert!(
        qualify_server_offline(
            PeerAuthProfile::PqAuthRequired,
            &fx.rotated_leaf,
            &[],
            &dual,
            &[],
            &[],
            rotated_pop,
        )
        .is_ok()
    );
    assert!(matches!(
        qualify_server_offline(
            PeerAuthProfile::PqAuthRequired,
            &fx.primary_leaf,
            std::slice::from_ref(&fx.primary_inter),
            std::slice::from_ref(&fx.rotated_root),
            &[],
            &[],
            primary_pop,
        ),
        Err(PeerAuthError::UntrustedChain { .. })
    ));
    Ok(())
}

#[test]
fn offline_qualification_rejects_mixed_chain_and_ml_dsa_44() -> TestResult {
    let pq_root_key = TestKey::generate_ml_dsa_87()?;
    let ec_inter_key = TestKey::generate_ecdsa_p256()?;
    let pq_leaf_key = TestKey::generate_ml_dsa_87()?;
    let mldsa44_key = TestKey::generate_ml_dsa_44()?;

    let pq_root = issue_cert(
        &CertSpec {
            serial: 0x4001,
            subject_cn: "sigy-pq-root.invalid",
            issuer_cn: "sigy-pq-root.invalid",
            not_before_utc: VALID_NOT_BEFORE,
            not_after_utc: VALID_NOT_AFTER,
            usage: CertUsage::Ca,
        },
        &pq_root_key,
        &pq_root_key,
    )?;
    let mixed_leaf = issue_cert(
        &CertSpec {
            serial: 0x4002,
            subject_cn: "sigy-remote.invalid",
            issuer_cn: "sigy-ec-inter.invalid",
            not_before_utc: VALID_NOT_BEFORE,
            not_after_utc: VALID_NOT_AFTER,
            usage: CertUsage::ServerLeaf {
                dns_name: "sigy-remote.invalid",
            },
        },
        &pq_leaf_key,
        &ec_inter_key,
    )?;
    assert!(matches!(
        qualify_server_offline(
            PeerAuthProfile::PqAuthRequired,
            &mixed_leaf,
            &[],
            std::slice::from_ref(&pq_root),
            &[],
            &[],
            ProofOfPossessionInput::Missing,
        ),
        Err(PeerAuthError::MissingRequiredComponent { index: 0, .. })
    ));

    let mldsa44_leaf = issue_cert(
        &CertSpec {
            serial: 0x4003,
            subject_cn: "sigy-remote.invalid",
            issuer_cn: "sigy-mldsa44.invalid",
            not_before_utc: VALID_NOT_BEFORE,
            not_after_utc: VALID_NOT_AFTER,
            usage: CertUsage::ServerLeaf {
                dns_name: "sigy-remote.invalid",
            },
        },
        &mldsa44_key,
        &mldsa44_key,
    )?;
    assert!(matches!(
        qualify_server_offline(
            PeerAuthProfile::PqAuthRequired,
            &mldsa44_leaf,
            &[],
            std::slice::from_ref(&mldsa44_leaf),
            &[],
            &[],
            ProofOfPossessionInput::Missing,
        ),
        Err(PeerAuthError::MissingRequiredComponent { index: 0, .. })
    ));
    Ok(())
}

#[test]
fn offline_qualification_rejects_missing_composite_component_and_unsupported_pq_oids() -> TestResult
{
    let now = UnixTime::since_unix_epoch(Duration::from_secs(VALID_NOW_SECS));
    let pq_root_key = TestKey::generate_ml_dsa_87()?;
    let pq_root = issue_cert(
        &CertSpec {
            serial: 0x4010,
            subject_cn: "sigy-pq-root.invalid",
            issuer_cn: "sigy-pq-root.invalid",
            not_before_utc: VALID_NOT_BEFORE,
            not_after_utc: VALID_NOT_AFTER,
            usage: CertUsage::Ca,
        },
        &pq_root_key,
        &pq_root_key,
    )?;

    let truncated_composite = build_synthetic_oid_cert(
        0x4004,
        OID_RFC10073_MLDSA87_ECDSA_P384,
        128,
        128,
        VALID_NOT_BEFORE,
        VALID_NOT_AFTER,
    );
    assert!(matches!(
        qualify_peer_auth_offline(&OfflinePeerAuthInput {
            role: PeerAuthRole::Client,
            profile: PeerAuthProfile::PqAuthRequired,
            end_entity: &truncated_composite,
            intermediates: &[],
            trust_roots: std::slice::from_ref(&pq_root),
            crls: &[],
            revoked_serials: &[],
            now,
            proof_of_possession: ProofOfPossessionInput::Missing,
        }),
        Err(PeerAuthError::MissingRequiredComponent { index: 0, .. })
    ));

    let full_composite = build_synthetic_oid_cert(
        0x4005,
        OID_RFC10073_MLDSA87_ECDSA_P384,
        2700,
        4750,
        VALID_NOT_BEFORE,
        VALID_NOT_AFTER,
    );
    let caps = provider_capabilities();
    assert!(!caps.rfc10073_composite.is_supported());
    assert!(matches!(
        qualify_peer_auth_offline(&OfflinePeerAuthInput {
            role: PeerAuthRole::Client,
            profile: PeerAuthProfile::PqAuthRequired,
            end_entity: &full_composite,
            intermediates: &[],
            trust_roots: std::slice::from_ref(&pq_root),
            crls: &[],
            revoked_serials: &[],
            now,
            proof_of_possession: ProofOfPossessionInput::Missing,
        }),
        Err(PeerAuthError::UnsupportedProviderAlgorithm {
            family: CertSignatureFamily::Rfc10073Composite,
            ..
        })
    ));

    let slh_cert = build_synthetic_oid_cert(
        0x4006,
        OID_SLH_DSA_SHA2_128S,
        32,
        7856,
        VALID_NOT_BEFORE,
        VALID_NOT_AFTER,
    );
    assert!(!caps.slh_dsa_x509.is_supported());
    assert!(matches!(
        qualify_peer_auth_offline(&OfflinePeerAuthInput {
            role: PeerAuthRole::Client,
            profile: PeerAuthProfile::PqAuthRequired,
            end_entity: &slh_cert,
            intermediates: &[],
            trust_roots: std::slice::from_ref(&pq_root),
            crls: &[],
            revoked_serials: &[],
            now,
            proof_of_possession: ProofOfPossessionInput::Missing,
        }),
        Err(PeerAuthError::UnsupportedProviderAlgorithm {
            family: CertSignatureFamily::SlhDsa,
            ..
        })
    ));
    Ok(())
}

struct LivePqMaterial {
    dir: tempfile::TempDir,
    root_der: CertificateDer<'static>,
    srv_cfg: RemoteTlsServerConfig,
    cli_cfg: RemoteTlsClientConfig,
    root_crl_path: PathBuf,
    inter_crl_path: PathBuf,
}

fn build_live_ml_dsa_87_material() -> Result<LivePqMaterial, Box<dyn std::error::Error>> {
    let root_key = TestKey::generate_ml_dsa_87()?;
    let inter_key = TestKey::generate_ml_dsa_87()?;
    let srv_key = TestKey::generate_ml_dsa_87()?;
    let cli_key = TestKey::generate_ml_dsa_87()?;

    let root = issue_cert(
        &CertSpec {
            serial: 0x5001,
            subject_cn: "sigy-live-pq-root.invalid",
            issuer_cn: "sigy-live-pq-root.invalid",
            not_before_utc: VALID_NOT_BEFORE,
            not_after_utc: VALID_NOT_AFTER,
            usage: CertUsage::Ca,
        },
        &root_key,
        &root_key,
    )?;
    let inter = issue_cert(
        &CertSpec {
            serial: 0x5002,
            subject_cn: "sigy-live-pq-inter.invalid",
            issuer_cn: "sigy-live-pq-root.invalid",
            not_before_utc: VALID_NOT_BEFORE,
            not_after_utc: VALID_NOT_AFTER,
            usage: CertUsage::Ca,
        },
        &inter_key,
        &root_key,
    )?;
    let srv_leaf = issue_cert(
        &CertSpec {
            serial: 0x5003,
            subject_cn: "sigy-remote.invalid",
            issuer_cn: "sigy-live-pq-inter.invalid",
            not_before_utc: VALID_NOT_BEFORE,
            not_after_utc: VALID_NOT_AFTER,
            usage: CertUsage::ServerLeaf {
                dns_name: "sigy-remote.invalid",
            },
        },
        &srv_key,
        &inter_key,
    )?;
    let cli_leaf = issue_cert(
        &CertSpec {
            serial: 0x5004,
            subject_cn: "sigy-client.invalid",
            issuer_cn: "sigy-live-pq-inter.invalid",
            not_before_utc: VALID_NOT_BEFORE,
            not_after_utc: VALID_NOT_AFTER,
            usage: CertUsage::ClientLeaf {
                dns_name: "sigy-client.invalid",
            },
        },
        &cli_key,
        &inter_key,
    )?;
    let root_crl = issue_crl(
        "sigy-live-pq-root.invalid",
        VALID_NOT_BEFORE,
        VALID_NOT_AFTER,
        &[],
        &root_key,
    )?;
    let inter_crl = issue_crl(
        "sigy-live-pq-inter.invalid",
        VALID_NOT_BEFORE,
        VALID_NOT_AFTER,
        &[(0x5004, "260601000000Z")],
        &inter_key,
    )?;

    write_live_pq_files(
        root,
        &LivePqBytes {
            inter: inter.as_ref(),
            srv_leaf: srv_leaf.as_ref(),
            srv_key: &srv_key.pkcs8_der()?,
            cli_leaf: cli_leaf.as_ref(),
            cli_key: &cli_key.pkcs8_der()?,
            root_crl: root_crl.as_ref(),
            inter_crl: inter_crl.as_ref(),
        },
    )
}

struct LivePqBytes<'a> {
    inter: &'a [u8],
    srv_leaf: &'a [u8],
    srv_key: &'a [u8],
    cli_leaf: &'a [u8],
    cli_key: &'a [u8],
    root_crl: &'a [u8],
    inter_crl: &'a [u8],
}

fn write_live_pq_files(
    root: CertificateDer<'static>,
    raw: &LivePqBytes<'_>,
) -> Result<LivePqMaterial, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let ca_path = dir.path().join("pq-ca.der");
    let srv_chain_path = dir.path().join("pq-srv-chain.pem");
    let srv_key_path = dir.path().join("pq-srv-key.der");
    let cli_chain_path = dir.path().join("pq-cli-chain.pem");
    let cli_key_path = dir.path().join("pq-cli-key.der");
    let root_crl_path = dir.path().join("pq-root.crl");
    let inter_crl_path = dir.path().join("pq-inter.crl");
    std::fs::write(&ca_path, root.as_ref())?;
    std::fs::write(
        &srv_chain_path,
        encode_pem("CERTIFICATE", &[raw.srv_leaf, raw.inter]),
    )?;
    std::fs::write(&srv_key_path, raw.srv_key)?;
    std::fs::write(
        &cli_chain_path,
        encode_pem("CERTIFICATE", &[raw.cli_leaf, raw.inter]),
    )?;
    std::fs::write(&cli_key_path, raw.cli_key)?;
    std::fs::write(&root_crl_path, raw.root_crl)?;
    std::fs::write(&inter_crl_path, raw.inter_crl)?;

    Ok(LivePqMaterial {
        dir,
        root_der: root,
        srv_cfg: RemoteTlsServerConfig {
            cert_chain_path: srv_chain_path,
            private_key_path: srv_key_path,
            client_ca_path: ca_path.clone(),
            require_pq_hybrid: true,
        },
        cli_cfg: RemoteTlsClientConfig {
            ca_cert_path: ca_path,
            client_cert_path: cli_chain_path,
            client_key_path: cli_key_path,
            require_pq_hybrid: true,
        },
        root_crl_path,
        inter_crl_path,
    })
}

async fn assert_live_handshake_rejected(
    acceptor: tokio_rustls::TlsAcceptor,
    connector: TlsConnector,
) -> TestResult {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?;
    let addr = listener.local_addr()?;
    let srv_task = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await?;
        acceptor.accept(tcp).await
    });
    let tcp = TcpStream::connect(addr).await?;
    let sni = ServerName::try_from("sigy-remote.invalid".to_owned())?;
    let client_res = connector.connect(sni, tcp).await;
    let server_res = srv_task.await?;
    assert!(server_res.is_err());
    if let Ok(mut stream) = client_res {
        let mut buf = [0_u8; 1];
        assert!(stream.read(&mut buf).await.is_err() || stream.write_all(b"x").await.is_err());
    }
    Ok(())
}

#[tokio::test]
async fn live_loopback_ml_dsa_87_mtls_succeeds_over_x25519_and_cnsa_kex() -> TestResult {
    let mat = build_live_ml_dsa_87_material()?;
    for (kex_policy, expected_group) in [
        (KeyExchangePolicy::StrictX25519MlKem768, "X25519MLKEM768"),
        (
            KeyExchangePolicy::StrictSecP384r1MlKem1024,
            "secp384r1MLKEM1024",
        ),
    ] {
        let policy = RemoteTlsPolicy {
            key_exchange: kex_policy,
            peer_auth: PeerAuthProfile::PqAuthRequired,
            revoked_serials: Vec::new(),
            crl_paths: Vec::new(),
        };
        let acceptor = build_server_acceptor_with_policy(&mat.srv_cfg, &policy)?;
        let connector = build_client_connector_with_policy(&mat.cli_cfg, &policy)?;
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await?;
        let addr = listener.local_addr()?;

        let server_task = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await?;
            let mut tls = acceptor.accept(tcp).await?;
            let info = inspect_connection(tls.get_ref().1);
            let mut buf = [0_u8; 4];
            tls.read_exact(&mut buf).await?;
            tls.write_all(b"pong").await?;
            tls.shutdown().await?;
            Ok::<_, std::io::Error>((info, buf))
        });

        let tcp = TcpStream::connect(addr).await?;
        let sni = ServerName::try_from("sigy-remote.invalid".to_owned())?;
        let mut client_tls = connector.connect(sni, tcp).await?;
        let client_info = inspect_connection(client_tls.get_ref().1);
        client_tls.write_all(b"ping").await?;
        let mut reply = [0_u8; 4];
        client_tls.read_exact(&mut reply).await?;
        client_tls.shutdown().await?;
        let (server_info, received) = server_task.await??;

        assert_eq!(&received, b"ping");
        assert_eq!(&reply, b"pong");
        for info in [&client_info, &server_info] {
            assert_eq!(info.protocol_version, "TLSv1.3");
            assert!(info.pq_hybrid);
            assert_eq!(info.key_exchange_group, expected_group);
            let auth = info.peer_auth.as_ref().ok_or("missing peer_auth")?;
            assert_eq!(auth.posture, PeerAuthPosture::PostQuantumMlDsa);
            assert_eq!(auth.leaf_signature_family, CertSignatureFamily::MlDsa87);
            assert_eq!(auth.chain_len, 2);
            assert!(auth.proof_of_possession_verified);
        }
    }
    Ok(())
}

#[tokio::test]
async fn live_loopback_pq_auth_refuses_revoked_serial_crl_and_classical_client() -> TestResult {
    let mat = build_live_ml_dsa_87_material()?;
    let clean_policy = RemoteTlsPolicy {
        key_exchange: KeyExchangePolicy::StrictX25519MlKem768,
        peer_auth: PeerAuthProfile::PqAuthRequired,
        revoked_serials: Vec::new(),
        crl_paths: Vec::new(),
    };
    let clean_connector = build_client_connector_with_policy(&mat.cli_cfg, &clean_policy)?;

    // 1. Revoked serial deny-list rejects live ML-DSA-87 client.
    let deny_policy = RemoteTlsPolicy {
        revoked_serials: vec!["50:04".to_owned()],
        ..clean_policy.clone()
    };
    let deny_acceptor = build_server_acceptor_with_policy(&mat.srv_cfg, &deny_policy)?;
    assert_live_handshake_rejected(deny_acceptor, clean_connector.clone()).await?;

    // 2. Signed ML-DSA-87 CRL rejects live revoked client.
    let crl_policy = RemoteTlsPolicy {
        crl_paths: vec![mat.root_crl_path.clone(), mat.inter_crl_path.clone()],
        ..clean_policy.clone()
    };
    let crl_acceptor = build_server_acceptor_with_policy(&mat.srv_cfg, &crl_policy)?;
    assert_live_handshake_rejected(crl_acceptor, clean_connector).await?;

    // 3. Classical-only ECDSA client fails against PqAuthRequired ML-DSA-87 server.
    let dual_ca = mat.dir.path().join("dual-ca.pem");
    std::fs::write(
        &dual_ca,
        encode_pem(
            "CERTIFICATE",
            &[
                mat.root_der.as_ref(),
                include_bytes!("fixtures/mtls/ca-cert.der").as_slice(),
            ],
        ),
    )?;
    let mut srv_dual_cfg = mat.srv_cfg.clone();
    srv_dual_cfg.client_ca_path = dual_ca.clone();
    let pq_acceptor = build_server_acceptor_with_policy(&srv_dual_cfg, &clean_policy)?;
    let classical_client_cfg = RemoteTlsClientConfig {
        ca_cert_path: dual_ca,
        client_cert_path: mtls_fixture_dir().join("client-cert.der"),
        client_key_path: mtls_fixture_dir().join("client-key.der"),
        require_pq_hybrid: true,
    };
    let classical_connector =
        sigy_service::remote_tls::build_client_connector(&classical_client_cfg)?;
    assert_live_handshake_rejected(pq_acceptor, classical_connector).await
}

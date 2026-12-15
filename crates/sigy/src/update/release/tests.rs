use std::{
    collections::HashMap,
    fs,
    io::Cursor,
    net::SocketAddr,
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use sigy_service::sources::{NetworkScope, RedirectPolicy};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

use super::{
    archive::test_helpers::build_tar_gz,
    signature::{ReleaseTrustPolicy, SIGNATURE_ASSET_NAME, test_helpers::TestSignerSet},
    *,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct StubResponse {
    content_type: &'static str,
    body: Vec<u8>,
}

struct StubServer {
    address: SocketAddr,
    asset_hits: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl StubServer {
    fn endpoint(&self, path: &str) -> ReleaseEndpoint {
        ReleaseEndpoint {
            releases_url: format!("http://127.0.0.1:{}{path}", self.address.port()),
            network: NetworkScope::PinnedAddress {
                address: self.address.ip(),
            },
            redirects: RedirectPolicy::SameOrigin,
        }
    }
}

impl Drop for StubServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[test]
fn install_mode_detection_classifies_source_packaged_and_package_manager() -> TestResult {
    let sha = "a".repeat(40);
    let temp = tempfile::tempdir()?;
    let cargo_home = temp.path().join("cargo-home");
    let cargo_bin_sigy = cargo_home.join("bin").join("sigy");
    let standalone = temp.path().join("local").join("bin").join("sigy");

    // Package manager locations always classify as PackageManager even with commit metadata.
    for managed in [
        "/opt/homebrew/Cellar/sigy/0.1.0/bin/sigy",
        "/usr/bin/sigy",
        "/nix/store/012345-sigy/bin/sigy",
        "/snap/bin/sigy",
        r"C:\Users\tester\scoop\shims\sigy.exe",
        r"C:\ProgramData\chocolatey\bin\sigy.exe",
        r"C:\Users\tester\AppData\Local\Microsoft\WinGet\Packages\sigy\sigy.exe",
    ] {
        assert_eq!(
            detect_install_mode(Path::new(managed), Some(&sha), Some(&cargo_home), true),
            InstallMode::PackageManager,
            "{managed}"
        );
    }

    // Embedded commit -> SourceCheckout.
    assert_eq!(
        detect_install_mode(&standalone, Some(&sha), Some(&cargo_home), false),
        InstallMode::SourceCheckout
    );

    // Cargo target tree inside git workspace -> SourceCheckout.
    let checkout = temp.path().join("repo");
    fs::create_dir_all(checkout.join(".git"))?;
    fs::write(checkout.join("Cargo.toml"), "[workspace]\n")?;
    let debug_bin = checkout.join("target").join("debug").join("sigy");
    assert_eq!(
        detect_install_mode(&debug_bin, None, None, false),
        InstallMode::SourceCheckout
    );

    // CARGO_HOME/bin with recorded installed-commit -> SourceCheckout.
    assert_eq!(
        detect_install_mode(&cargo_bin_sigy, None, Some(&cargo_home), true),
        InstallMode::SourceCheckout
    );

    // Standalone binary without checkout provenance -> PackagedBinary.
    assert_eq!(
        detect_install_mode(&standalone, None, Some(&cargo_home), false),
        InstallMode::PackagedBinary
    );
    Ok(())
}

#[test]
fn version_parsing_precedence_and_sha256sums_validation() -> TestResult {
    let dev = ReleaseVersion::parse("v0.1.0-dev.20261215")?;
    let rc = ReleaseVersion::parse("v0.1.0-rc.1")?;
    let stable = ReleaseVersion::parse("v0.1.0")?;
    let next = ReleaseVersion::parse("0.2.0")?;
    assert!(dev.is_source_only_dev_checkpoint());
    assert!(!rc.is_source_only_dev_checkpoint());
    assert!(!stable.is_source_only_dev_checkpoint());
    assert!(dev < rc);
    assert!(rc < stable);
    assert!(stable < next);

    for bad in ["", "v01.0.0", "1.2", "1.2.3.4", "1.2.3+build", "1.2.3-"] {
        assert!(ReleaseVersion::parse(bad).is_err(), "{bad}");
    }

    let valid_sha = sha256_hex(b"verified-payload");
    let sums = parse_sha256sums(&format!(
        "{}  sigy-1.0.0-x86_64-unknown-linux-gnu.tar.gz\n{} *sigy-1.0.0-x86_64-pc-windows-msvc.zip\n",
        valid_sha.to_ascii_uppercase(),
        valid_sha
    ))?;
    assert_eq!(sums.len(), 2);
    assert_eq!(
        sums.get("sigy-1.0.0-x86_64-unknown-linux-gnu.tar.gz")
            .map(String::as_str),
        Some(valid_sha.as_str())
    );
    assert_eq!(
        verify_asset_sha256(b"verified-payload", &valid_sha)?,
        valid_sha
    );
    assert!(verify_asset_sha256(b"tampered-payload", &valid_sha).is_err());

    for bad_sums in [
        "",
        "not-a-hash  file.zip\n",
        &format!("{valid_sha} ../escape.zip\n"),
        &format!("{valid_sha}  dir/escape.zip\n"),
        &format!("{valid_sha}  dup.zip\n{}  dup.zip\n", "0".repeat(64)),
    ] {
        assert!(parse_sha256sums(bad_sums).is_err(), "{bad_sums:?}");
    }

    // Draft and non-HTTPS production URLs are refused.
    let draft = br#"{"tag_name":"v1.0.0","html_url":"https://github.com/blisspixel/sigy/releases/tag/v1.0.0","draft":true,"prerelease":false,"assets":[]}"#;
    assert!(parse_github_release(draft, false).is_err());
    let http_url = br#"{"tag_name":"v1.0.0","html_url":"http://github.com/blisspixel/sigy/releases/tag/v1.0.0","draft":false,"prerelease":false,"assets":[]}"#;
    assert!(parse_github_release(http_url, false).is_err());
    Ok(())
}

#[tokio::test]
async fn loopback_release_flows_cover_current_available_check_only_source_only_and_package_manager()
-> TestResult {
    let triple = "x86_64-unknown-linux-gnu";
    let asset_name = "sigy-1.2.0-x86_64-unknown-linux-gnu.tar.gz";
    let binary_payload = b"\x7fELF-qualified-release-binary-v1.2.0";
    let asset_bytes = build_tar_gz(&[(
        "sigy-1.2.0-x86_64-unknown-linux-gnu/sigy",
        b'0',
        binary_payload,
    )])?;
    let digest = sha256_hex(&asset_bytes);
    let signers = TestSignerSet::generate()?;
    let policy = signers.trust_policy();
    let checksums_bytes = format!("{digest}  {asset_name}\n").into_bytes();
    let sig_bytes = signers.sign_hybrid_ed25519_mldsa65("v1.2.0", &checksums_bytes)?;
    let server =
        start_release_fixture(asset_name, &asset_bytes, &checksums_bytes, &sig_bytes).await?;

    let temp = tempfile::tempdir()?;
    let sentinel = temp.path().join("sigy-bin");
    fs::write(&sentinel, b"sentinel-v1.0.0")?;

    // 1. Already current.
    let mut out = Vec::new();
    let mut empty = Cursor::new(Vec::<u8>::new());
    let current = execute(
        &ReleaseRunOptions {
            endpoint: &server.endpoint("/releases/latest"),
            trust_policy: &policy,
            installed_version: "1.2.0",
            install_mode: InstallMode::PackagedBinary,
            target_triple: triple,
            check_only: true,
            assume_yes: false,
            json: true,
            install_target: Some(&sentinel),
        },
        &mut empty,
        &mut out,
    )
    .await?;
    assert_eq!(current.status, "current");
    assert!(!current.changed);
    assert_eq!(server.asset_hits.load(Ordering::SeqCst), 0);

    // 2. Update available under --check (check-only leaves install untouched and does not download asset).
    let mut out = Vec::new();
    let err = execute(
        &ReleaseRunOptions {
            endpoint: &server.endpoint("/releases/latest"),
            trust_policy: &policy,
            installed_version: "1.0.0",
            install_mode: InstallMode::PackagedBinary,
            target_triple: triple,
            check_only: true,
            assume_yes: false,
            json: true,
            install_target: Some(&sentinel),
        },
        &mut empty,
        &mut out,
    )
    .await;
    assert!(err.is_err());
    let parsed: serde_json::Value = serde_json::from_slice(&out)?;
    assert_eq!(parsed["status"], "update_available");
    assert_eq!(parsed["latest_tag"], "v1.2.0");
    assert_eq!(parsed["asset_name"], asset_name);
    assert!(
        parsed["release_notes_url"]
            .as_str()
            .is_some_and(|u| u.contains("/releases/tag/v1.2.0"))
    );
    assert_eq!(fs::read(&sentinel)?, b"sentinel-v1.0.0");
    assert_eq!(server.asset_hits.load(Ordering::SeqCst), 0);

    // 3. Source-only dev checkpoint reports honest status under --check and refuses install.
    assert_source_only_and_package_manager(&server, &policy, triple, &sentinel).await
}

async fn assert_source_only_and_package_manager(
    server: &StubServer,
    policy: &ReleaseTrustPolicy,
    triple: &str,
    sentinel: &Path,
) -> TestResult {
    let mut empty = Cursor::new(Vec::<u8>::new());
    let mut out = Vec::new();
    let dev_check = execute(
        &ReleaseRunOptions {
            endpoint: &server.endpoint("/releases/dev"),
            trust_policy: policy,
            installed_version: "0.1.0-dev.20261208",
            install_mode: InstallMode::SourceCheckout,
            target_triple: triple,
            check_only: true,
            assume_yes: false,
            json: true,
            install_target: Some(sentinel),
        },
        &mut empty,
        &mut out,
    )
    .await?;
    assert_eq!(dev_check.status, "source_only_checkpoint");
    assert_eq!(dev_check.classification, "source_only_checkpoint");
    assert!(dev_check.guidance.contains("sigy update"));
    let mut out = Vec::new();
    assert!(
        execute(
            &ReleaseRunOptions {
                endpoint: &server.endpoint("/releases/dev"),
                trust_policy: policy,
                installed_version: "0.1.0-dev.20261208",
                install_mode: InstallMode::SourceCheckout,
                target_triple: triple,
                check_only: false,
                assume_yes: true,
                json: false,
                install_target: Some(sentinel),
            },
            &mut empty,
            &mut out,
        )
        .await
        .is_err()
    );
    assert_eq!(fs::read(sentinel)?, b"sentinel-v1.0.0");

    // 4. Package-manager managed binary refuses in-place replacement.
    let mut out = Vec::new();
    assert!(
        execute(
            &ReleaseRunOptions {
                endpoint: &server.endpoint("/releases/latest"),
                trust_policy: policy,
                installed_version: "1.0.0",
                install_mode: InstallMode::PackageManager,
                target_triple: triple,
                check_only: false,
                assume_yes: true,
                json: true,
                install_target: Some(sentinel),
            },
            &mut empty,
            &mut out,
        )
        .await
        .is_err()
    );
    let pm_json: serde_json::Value = serde_json::from_slice(&out)?;
    assert_eq!(pm_json["status"], "package_manager_managed");
    assert_eq!(fs::read(sentinel)?, b"sentinel-v1.0.0");
    Ok(())
}

#[tokio::test]
async fn checksum_mismatch_signature_failure_and_user_cancel_leave_sentinel_install_untouched()
-> TestResult {
    let triple = "x86_64-unknown-linux-gnu";
    let asset_name = "sigy-1.2.0-x86_64-unknown-linux-gnu.tar.gz";
    let extracted_binary = b"\x7fELF-verified-release-v1.2.0-binary";
    let archive_bytes = build_tar_gz(&[(
        "sigy-1.2.0-x86_64-unknown-linux-gnu/sigy",
        b'0',
        extracted_binary,
    )])?;
    let expected_sha = sha256_hex(&archive_bytes);
    let signers = TestSignerSet::generate()?;
    let policy = signers.trust_policy();
    let checksums_bytes = format!("{expected_sha}  {asset_name}\n").into_bytes();
    let sig_bytes = signers.sign_hybrid_ed25519_mldsa65("v1.2.0", &checksums_bytes)?;

    let temp = tempfile::tempdir()?;
    let sentinel = temp.path().join("sigy-sentinel");
    let original = b"original-sentinel-binary-v1.0.0";
    fs::write(&sentinel, original)?;

    // Case A: User declines confirmation after signature verification -> cancelled, 0 asset hits.
    let server =
        start_release_fixture(asset_name, &archive_bytes, &checksums_bytes, &sig_bytes).await?;
    let mut decline = Cursor::new(b"n\n".to_vec());
    let mut out = Vec::new();
    let cancelled = execute(
        &ReleaseRunOptions {
            endpoint: &server.endpoint("/releases/latest"),
            trust_policy: &policy,
            installed_version: "1.0.0",
            install_mode: InstallMode::PackagedBinary,
            target_triple: triple,
            check_only: false,
            assume_yes: false,
            json: false,
            install_target: Some(&sentinel),
        },
        &mut decline,
        &mut out,
    )
    .await;
    assert!(cancelled.is_err());
    let prompt_text = String::from_utf8(out)?;
    assert!(
        prompt_text.contains("/releases/tag/v1.2.0"),
        "{prompt_text}"
    );
    assert!(prompt_text.contains("ed25519, ml-dsa-65"), "{prompt_text}");
    assert!(prompt_text.contains(&expected_sha), "{prompt_text}");
    assert_eq!(fs::read(&sentinel)?, original);
    assert_eq!(server.asset_hits.load(Ordering::SeqCst), 0);

    // Case A2: Production empty trust policy fails closed before fetching asset.
    let mut empty = Cursor::new(Vec::<u8>::new());
    let mut out = Vec::new();
    let empty_policy = ReleaseTrustPolicy::production();
    let untrusted = execute(
        &ReleaseRunOptions {
            endpoint: &server.endpoint("/releases/latest"),
            trust_policy: &empty_policy,
            installed_version: "1.0.0",
            install_mode: InstallMode::PackagedBinary,
            target_triple: triple,
            check_only: false,
            assume_yes: true,
            json: true,
            install_target: Some(&sentinel),
        },
        &mut empty,
        &mut out,
    )
    .await;
    assert!(untrusted.is_err());
    assert_eq!(server.asset_hits.load(Ordering::SeqCst), 0);
    assert_eq!(fs::read(&sentinel)?, original);

    let fixture = ReleaseFixture {
        server: &server,
        signers: &signers,
        policy: &policy,
        triple,
        asset_name,
        archive_bytes: &archive_bytes,
        extracted_binary,
        expected_sha: &expected_sha,
        sentinel: &sentinel,
        original,
    };
    assert_mismatch_and_install(&fixture).await
}

struct ReleaseFixture<'a> {
    server: &'a StubServer,
    signers: &'a TestSignerSet,
    policy: &'a ReleaseTrustPolicy,
    triple: &'a str,
    asset_name: &'a str,
    archive_bytes: &'a [u8],
    extracted_binary: &'a [u8],
    expected_sha: &'a str,
    sentinel: &'a Path,
    original: &'a [u8],
}

async fn assert_mismatch_and_install(fixture: &ReleaseFixture<'_>) -> TestResult {
    // Case B: Signed manifest with mismatched asset digest -> refused before extraction/staging.
    let wrong_sha = "f".repeat(64);
    let wrong_checksums = format!("{wrong_sha}  {}\n", fixture.asset_name).into_bytes();
    let wrong_sig = fixture
        .signers
        .sign_hybrid_ed25519_mldsa65("v1.2.0", &wrong_checksums)?;
    let bad_server = start_release_fixture(
        fixture.asset_name,
        fixture.archive_bytes,
        &wrong_checksums,
        &wrong_sig,
    )
    .await?;
    let mut empty = Cursor::new(Vec::<u8>::new());
    let mut out = Vec::new();
    let mismatch = execute(
        &ReleaseRunOptions {
            endpoint: &bad_server.endpoint("/releases/latest"),
            trust_policy: fixture.policy,
            installed_version: "1.0.0",
            install_mode: InstallMode::PackagedBinary,
            target_triple: fixture.triple,
            check_only: false,
            assume_yes: true,
            json: true,
            install_target: Some(fixture.sentinel),
        },
        &mut empty,
        &mut out,
    )
    .await;
    let err_msg = mismatch
        .err()
        .ok_or("expected checksum mismatch")?
        .to_string();
    assert!(err_msg.contains("SHA-256 mismatch"), "{err_msg}");
    assert_eq!(fs::read(fixture.sentinel)?, fixture.original);

    // Case C: Interactive "yes" with valid hybrid PQ signatures & archive -> extracts & publishes binary.
    let mut accept = Cursor::new(b"yes\n".to_vec());
    let mut out = Vec::new();
    let installed = execute(
        &ReleaseRunOptions {
            endpoint: &fixture.server.endpoint("/releases/latest"),
            trust_policy: fixture.policy,
            installed_version: "1.0.0",
            install_mode: InstallMode::PackagedBinary,
            target_triple: fixture.triple,
            check_only: false,
            assume_yes: false,
            json: false,
            install_target: Some(fixture.sentinel),
        },
        &mut accept,
        &mut out,
    )
    .await?;
    assert_eq!(installed.status, "installed");
    assert!(installed.changed);
    assert_eq!(
        installed.verified_sha256.as_deref(),
        Some(fixture.expected_sha)
    );
    assert_eq!(installed.verified_signatures, vec!["ed25519", "ml-dsa-65"]);
    assert_eq!(fs::read(fixture.sentinel)?, fixture.extracted_binary);
    Ok(())
}

#[test]
fn release_http_fetch_ignores_inherited_proxy_environment_variables() -> TestResult {
    let proxy = std::net::TcpListener::bind("127.0.0.1:0")?;
    proxy.set_nonblocking(true)?;
    let proxy_url = format!("http://{}", proxy.local_addr()?);

    let mut command = Command::new(std::env::current_exe()?);
    command
        .args([
            "--exact",
            "update::release::tests::loopback_release_flows_cover_current_available_check_only_source_only_and_package_manager",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    for name in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        command.env(name, &proxy_url);
    }
    command.env("NO_PROXY", "").env("no_proxy", "");
    let mut child = command.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let outcome = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                break Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "release proxy-isolation child deadline",
                ));
            }
            Err(error) => break Err(error),
        }
    };
    if outcome.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert!(outcome?.success());
    assert!(matches!(
        proxy.accept(),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock
    ));
    Ok(())
}

fn build_fixture_routes(
    base: &str,
    asset_name: &str,
    asset_bytes: &[u8],
    checksums_bytes: &[u8],
    signature_bytes: &[u8],
) -> HashMap<String, StubResponse> {
    let release_json = serde_json::json!({
        "tag_name": "v1.2.0",
        "html_url": format!("{base}/releases/tag/v1.2.0"),
        "draft": false,
        "prerelease": false,
        "assets": [
            {
                "name": asset_name,
                "browser_download_url": format!("{base}/assets/{asset_name}"),
                "size": asset_bytes.len()
            },
            {
                "name": "SHA256SUMS",
                "browser_download_url": format!("{base}/SHA256SUMS"),
                "size": checksums_bytes.len()
            },
            {
                "name": SIGNATURE_ASSET_NAME,
                "browser_download_url": format!("{base}/{SIGNATURE_ASSET_NAME}"),
                "size": signature_bytes.len()
            }
        ]
    });
    let dev_json = serde_json::json!({
        "tag_name": "v0.1.0-dev.20261215",
        "html_url": format!("{base}/releases/tag/v0.1.0-dev.20261215"),
        "draft": false,
        "prerelease": true,
        "assets": []
    });
    let mut routes = HashMap::new();
    routes.insert(
        "/releases/latest".to_owned(),
        StubResponse {
            content_type: "application/vnd.github+json; charset=utf-8",
            body: serde_json::to_vec(&release_json).unwrap_or_default(),
        },
    );
    routes.insert(
        "/releases/dev".to_owned(),
        StubResponse {
            content_type: "application/vnd.github+json; charset=utf-8",
            body: serde_json::to_vec(&dev_json).unwrap_or_default(),
        },
    );
    routes.insert(
        "/SHA256SUMS".to_owned(),
        StubResponse {
            content_type: "text/plain; charset=utf-8",
            body: checksums_bytes.to_vec(),
        },
    );
    routes.insert(
        format!("/{SIGNATURE_ASSET_NAME}"),
        StubResponse {
            content_type: "application/json; charset=utf-8",
            body: signature_bytes.to_vec(),
        },
    );
    routes.insert(
        format!("/assets/{asset_name}"),
        StubResponse {
            content_type: "application/octet-stream",
            body: asset_bytes.to_vec(),
        },
    );
    routes
}

async fn start_release_fixture(
    asset_name: &str,
    asset_bytes: &[u8],
    checksums_bytes: &[u8],
    signature_bytes: &[u8],
) -> io::Result<StubServer> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let base = format!("http://127.0.0.1:{}", address.port());
    let routes = Arc::new(build_fixture_routes(
        &base,
        asset_name,
        asset_bytes,
        checksums_bytes,
        signature_bytes,
    ));
    let asset_hits = Arc::new(AtomicUsize::new(0));
    let hits = Arc::clone(&asset_hits);
    let task = tokio::spawn(async move {
        for _ in 0..32 {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let routes = Arc::clone(&routes);
            let hits = Arc::clone(&hits);
            tokio::spawn(async move {
                let mut req = Vec::new();
                while req.len() < 4096 && !req.ends_with(b"\r\n\r\n") {
                    match socket.read_u8().await {
                        Ok(byte) => req.push(byte),
                        Err(_) => return,
                    }
                }
                let text = String::from_utf8_lossy(&req);
                let path = text
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                if path.starts_with("/assets/") {
                    hits.fetch_add(1, Ordering::SeqCst);
                }
                if let Some(resp) = routes.get(path) {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        resp.content_type,
                        resp.body.len()
                    );
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(&resp.body).await;
                } else {
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await;
                }
            });
        }
    });
    Ok(StubServer {
        address,
        asset_hits,
        task,
    })
}

#[test]
fn cli_update_release_flags_enforce_clean_conflicts() {
    use clap::Parser;
    assert!(crate::Cli::try_parse_from(["sigy", "update", "--release", "--check"]).is_ok());
    assert!(crate::Cli::try_parse_from(["sigy", "update", "--release", "--yes"]).is_ok());
    assert!(
        crate::Cli::try_parse_from(["sigy", "update", "--release", "--check", "--json"]).is_ok()
    );
    assert!(crate::Cli::try_parse_from(["sigy", "update", "--yes"]).is_err());
    assert!(
        crate::Cli::try_parse_from(["sigy", "update", "--release", "--check", "--yes"]).is_err()
    );
    assert!(crate::Cli::try_parse_from(["sigy", "update", "--status", "--release"]).is_err());
    assert!(crate::Cli::try_parse_from(["sigy", "update", "--status", "--yes"]).is_err());
}

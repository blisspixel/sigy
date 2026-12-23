//! Live IPC v70 end-to-end integration tests for Stage 11 offline workbench
//! and Stage 12 modern AEAD / post-quantum cryptography contracts.

use std::time::Duration;

use sigy_service::{
    backup::{backup, restore, verify},
    control::{self, CryptoOperation, Operation, WorkbenchOperation},
    crypto::KeyScope,
    library::Library,
    workbench::{
        ChallengeSpec, EnigmaConfig, EnigmaVariant, MorseTimingEvent, ReflectorId, RotorId,
    },
};
use tokio::{
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn start_service(
    dir: &std::path::Path,
) -> Result<(oneshot::Sender<()>, JoinHandle<sigy_service::Result<()>>), Box<dyn std::error::Error>>
{
    let library = Library::open(dir, true)?;
    let (tx, rx) = oneshot::channel();
    let task = tokio::spawn(control::run(library, async {
        let _ = rx.await;
    }));
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if control::request(dir, Operation::Status {}).await.is_ok() {
            return Ok((tx, task));
        }
        sleep(Duration::from_millis(25)).await;
    }
    Err("controller did not start".into())
}

async fn stop_service(
    shutdown: oneshot::Sender<()>,
    task: JoinHandle<sigy_service::Result<()>>,
) -> TestResult {
    let _ = shutdown.send(());
    let joined = timeout(Duration::from_secs(5), task).await?;
    joined??;
    Ok(())
}

async fn assert_empty_changes(dir: &std::path::Path) -> TestResult {
    let snap = control::request(
        dir,
        Operation::Changes {
            since: None,
            limit: 64,
            allow_truncated: false,
        },
    )
    .await?;
    let page = snap.changes.ok_or("missing changes page")?;
    assert!(page.entries.is_empty(), "expected zero publication events");
    Ok(())
}

fn hamer_config() -> EnigmaConfig {
    EnigmaConfig {
        variant: EnigmaVariant::EnigmaI,
        reflector: ReflectorId::UkwB,
        rotors: vec![RotorId::Iii, RotorId::Ii, RotorId::I],
        ring_settings: vec!['A', 'A', 'A'],
        window_positions: vec!['A', 'D', 'O'],
        plugboard_pairs: Vec::new(),
    }
}

fn standard_config(window: Vec<char>) -> EnigmaConfig {
    EnigmaConfig {
        variant: EnigmaVariant::EnigmaI,
        reflector: ReflectorId::UkwB,
        rotors: vec![RotorId::I, RotorId::Ii, RotorId::Iii],
        ring_settings: vec!['A', 'A', 'A'],
        window_positions: window,
        plugboard_pairs: Vec::new(),
    }
}

async fn verify_workbench_read_only_flows(dir: &std::path::Path) -> TestResult {
    let lessons = control::request(
        dir,
        Operation::Workbench {
            command: WorkbenchOperation::ListLessons {},
        },
    )
    .await?
    .workbench
    .ok_or("lessons snapshot missing")?;
    assert_eq!(lessons.lessons.len(), 6);

    let guidance = control::request(
        dir,
        Operation::Workbench {
            command: WorkbenchOperation::GetGuidance {},
        },
    )
    .await?
    .workbench
    .and_then(|w| w.guidance)
    .ok_or("guidance missing")?;
    assert_eq!(guidance.country_code, "US");

    let encoded = control::request(
        dir,
        Operation::Workbench {
            command: WorkbenchOperation::MorseEncode {
                text: "CQ DE SIGY".to_owned(),
                wpm: 20,
            },
        },
    )
    .await?
    .workbench
    .and_then(|w| w.morse_encoded)
    .ok_or("morse encode missing")?;
    let decoded = control::request(
        dir,
        Operation::Workbench {
            command: WorkbenchOperation::MorseDecode {
                events: encoded.events,
                wpm: 20,
            },
        },
    )
    .await?
    .workbench
    .and_then(|w| w.morse_decoded)
    .ok_or("morse decode missing")?;
    assert_eq!(decoded.text, "CQ DE SIGY");
    assert_eq!(decoded.uncertain_count, 0);

    let ambig = control::request(
        dir,
        Operation::Workbench {
            command: WorkbenchOperation::MorseDecode {
                events: vec![MorseTimingEvent {
                    mark: true,
                    duration_ms: 120,
                }],
                wpm: 20,
            },
        },
    )
    .await?
    .workbench
    .and_then(|w| w.morse_decoded)
    .ok_or("ambig decode missing")?;
    assert!(ambig.uncertain_count > 0);
    assert!(ambig.text.contains('?'));
    Ok(())
}

async fn verify_enigma_trace_flows(dir: &std::path::Path) -> TestResult {
    let hamer = control::request(
        dir,
        Operation::Workbench {
            command: WorkbenchOperation::EnigmaTrace {
                config: hamer_config(),
                plaintext: "AAAAAA".to_owned(),
            },
        },
    )
    .await?
    .workbench
    .and_then(|w| w.enigma_trace)
    .ok_or("hamer trace missing")?;
    let windows: Vec<&str> = hamer
        .steps
        .iter()
        .map(|s| s.window_after.as_str())
        .collect();
    assert_eq!(windows, ["ADP", "ADQ", "AER", "BFS", "BFT", "BFU"]);
    assert!(hamer.steps[3].double_stepped);

    let m4 = EnigmaConfig {
        variant: EnigmaVariant::EnigmaM4,
        reflector: ReflectorId::UkwBThin,
        rotors: vec![RotorId::Beta, RotorId::Ii, RotorId::Iv, RotorId::I],
        ring_settings: vec!['A', 'A', 'A', 'A'],
        window_positions: vec!['A', 'A', 'A', 'A'],
        plugboard_pairs: Vec::new(),
    };
    let m4_out = control::request(
        dir,
        Operation::Workbench {
            command: WorkbenchOperation::EnigmaTrace {
                config: m4,
                plaintext: "SIGY".to_owned(),
            },
        },
    )
    .await?
    .workbench
    .and_then(|w| w.enigma_trace)
    .ok_or("m4 trace missing")?;
    assert_eq!(m4_out.steps.len(), 4);
    Ok(())
}

#[tokio::test]
async fn workbench_ipc_morse_enigma_and_hidden_answer_challenges() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (shutdown, task) = start_service(dir.path()).await?;

    assert_empty_changes(dir.path()).await?;
    verify_workbench_read_only_flows(dir.path()).await?;
    verify_enigma_trace_flows(dir.path()).await?;
    assert_empty_changes(dir.path()).await?;

    control::request(
        dir.path(),
        Operation::Workbench {
            command: WorkbenchOperation::CreateChallenge {
                spec: Box::new(ChallengeSpec {
                    id: "hamer-1".to_owned(),
                    config: standard_config(vec!['A', 'B', 'A']),
                    plaintext: "WETTERVORHERSAGE".to_owned(),
                    released_cribs: vec!["WETTER".to_owned()],
                }),
            },
        },
    )
    .await?;

    let list_snap = control::request(
        dir.path(),
        Operation::Workbench {
            command: WorkbenchOperation::ListChallenges { limit: 16 },
        },
    )
    .await?;
    let list_json = serde_json::to_string(&list_snap)?;
    assert!(!list_json.contains("WETTERVORHERSAGE"));

    let attempt = control::request(
        dir.path(),
        Operation::Workbench {
            command: WorkbenchOperation::AttemptChallenge {
                challenge_id: "hamer-1".to_owned(),
                attempt_id: "att-1".to_owned(),
                budget: 200,
            },
        },
    )
    .await?
    .workbench
    .and_then(|w| w.attempt)
    .ok_or("attempt view missing")?;
    assert_eq!(attempt.best_plaintext.as_deref(), Some("WETTERVORHERSAGE"));

    let reveal = control::request(
        dir.path(),
        Operation::Workbench {
            command: WorkbenchOperation::RevealChallenge {
                challenge_id: "hamer-1".to_owned(),
                attempt_id: "att-1".to_owned(),
            },
        },
    )
    .await?
    .workbench
    .and_then(|w| w.reveal)
    .ok_or("reveal comparison missing")?;
    assert!(reveal.plaintext_matched);
    assert!(reveal.settings_matched);

    stop_service(shutdown, task).await
}

async fn verify_crypto_profiles(dir: &std::path::Path) -> TestResult {
    let profiles = control::request(
        dir,
        Operation::Crypto {
            command: CryptoOperation::ListProfiles {},
        },
    )
    .await?
    .crypto
    .ok_or("profiles missing")?;
    for op_id in [
        "aes-256-gcm-siv",
        "aes-256-gcm",
        "x25519-ml-kem-768-hkdf-sha256-aes-256-gcm-siv",
        "ml-dsa-65",
        "slh-dsa-sha2-128f",
        "slh-dsa-sha2-128s",
    ] {
        assert!(
            profiles
                .profiles
                .iter()
                .any(|p| p.id == op_id && p.operational_allowed),
            "missing operational profile {op_id}"
        );
    }
    for blocked_id in ["hqc-draft", "fn-dsa-fips206-draft", "nist-ir-8610-round3"] {
        assert!(
            profiles
                .profiles
                .iter()
                .any(|p| p.id == blocked_id && !p.operational_allowed),
            "research tracker {blocked_id} must stay refused"
        );
    }
    assert!(
        control::request(
            dir,
            Operation::Crypto {
                command: CryptoOperation::DemoKeygen {
                    key_id: "bad-hqc".to_owned(),
                    algorithm: "hqc-draft".to_owned(),
                },
            },
        )
        .await
        .is_err()
    );
    Ok(())
}

async fn seed_aead_envelopes(dir: &std::path::Path) -> TestResult {
    for (key_id, alg) in [("k-gcm", "aes-256-gcm"), ("k-siv", "aes-256-gcm-siv")] {
        control::request(
            dir,
            Operation::Crypto {
                command: CryptoOperation::DemoKeygen {
                    key_id: key_id.to_owned(),
                    algorithm: alg.to_owned(),
                },
            },
        )
        .await?;
    }

    let keys_snap = control::request(
        dir,
        Operation::Crypto {
            command: CryptoOperation::ListKeys { limit: 16 },
        },
    )
    .await?
    .crypto
    .ok_or("keys missing")?;
    assert_eq!(keys_snap.keys.len(), 2);
    let keys_json = serde_json::to_string(&keys_snap)?;
    assert!(!keys_json.contains("secret"));
    assert!(
        keys_snap
            .keys
            .iter()
            .all(|k| k.scope == KeyScope::Demonstration && !k.public_fingerprint_sha256.is_empty())
    );

    let fixed_nonce = "000102030405060708090a0b".to_owned();
    for (eid, kid) in [
        ("env-gcm", "k-gcm"),
        ("env-siv-1", "k-siv"),
        ("env-siv-2", "k-siv"),
    ] {
        control::request(
            dir,
            Operation::Crypto {
                command: CryptoOperation::AeadSeal {
                    envelope_id: eid.to_owned(),
                    key_id: kid.to_owned(),
                    nonce_hex: Some(fixed_nonce.clone()),
                    aad_hex: "616164".to_owned(),
                    plaintext_hex: "68656c6c6f".to_owned(),
                },
            },
        )
        .await?;
    }
    Ok(())
}

async fn verify_hybrid_kem_roundtrip(dir: &std::path::Path) -> TestResult {
    control::request(
        dir,
        Operation::Crypto {
            command: CryptoOperation::DemoKeygen {
                key_id: "k-hybrid".to_owned(),
                algorithm: "x25519-ml-kem-768-hkdf-sha256-aes-256-gcm-siv".to_owned(),
            },
        },
    )
    .await?;
    control::request(
        dir,
        Operation::Crypto {
            command: CryptoOperation::KemSeal {
                envelope_id: "env-hyb".to_owned(),
                key_id: "k-hybrid".to_owned(),
                aad_hex: "637478".to_owned(),
                plaintext_hex: "707120687962726964".to_owned(),
            },
        },
    )
    .await?;
    let opened = control::request(
        dir,
        Operation::Crypto {
            command: CryptoOperation::OpenEnvelope {
                envelope_id: "env-hyb".to_owned(),
                aad_hex: None,
            },
        },
    )
    .await?
    .crypto
    .and_then(|c| c.opened)
    .ok_or("hybrid open missing")?;
    assert_eq!(opened.plaintext_utf8.as_deref(), Some("pq hybrid"));
    assert!(
        control::request(
            dir,
            Operation::Crypto {
                command: CryptoOperation::OpenEnvelope {
                    envelope_id: "env-hyb".to_owned(),
                    aad_hex: Some("deadbeef".to_owned()),
                },
            },
        )
        .await
        .is_err()
    );
    Ok(())
}

async fn verify_pq_signatures_roundtrip(dir: &std::path::Path) -> TestResult {
    for (key_id, alg) in [("k-mldsa", "ml-dsa-65"), ("k-slh", "slh-dsa-sha2-128f")] {
        control::request(
            dir,
            Operation::Crypto {
                command: CryptoOperation::DemoKeygen {
                    key_id: key_id.to_owned(),
                    algorithm: alg.to_owned(),
                },
            },
        )
        .await?;
        let signed = control::request(
            dir,
            Operation::Crypto {
                command: CryptoOperation::SignDemo {
                    key_id: key_id.to_owned(),
                    message_hex: "73696779".to_owned(),
                },
            },
        )
        .await?
        .crypto
        .and_then(|c| c.signed)
        .ok_or("signed missing")?;
        let ver = control::request(
            dir,
            Operation::Crypto {
                command: CryptoOperation::VerifyDemo {
                    key_id: key_id.to_owned(),
                    message_hex: "73696779".to_owned(),
                    signature_hex: signed.signature_hex.clone(),
                },
            },
        )
        .await?
        .crypto
        .and_then(|c| c.verified)
        .ok_or("verified missing")?;
        assert!(ver.valid);
        assert!(
            control::request(
                dir,
                Operation::Crypto {
                    command: CryptoOperation::VerifyDemo {
                        key_id: key_id.to_owned(),
                        message_hex: "74616d706572".to_owned(),
                        signature_hex: signed.signature_hex,
                    },
                },
            )
            .await
            .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn crypto_ipc_aead_nonce_fence_hybrid_kem_and_pq_signatures() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (shutdown, task) = start_service(dir.path()).await?;

    verify_crypto_profiles(dir.path()).await?;
    seed_aead_envelopes(dir.path()).await?;
    stop_service(shutdown, task).await?;

    // Restart service and verify persisted non-SIV nonce reuse fence stays active.
    let (shutdown2, task2) = start_service(dir.path()).await?;
    assert!(
        control::request(
            dir.path(),
            Operation::Crypto {
                command: CryptoOperation::AeadSeal {
                    envelope_id: "env-gcm-reuse".to_owned(),
                    key_id: "k-gcm".to_owned(),
                    nonce_hex: Some("000102030405060708090a0b".to_owned()),
                    aad_hex: "616164".to_owned(),
                    plaintext_hex: "7265757365".to_owned(),
                },
            },
        )
        .await
        .is_err()
    );
    let opened_gcm = control::request(
        dir.path(),
        Operation::Crypto {
            command: CryptoOperation::OpenEnvelope {
                envelope_id: "env-gcm".to_owned(),
                aad_hex: None,
            },
        },
    )
    .await?
    .crypto
    .and_then(|c| c.opened)
    .ok_or("opened gcm missing")?;
    assert_eq!(opened_gcm.plaintext_utf8.as_deref(), Some("hello"));
    assert!(
        control::request(
            dir.path(),
            Operation::Crypto {
                command: CryptoOperation::OpenEnvelope {
                    envelope_id: "env-gcm".to_owned(),
                    aad_hex: Some("ff".to_owned()),
                },
            },
        )
        .await
        .is_err()
    );

    verify_hybrid_kem_roundtrip(dir.path()).await?;
    verify_pq_signatures_roundtrip(dir.path()).await?;
    stop_service(shutdown2, task2).await
}

async fn seed_backup_library(
    src_dir: &std::path::Path,
) -> Result<String, Box<dyn std::error::Error>> {
    let (shutdown, task) = start_service(src_dir).await?;
    control::request(
        src_dir,
        Operation::Workbench {
            command: WorkbenchOperation::SetGuidance {
                country_code: "DE".to_owned(),
                region: Some("BW".to_owned()),
            },
        },
    )
    .await?;
    control::request(
        src_dir,
        Operation::Workbench {
            command: WorkbenchOperation::CreateChallenge {
                spec: Box::new(ChallengeSpec {
                    id: "ch-bkp".to_owned(),
                    config: standard_config(vec!['A', 'A', 'B']),
                    plaintext: "WETTER".to_owned(),
                    released_cribs: vec!["WETTER".to_owned()],
                }),
            },
        },
    )
    .await?;
    for (key_id, alg) in [("k-siv", "aes-256-gcm-siv"), ("k-mldsa", "ml-dsa-65")] {
        control::request(
            src_dir,
            Operation::Crypto {
                command: CryptoOperation::DemoKeygen {
                    key_id: key_id.to_owned(),
                    algorithm: alg.to_owned(),
                },
            },
        )
        .await?;
    }
    control::request(
        src_dir,
        Operation::Crypto {
            command: CryptoOperation::AeadSeal {
                envelope_id: "env-bkp".to_owned(),
                key_id: "k-siv".to_owned(),
                nonce_hex: None,
                aad_hex: "626b70".to_owned(),
                plaintext_hex: "726573746f726564".to_owned(),
            },
        },
    )
    .await?;
    let sig = control::request(
        src_dir,
        Operation::Crypto {
            command: CryptoOperation::SignDemo {
                key_id: "k-mldsa".to_owned(),
                message_hex: "636865636b".to_owned(),
            },
        },
    )
    .await?
    .crypto
    .and_then(|c| c.signed)
    .ok_or("sign missing")?;
    stop_service(shutdown, task).await?;
    Ok(sig.signature_hex)
}

async fn verify_restored_library(dst_dir: &std::path::Path, sig_hex: &str) -> TestResult {
    let (shutdown_dst, task_dst) = start_service(dst_dir).await?;
    let g = control::request(
        dst_dir,
        Operation::Workbench {
            command: WorkbenchOperation::GetGuidance {},
        },
    )
    .await?
    .workbench
    .and_then(|w| w.guidance)
    .ok_or("restored guidance missing")?;
    assert_eq!(g.country_code, "DE");
    assert_eq!(g.region.as_deref(), Some("BW"));

    let ch = control::request(
        dst_dir,
        Operation::Workbench {
            command: WorkbenchOperation::ListChallenges { limit: 16 },
        },
    )
    .await?
    .workbench
    .ok_or("restored challenges missing")?;
    assert!(ch.challenges.iter().any(|c| c.id == "ch-bkp"));

    let opened = control::request(
        dst_dir,
        Operation::Crypto {
            command: CryptoOperation::OpenEnvelope {
                envelope_id: "env-bkp".to_owned(),
                aad_hex: None,
            },
        },
    )
    .await?
    .crypto
    .and_then(|c| c.opened)
    .ok_or("restored open missing")?;
    assert_eq!(opened.plaintext_utf8.as_deref(), Some("restored"));

    let ver = control::request(
        dst_dir,
        Operation::Crypto {
            command: CryptoOperation::VerifyDemo {
                key_id: "k-mldsa".to_owned(),
                message_hex: "636865636b".to_owned(),
                signature_hex: sig_hex.to_owned(),
            },
        },
    )
    .await?
    .crypto
    .and_then(|c| c.verified)
    .ok_or("restored verify missing")?;
    assert!(ver.valid);
    stop_service(shutdown_dst, task_dst).await
}

#[tokio::test]
async fn workbench_and_crypto_survive_backup_verify_and_restore() -> TestResult {
    let root = tempfile::tempdir()?;
    let src_dir = root.path().join("src");
    let bkp_dir = root.path().join("bkp");
    let dst_dir = root.path().join("dst");

    let sig_hex = seed_backup_library(&src_dir).await?;
    let lib = Library::open(&src_dir, false)?;
    backup(&lib, &bkp_dir)?;
    drop(lib);
    verify(&bkp_dir)?;
    restore(&bkp_dir, &dst_dir)?;

    verify_restored_library(&dst_dir, &sig_hex).await
}

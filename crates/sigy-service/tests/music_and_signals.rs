//! Live IPC v69 end-to-end integration tests for Stage 8 music intelligence and
//! Stage 10 strictly receive-only RF/SDR/`LoRa` signal workbench contracts.

use std::time::Duration;

use sigy_service::{
    control::{self, MusicOperation, Operation, SignalOperation},
    library::Library,
    music::{MusicAirplayWindowSpec, MusicObservationInput, MusicProvenance},
    signals::{
        CalibrationState, NumericSampleFormat, ReceiveMode, RfiVerdict, SignalArtifactKind,
        SignalArtifactSpec, SignalCadenceSample, parse_receive_mode,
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

#[tokio::test]
async fn music_observations_dedup_and_unknown_airtime_report_over_ipc() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (shutdown, task) = start_service(dir.path()).await?;

    let first = MusicObservationInput {
        id: "play-1".to_owned(),
        recording_id: None,
        source_revision: None,
        start_ms: 10_000,
        duration_seconds: 180,
        title: "نسم علينا الهوى".to_owned(),
        artist: "فيروز".to_owned(),
        script_language: Some("ar".to_owned()),
        fingerprint_sha256: None,
        provenance: MusicProvenance::Manual,
        category: Some("arabic-classical".to_owned()),
        confidence_milli: Some(920),
    };
    let res1 = control::request(
        dir.path(),
        Operation::Music {
            command: MusicOperation::RecordObservation {
                input: Box::new(first),
            },
        },
    )
    .await?;
    assert_eq!(res1.music.as_ref().map(|m| m.observations.len()), Some(1));

    // Cooldown duplicate within 180s on same manual bucket deduplicates in the weekly report.
    let dup = MusicObservationInput {
        id: "play-2".to_owned(),
        recording_id: None,
        source_revision: None,
        start_ms: 50_000,
        duration_seconds: 180,
        title: "نسم علينا الهوى".to_owned(),
        artist: "فيروز".to_owned(),
        script_language: Some("ar".to_owned()),
        fingerprint_sha256: None,
        provenance: MusicProvenance::FingerprintMatch,
        category: None,
        confidence_milli: Some(900),
    };
    control::request(
        dir.path(),
        Operation::Music {
            command: MusicOperation::RecordObservation {
                input: Box::new(dup),
            },
        },
    )
    .await?;

    let rep = control::request(
        dir.path(),
        Operation::Music {
            command: MusicOperation::WeeklyReport {
                spec: MusicAirplayWindowSpec {
                    week_start_ms: 0,
                    week_end_ms: 604_800_000,
                    total_sampled_seconds: 3_600,
                    observed_music_seconds: 180,
                    unknown_airtime_seconds: 1_800,
                    panel_source_count: 1,
                    stable_panel: true,
                },
            },
        },
    )
    .await?;
    let report = rep
        .music
        .as_ref()
        .and_then(|m| m.weekly_report.as_ref())
        .ok_or("report missing")?;
    assert_eq!(report.raw_observation_count, 2);
    assert_eq!(report.deduplicated_play_count, 1);
    assert_eq!(report.unknown_share_bps, 5_000);
    assert_eq!(report.rankings[0].share_of_sampled_bps, 500);

    let _ = shutdown.send(());
    let _ = timeout(Duration::from_secs(5), task).await;
    Ok(())
}

async fn verify_lora_waterfall_and_rfi_checks(dir: &std::path::Path) -> TestResult {
    let lora = control::request(
        dir,
        Operation::Signal {
            command: SignalOperation::InspectLoraFrame {
                frame_hex: "4004030201000700aabbccdd".to_owned(),
            },
        },
    )
    .await?;
    let lora_view = lora
        .signal
        .as_ref()
        .and_then(|s| s.lora_frame.as_ref())
        .ok_or("lora missing")?;
    assert!(lora_view.occupancy_detected);
    assert_eq!(lora_view.dev_addr_hex.as_deref(), Some("01020304"));
    assert_eq!(lora_view.fcnt, Some(7));

    let wf = control::request(
        dir,
        Operation::Signal {
            command: SignalOperation::RenderWaterfall {
                min_hz: 1_420_000_000,
                max_hz: 1_420_500_000,
                calibration: CalibrationState::UncalibratedRelative,
                matrix: vec![vec![0, 500, 1_000], vec![250, 750, 1_000]],
            },
        },
    )
    .await?;
    let wf_view = wf
        .signal
        .as_ref()
        .and_then(|s| s.waterfall.as_ref())
        .ok_or("waterfall missing")?;
    assert_eq!(wf_view.units_label, "relative_counts");
    assert_eq!(wf_view.rows.len(), 2);

    let on = SignalCadenceSample {
        label: "blc1-on".to_owned(),
        center_freq_hz: 982_002_000,
        drift_hz_per_s_milli: -90,
        relative_power_milli_db: -84_000,
        noise_floor_milli_db: -100_000,
        duration_ms: 1_800_000,
    };
    let off = SignalCadenceSample {
        label: "blc1-off".to_owned(),
        relative_power_milli_db: -90_000,
        ..on.clone()
    };
    let rfi = control::request(
        dir,
        Operation::Signal {
            command: SignalOperation::RfiCheck {
                on_source: on,
                off_source: off,
            },
        },
    )
    .await?;
    assert_eq!(
        rfi.signal
            .as_ref()
            .and_then(|s| s.rfi_check.as_ref())
            .map(|r| r.verdict),
        Some(RfiVerdict::LikelyTerrestrialRfi)
    );
    Ok(())
}

#[tokio::test]
async fn receive_only_signals_waterfall_lora_and_rfi_over_ipc() -> TestResult {
    assert!(parse_receive_mode("transmit").is_err());
    let dir = tempfile::tempdir()?;
    let (shutdown, task) = start_service(dir.path()).await?;

    let bands = control::request(
        dir.path(),
        Operation::Signal {
            command: SignalOperation::ListBands {},
        },
    )
    .await?;
    assert_eq!(
        bands.signal.as_ref().map(|s| s.band_profiles.len()),
        Some(5)
    );

    let incomplete_iq = SignalArtifactSpec {
        id: "sig-no-rate".to_owned(),
        receive_mode: ReceiveMode::ReceiveOnly,
        kind: SignalArtifactKind::IqSamples,
        sample_format: NumericSampleFormat::Cf32Le,
        sample_rate_hz: None,
        center_freq_hz: Some(1_420_405_752),
        bandwidth_hz: None,
        duration_ms: 5_000,
        dropped_samples: 0,
        calibration: CalibrationState::UncalibratedRelative,
        provenance_source: "BLC1 archive slice".to_owned(),
        license: "CC-BY-4.0".to_owned(),
        payload_sha256: "e".repeat(64),
        byte_len: 8_192,
        epochs: Vec::new(),
    };
    let saved = control::request(
        dir.path(),
        Operation::Signal {
            command: SignalOperation::RegisterArtifact {
                spec: Box::new(incomplete_iq),
            },
        },
    )
    .await?;
    let view = saved
        .signal
        .as_ref()
        .and_then(|s| s.artifacts.first())
        .ok_or("artifact missing")?;
    assert!(view.receive_only);
    assert!(!view.metadata_complete);

    verify_lora_waterfall_and_rfi_checks(dir.path()).await?;

    let _ = shutdown.send(());
    let _ = timeout(Duration::from_secs(5), task).await;
    Ok(())
}

use std::io::{self, Write};

use clap::{Args, Subcommand};
use sigy_service::{
    control::{Operation, SignalOperation},
    signals::{
        CalibrationState, NumericSampleFormat, SignalArtifactKind, SignalArtifactSpec,
        SignalCadenceSample, SignalSnapshot, parse_receive_mode,
    },
};

use crate::explorer::text::sanitize;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Args)]
pub struct ImportSignalArgs {
    /// Unique artifact ID.
    pub id: String,
    /// Must remain `receive_only` / `rx`. Any transmit mode refuses fail-closed.
    #[arg(long, default_value = "receive_only")]
    pub mode: String,
    /// Artifact family: `iq_samples`, `spectrum_filterbank`, `timed_symbols`, `packet_frame`, or `telemetry_event`.
    #[arg(long)]
    pub kind: String,
    /// Sample layout: `cf32_le`, `ci16_le`, `cu8`, `f32_power`, or `binary_frame`.
    #[arg(long)]
    pub format: String,
    /// Optional sample clock rate in Hz.
    #[arg(long)]
    pub sample_rate: Option<u64>,
    /// Optional tuned center frequency in Hz.
    #[arg(long)]
    pub center_freq: Option<u64>,
    /// Optional RF passband width in Hz.
    #[arg(long)]
    pub bandwidth: Option<u64>,
    /// Capture duration in milliseconds.
    #[arg(long, default_value_t = 0)]
    pub duration_ms: u64,
    /// Explicit dropped sample count reported by source.
    #[arg(long, default_value_t = 0)]
    pub dropped_samples: u64,
    /// Calibration mode: `relative` (default uncalibrated), `dbfs`, or `physical`.
    #[arg(long, default_value = "relative", value_parser = ["relative", "dbfs", "physical"])]
    pub calibration: String,
    /// Physical unit label required when `--calibration physical`.
    #[arg(long)]
    pub physical_unit: Option<String>,
    /// Archive, instrument, or local file provenance label.
    #[arg(long)]
    pub provenance: String,
    /// License identifier (`CC-BY-4.0`, `CC0-1.0`, `user-owned`, etc.).
    #[arg(long)]
    pub license: String,
    /// 64-character lowercase hex SHA-256 of the raw payload.
    #[arg(long)]
    pub sha256: String,
    /// Non-zero payload byte size.
    #[arg(long)]
    pub bytes: u64,
}

#[derive(Debug, Args)]
pub struct WaterfallArgs {
    /// Minimum frequency axis bound in Hz.
    #[arg(long)]
    pub min_hz: u64,
    /// Maximum frequency axis bound in Hz.
    #[arg(long)]
    pub max_hz: u64,
    /// Calibration: `relative`, `dbfs`, or `physical`.
    #[arg(long, default_value = "relative", value_parser = ["relative", "dbfs", "physical"])]
    pub calibration: String,
    /// Physical unit label required when `--calibration physical`.
    #[arg(long)]
    pub physical_unit: Option<String>,
    /// Semicolon-separated rows of comma-separated milli-dB / relative integer bins (`max 256x256`).
    #[arg(long)]
    pub rows: String,
}

#[derive(Debug, Args)]
pub struct RfiCheckArgs {
    #[arg(long, default_value = "on-source")]
    pub on_label: String,
    #[arg(long)]
    pub on_freq_hz: u64,
    #[arg(long, default_value_t = 0, allow_hyphen_values = true)]
    pub on_drift_milli: i64,
    #[arg(long, allow_hyphen_values = true)]
    pub on_power_milli_db: i32,
    #[arg(long, allow_hyphen_values = true)]
    pub on_floor_milli_db: i32,
    #[arg(long)]
    pub on_duration_ms: u64,
    #[arg(long, default_value = "off-source")]
    pub off_label: String,
    #[arg(long)]
    pub off_freq_hz: u64,
    #[arg(long, default_value_t = 0, allow_hyphen_values = true)]
    pub off_drift_milli: i64,
    #[arg(long, allow_hyphen_values = true)]
    pub off_power_milli_db: i32,
    #[arg(long, allow_hyphen_values = true)]
    pub off_floor_milli_db: i32,
    #[arg(long)]
    pub off_duration_ms: u64,
}

#[derive(Debug, Subcommand)]
pub enum SignalCommand {
    /// List strictly receive-only reference band profiles (CB, AM, FM, HF, `LoRa` ISM RX).
    Bands,
    /// Register a typed receive-only signal artifact while preserving calibration and gaps.
    Import(Box<ImportSignalArgs>),
    /// List registered receive-only signal artifacts.
    List {
        /// Maximum artifacts to return (`1..=128`).
        #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(u32).range(1..=128))]
        limit: u32,
    },
    /// Show one stored signal artifact by ID.
    Show {
        /// Artifact ID.
        id: String,
    },
    /// Render a bounded ASCII waterfall with explicit units and axis legend.
    Waterfall(WaterfallArgs),
    /// Inspect a bounded receive-only `LoRa` hex frame (`<= 256` bytes), keeping occupancy distinct.
    LoraInspect {
        /// Bounded hex-encoded frame bytes.
        #[arg(long)]
        hex: String,
    },
    /// Run a BLC1-style ON/OFF cadence check against reference interference baselines.
    RfiCheck(Box<RfiCheckArgs>),
}

impl SignalCommand {
    /// Convert `sigy signal` subcommand into typed IPC [`Operation`].
    ///
    /// # Errors
    /// Fails closed if any transmit mode, invalid calibration, or malformed matrix is supplied.
    pub fn operation(&self) -> Result<Operation> {
        let command = match self {
            Self::Bands => SignalOperation::ListBands {},
            Self::Import(args) => SignalOperation::RegisterArtifact {
                spec: Box::new(build_artifact_spec(args)?),
            },
            Self::List { limit } => SignalOperation::ListArtifacts { limit: *limit },
            Self::Show { id } => SignalOperation::ShowArtifact { id: id.clone() },
            Self::Waterfall(args) => SignalOperation::RenderWaterfall {
                min_hz: args.min_hz,
                max_hz: args.max_hz,
                calibration: build_calibration(&args.calibration, args.physical_unit.as_deref())?,
                matrix: parse_matrix(&args.rows)?,
            },
            Self::LoraInspect { hex } => SignalOperation::InspectLoraFrame {
                frame_hex: hex.clone(),
            },
            Self::RfiCheck(args) => SignalOperation::RfiCheck {
                on_source: SignalCadenceSample {
                    label: args.on_label.clone(),
                    center_freq_hz: args.on_freq_hz,
                    drift_hz_per_s_milli: args.on_drift_milli,
                    relative_power_milli_db: args.on_power_milli_db,
                    noise_floor_milli_db: args.on_floor_milli_db,
                    duration_ms: args.on_duration_ms,
                },
                off_source: SignalCadenceSample {
                    label: args.off_label.clone(),
                    center_freq_hz: args.off_freq_hz,
                    drift_hz_per_s_milli: args.off_drift_milli,
                    relative_power_milli_db: args.off_power_milli_db,
                    noise_floor_milli_db: args.off_floor_milli_db,
                    duration_ms: args.off_duration_ms,
                },
            },
        };
        Ok(Operation::Signal { command })
    }
}

fn build_calibration(mode: &str, physical_unit: Option<&str>) -> Result<CalibrationState> {
    let cal = match mode {
        "relative" => CalibrationState::UncalibratedRelative,
        "dbfs" => CalibrationState::CalibratedDbfs,
        "physical" => CalibrationState::CalibratedPhysical {
            unit: physical_unit
                .ok_or("--physical-unit is required with --calibration physical")?
                .to_owned(),
        },
        _ => return Err("unsupported calibration mode".into()),
    };
    cal.validate()?;
    Ok(cal)
}

fn build_artifact_spec(args: &ImportSignalArgs) -> Result<SignalArtifactSpec> {
    let receive_mode = parse_receive_mode(&args.mode)?;
    let spec = SignalArtifactSpec {
        id: args.id.clone(),
        receive_mode,
        kind: SignalArtifactKind::parse(&args.kind)?,
        sample_format: NumericSampleFormat::parse(&args.format)?,
        sample_rate_hz: args.sample_rate,
        center_freq_hz: args.center_freq,
        bandwidth_hz: args.bandwidth,
        duration_ms: args.duration_ms,
        dropped_samples: args.dropped_samples,
        calibration: build_calibration(&args.calibration, args.physical_unit.as_deref())?,
        provenance_source: args.provenance.clone(),
        license: args.license.clone(),
        payload_sha256: args.sha256.clone(),
        byte_len: args.bytes,
        epochs: Vec::new(),
    };
    let _ = spec.validate()?;
    Ok(spec)
}

fn parse_matrix(raw: &str) -> Result<Vec<Vec<i32>>> {
    let mut rows = Vec::new();
    for line in raw.split(';') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut bins = Vec::new();
        for tok in trimmed.split(',') {
            let val: i32 = tok.trim().parse()?;
            bins.push(val);
        }
        rows.push(bins);
    }
    Ok(rows)
}

/// Render human-readable signal workbench output without trusting stored labels.
///
/// # Errors
/// Propagates underlying output write errors.
pub fn render(stdout: &mut impl Write, snapshot: &SignalSnapshot) -> io::Result<()> {
    for band in &snapshot.band_profiles {
        writeln!(
            stdout,
            "  {} [{}] {} ({}..={} Hz step {} Hz, receive_only={}): {}",
            band.profile.as_str(),
            sanitize(&band.region, 32),
            sanitize(&band.label, 96),
            band.min_hz,
            band.max_hz,
            band.step_hz,
            band.receive_only,
            sanitize(&band.regulatory_notice, 128)
        )?;
    }
    for art in &snapshot.artifacts {
        writeln!(
            stdout,
            "  {} [{} / {}] receive_only={} meta_complete={} units={} bytes={} ({})",
            sanitize(&art.id, 64),
            art.kind.as_str(),
            art.sample_format.as_str(),
            art.receive_only,
            art.metadata_complete,
            sanitize(&art.units_label, 32),
            art.byte_len,
            sanitize(&art.provenance_source, 96)
        )?;
    }
    if let Some(wf) = &snapshot.waterfall {
        writeln!(stdout, "Waterfall: {}", sanitize(&wf.legend, 192))?;
        for row in &wf.rows {
            writeln!(stdout, "  {}", sanitize(row, 260))?;
        }
    }
    if let Some(lora) = &snapshot.lora_frame {
        writeln!(
            stdout,
            "LoRa RX: occupancy={} mtype={} identity={} bytes={} notes={}",
            lora.occupancy_detected,
            sanitize(&lora.mtype_label, 48),
            sanitize(lora.decoded_identity.as_deref().unwrap_or("none"), 64),
            lora.payload_bytes,
            sanitize(&lora.notes, 160)
        )?;
    }
    if let Some(rfi) = &snapshot.rfi_check {
        writeln!(
            stdout,
            "RFI check: {:?} | {}",
            rfi.verdict,
            sanitize(&rfi.reasons.join(" "), 256)
        )?;
    }
    Ok(())
}

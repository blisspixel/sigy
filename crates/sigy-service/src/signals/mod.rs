//! Stage 10 strictly receive-only SDR/LoRa/RF signal domain types and capability bounds.
//!
//! No transmit capability or RF send command exists anywhere in Sigy. Any request specifying a
//! transmit mode fails closed.

use serde::{Deserialize, Serialize};

use crate::{Error, Result, storage::validate_key};

pub mod analysis;

/// Maximum length of a single signal label or license string.
pub const MAX_SIGNAL_TEXT: usize = 256;
/// Maximum tuning epochs serialized inside one artifact specification.
pub const MAX_TUNING_EPOCHS: usize = 64;
/// Maximum bytes inspected in one bounded `LoRa` packet frame request.
pub const MAX_LORA_FRAME_BYTES: usize = 256;
/// Maximum rows or frequency bins allowed in one ASCII waterfall projection.
pub const MAX_WATERFALL_DIM: usize = 256;

/// Single-variant marker enforcing receive-only receiver/artifact acquisition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiveMode {
    ReceiveOnly,
}

/// Validate a caller-provided receiver mode string, rejecting any transmit attempt.
///
/// # Errors
/// Fails closed if `raw` is not `"receive_only"` / `"receive-only"` / `"rx"`.
pub fn parse_receive_mode(raw: &str) -> Result<ReceiveMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "receive_only" | "receive-only" | "rx" => Ok(ReceiveMode::ReceiveOnly),
        _ => Err(Error::InvalidInput(
            "receive-only mode forbids signal transmission",
        )),
    }
}

/// Supported receive-only radio/ISM band families.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BandProfile {
    CbChannelScan,
    AmBroadcast,
    FmBroadcast,
    ShortwaveHf,
    LoraIsmReceiveOnly,
}

impl BandProfile {
    /// Canonical string identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CbChannelScan => "cb_channel_scan",
            Self::AmBroadcast => "am_broadcast",
            Self::FmBroadcast => "fm_broadcast",
            Self::ShortwaveHf => "shortwave_hf",
            Self::LoraIsmReceiveOnly => "lora_ism_receive_only",
        }
    }
}

/// Declared receive-only regional band summary with explicit regulatory reminder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BandPlanView {
    pub profile: BandProfile,
    pub region: String,
    pub label: String,
    pub min_hz: u64,
    pub max_hz: u64,
    pub step_hz: u64,
    pub receive_only: bool,
    pub regulatory_notice: String,
}

/// Return reference receive-only band profiles with explicit regional notices.
#[must_use]
pub fn default_band_plans() -> Vec<BandPlanView> {
    vec![
        BandPlanView {
            profile: BandProfile::CbChannelScan,
            region: "US/FCC-Part-95".to_owned(),
            label: "CB 27 MHz 40-channel scan".to_owned(),
            min_hz: 26_965_000,
            max_hz: 27_405_000,
            step_hz: 10_000,
            receive_only: true,
            regulatory_notice:
                "Receive-only scan; regional allocations vary and transmit is disabled.".to_owned(),
        },
        BandPlanView {
            profile: BandProfile::AmBroadcast,
            region: "ITU-Region-2".to_owned(),
            label: "AM mediumwave broadcast dial".to_owned(),
            min_hz: 530_000,
            max_hz: 1_700_000,
            step_hz: 10_000,
            receive_only: true,
            regulatory_notice:
                "Receive-only AM broadcast dial (9 kHz steps apply in Regions 1 and 3).".to_owned(),
        },
        BandPlanView {
            profile: BandProfile::FmBroadcast,
            region: "Global-VHF".to_owned(),
            label: "FM broadcast band".to_owned(),
            min_hz: 87_500_000,
            max_hz: 108_000_000,
            step_hz: 100_000,
            receive_only: true,
            regulatory_notice: "Receive-only FM broadcast dial (Japan extends down to 76 MHz)."
                .to_owned(),
        },
        BandPlanView {
            profile: BandProfile::ShortwaveHf,
            region: "ITU-HF".to_owned(),
            label: "Shortwave HF monitoring bands".to_owned(),
            min_hz: 2_300_000,
            max_hz: 26_100_000,
            step_hz: 5_000,
            receive_only: true,
            regulatory_notice:
                "Receive-only HF spectrum view; occupancy does not establish station identity."
                    .to_owned(),
        },
        BandPlanView {
            profile: BandProfile::LoraIsmReceiveOnly,
            region: "ISM-US915-EU868".to_owned(),
            label: "ISM LoRa / Meshtastic passive RX".to_owned(),
            min_hz: 863_000_000,
            max_hz: 928_000_000,
            step_hz: 200_000,
            receive_only: true,
            regulatory_notice:
                "Passive receive-only inspection; autonomous beacons and TX paths are refused."
                    .to_owned(),
        },
    ]
}

/// Typed artifact family distinguishing raw IQ from reduced spectra and decoded packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalArtifactKind {
    IqSamples,
    SpectrumFilterbank,
    TimedSymbols,
    PacketFrame,
    TelemetryEvent,
}

impl SignalArtifactKind {
    /// Canonical SQL and IPC string name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IqSamples => "iq_samples",
            Self::SpectrumFilterbank => "spectrum_filterbank",
            Self::TimedSymbols => "timed_symbols",
            Self::PacketFrame => "packet_frame",
            Self::TelemetryEvent => "telemetry_event",
        }
    }

    /// Parse canonical artifact kind string.
    ///
    /// # Errors
    /// Rejects unknown signal artifact families.
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "iq_samples" => Ok(Self::IqSamples),
            "spectrum_filterbank" => Ok(Self::SpectrumFilterbank),
            "timed_symbols" => Ok(Self::TimedSymbols),
            "packet_frame" => Ok(Self::PacketFrame),
            "telemetry_event" => Ok(Self::TelemetryEvent),
            _ => Err(Error::InvalidInput("signal artifact kind")),
        }
    }
}

/// Declared numeric layout of imported samples or frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NumericSampleFormat {
    Cf32Le,
    Ci16Le,
    Cu8,
    F32Power,
    BinaryFrame,
}

impl NumericSampleFormat {
    /// Canonical SQL and IPC string name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cf32Le => "cf32_le",
            Self::Ci16Le => "ci16_le",
            Self::Cu8 => "cu8",
            Self::F32Power => "f32_power",
            Self::BinaryFrame => "binary_frame",
        }
    }

    /// Parse sample format identifier.
    ///
    /// # Errors
    /// Rejects unsupported numeric layouts.
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "cf32_le" => Ok(Self::Cf32Le),
            "ci16_le" => Ok(Self::Ci16Le),
            "cu8" => Ok(Self::Cu8),
            "f32_power" => Ok(Self::F32Power),
            "binary_frame" => Ok(Self::BinaryFrame),
            _ => Err(Error::InvalidInput("signal sample format")),
        }
    }
}

/// Power/magnitude calibration provenance; relative values never convert to dBm automatically.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalibrationState {
    UncalibratedRelative,
    CalibratedDbfs,
    CalibratedPhysical { unit: String },
}

impl CalibrationState {
    /// Validate unit bounds when physical calibration is declared.
    ///
    /// # Errors
    /// Rejects empty or oversized physical calibration unit names.
    pub fn validate(&self) -> Result<()> {
        if let Self::CalibratedPhysical { unit } = self
            && (unit.trim().is_empty() || unit.chars().count() > 32)
        {
            return Err(Error::InvalidInput("signal calibration unit"));
        }
        Ok(())
    }

    /// Display unit label used on spectrum axes and waterfalls.
    #[must_use]
    pub fn units_label(&self) -> &str {
        match self {
            Self::UncalibratedRelative => "relative_counts",
            Self::CalibratedDbfs => "dBFS",
            Self::CalibratedPhysical { unit } => unit.as_str(),
        }
    }
}

/// Explicit frequency-retune segment preserved inside signal artifacts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TuningEpoch {
    pub start_ms: i64,
    pub end_ms: i64,
    pub center_freq_hz: u64,
    pub sample_rate_hz: u64,
}

/// Caller specification for importing/registering one receive-only typed signal artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignalArtifactSpec {
    pub id: String,
    pub receive_mode: ReceiveMode,
    pub kind: SignalArtifactKind,
    pub sample_format: NumericSampleFormat,
    pub sample_rate_hz: Option<u64>,
    pub center_freq_hz: Option<u64>,
    pub bandwidth_hz: Option<u64>,
    pub duration_ms: u64,
    pub dropped_samples: u64,
    pub calibration: CalibrationState,
    pub provenance_source: String,
    pub license: String,
    pub payload_sha256: String,
    pub byte_len: u64,
    pub epochs: Vec<TuningEpoch>,
}

impl SignalArtifactSpec {
    /// Validate bounds, required provenance, and return whether transform metadata is complete.
    /// Raw byte/frame inspection remains possible when `metadata_complete` is `false`, while
    /// spectral/demodulation transforms hold fail-closed.
    ///
    /// # Errors
    /// Refuses malformed IDs, zero byte lengths, invalid hashes, empty provenance, or invalid epochs.
    pub fn validate(&self) -> Result<bool> {
        validate_key(&self.id, "signal artifact ID")?;
        if self.byte_len == 0 {
            return Err(Error::InvalidInput("signal payload byte length"));
        }
        if self.payload_sha256.len() != 64
            || !self
                .payload_sha256
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(Error::InvalidInput("signal payload sha256"));
        }
        if self.provenance_source.trim().is_empty()
            || self.provenance_source.chars().count() > MAX_SIGNAL_TEXT
        {
            return Err(Error::InvalidInput("signal provenance source"));
        }
        if self.license.trim().is_empty() || self.license.chars().count() > MAX_SIGNAL_TEXT {
            return Err(Error::InvalidInput("signal license"));
        }
        if self.sample_rate_hz == Some(0)
            || self.center_freq_hz == Some(0)
            || self.bandwidth_hz == Some(0)
        {
            return Err(Error::InvalidInput("signal tuning frequency/rate bounds"));
        }
        self.calibration.validate()?;
        if self.epochs.len() > MAX_TUNING_EPOCHS {
            return Err(Error::InvalidInput("signal tuning epochs"));
        }
        for epoch in &self.epochs {
            if epoch.start_ms < 0
                || epoch.end_ms <= epoch.start_ms
                || epoch.center_freq_hz == 0
                || epoch.sample_rate_hz == 0
            {
                return Err(Error::InvalidInput("signal tuning epoch bounds"));
            }
        }
        let complete = match self.kind {
            SignalArtifactKind::IqSamples | SignalArtifactKind::SpectrumFilterbank => {
                self.sample_rate_hz.is_some_and(|r| r > 0)
                    && self.center_freq_hz.is_some_and(|f| f > 0)
                    && self.duration_ms > 0
            }
            SignalArtifactKind::TimedSymbols
            | SignalArtifactKind::PacketFrame
            | SignalArtifactKind::TelemetryEvent => self.center_freq_hz.is_some_and(|f| f > 0),
        };
        Ok(complete)
    }
}

/// Stored signal artifact record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignalArtifactView {
    pub id: String,
    pub receive_only: bool,
    pub kind: SignalArtifactKind,
    pub sample_format: NumericSampleFormat,
    pub sample_rate_hz: Option<u64>,
    pub center_freq_hz: Option<u64>,
    pub bandwidth_hz: Option<u64>,
    pub duration_ms: u64,
    pub dropped_samples: u64,
    pub calibration: CalibrationState,
    pub units_label: String,
    pub provenance_source: String,
    pub license: String,
    pub payload_sha256: String,
    pub byte_len: u64,
    pub metadata_complete: bool,
    pub epochs: Vec<TuningEpoch>,
    pub created_ms: i64,
}

/// Bounded ASCII waterfall projection with explicit units and legend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaterfallView {
    pub min_hz: u64,
    pub max_hz: u64,
    pub units_label: String,
    pub rows: Vec<String>,
    pub legend: String,
}

/// Bounded packet inspection result separating RF occupancy from decoded MAC header identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoraFrameSummary {
    pub occupancy_detected: bool,
    pub decoded_identity: Option<String>,
    pub mtype_label: String,
    pub dev_addr_hex: Option<String>,
    pub fcnt: Option<u16>,
    pub payload_bytes: usize,
    pub notes: String,
}

/// Single ON or OFF sky cadence summary for RFI checks (BLC1-style counterexample).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignalCadenceSample {
    pub label: String,
    pub center_freq_hz: u64,
    pub drift_hz_per_s_milli: i64,
    pub relative_power_milli_db: i32,
    pub noise_floor_milli_db: i32,
    pub duration_ms: u64,
}

/// Outcome of comparing an ON-source cadence observation against an OFF-source reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RfiVerdict {
    LikelyTerrestrialRfi,
    Inconclusive,
    CandidateRequiresRedetection,
}

/// Full cadence check result with explicit caveats and matched-sample evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RfiCheckResult {
    pub verdict: RfiVerdict,
    pub reasons: Vec<String>,
    pub on_source: SignalCadenceSample,
    pub off_source: SignalCadenceSample,
}

/// Service snapshot payload for signal workbench commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignalSnapshot {
    pub artifacts: Vec<SignalArtifactView>,
    pub band_profiles: Vec<BandPlanView>,
    pub waterfall: Option<WaterfallView>,
    pub lora_frame: Option<LoraFrameSummary>,
    pub rfi_check: Option<RfiCheckResult>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_receive_mode_refuses_transmit_modes() {
        assert_eq!(
            parse_receive_mode("receive_only").ok(),
            Some(ReceiveMode::ReceiveOnly)
        );
        assert_eq!(
            parse_receive_mode("RX").ok(),
            Some(ReceiveMode::ReceiveOnly)
        );
        for forbidden in ["tx", "transmit", "beacon", "send", "transceiver"] {
            assert!(matches!(
                parse_receive_mode(forbidden),
                Err(Error::InvalidInput(_))
            ));
        }
    }

    #[test]
    fn incomplete_iq_metadata_is_flagged_for_transform_hold() -> Result<()> {
        let spec = SignalArtifactSpec {
            id: "iq-no-rate".to_owned(),
            receive_mode: ReceiveMode::ReceiveOnly,
            kind: SignalArtifactKind::IqSamples,
            sample_format: NumericSampleFormat::Cf32Le,
            sample_rate_hz: None,
            center_freq_hz: Some(1_420_405_752),
            bandwidth_hz: None,
            duration_ms: 10_000,
            dropped_samples: 0,
            calibration: CalibrationState::UncalibratedRelative,
            provenance_source: "Public archive filterbank sample".to_owned(),
            license: "CC-BY-4.0".to_owned(),
            payload_sha256: "a".repeat(64),
            byte_len: 4096,
            epochs: Vec::new(),
        };
        assert!(!spec.validate()?);
        for bad in [
            SignalArtifactSpec {
                sample_rate_hz: Some(0),
                ..spec.clone()
            },
            SignalArtifactSpec {
                center_freq_hz: Some(0),
                ..spec.clone()
            },
            SignalArtifactSpec {
                bandwidth_hz: Some(0),
                ..spec
            },
        ] {
            assert!(matches!(bad.validate(), Err(Error::InvalidInput(_))));
        }
        Ok(())
    }
}

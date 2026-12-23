//! Pure-Rust deterministic Stage 10 signal helpers: bounded ASCII waterfall projection,
//! `LoRaWAN` RX frame inspection separating RF occupancy from decoded identity, and BLC1-style
//! ON/OFF RFI cadence screening.

use super::{
    CalibrationState, LoraFrameSummary, MAX_LORA_FRAME_BYTES, MAX_WATERFALL_DIM, RfiCheckResult,
    RfiVerdict, SignalCadenceSample, WaterfallView,
};
use crate::{Error, Result};

const WATERFALL_RAMP: [char; 10] = [' ', '.', ':', '-', '=', '+', '*', '#', '%', '@'];
const MAX_DURATION_RATIO: u64 = 2;
const MAX_NOISE_FLOOR_DIFF_MILLI_DB: i32 = 6_000;
const SNR_DETECTION_FLOOR_MILLI_DB: i32 = 3_000;

/// Render bounded deterministic ASCII waterfall rows over power spectra (`milli-dB` / relative units).
/// Rejects uncalibrated inputs claiming `dBm` physical calibration.
///
/// # Errors
/// Refuses empty/mismatched matrices, out-of-range frequency bounds, or >256x256 dimensions.
pub fn render_ascii_waterfall(
    min_hz: u64,
    max_hz: u64,
    calibration: &CalibrationState,
    matrix: &[Vec<i32>],
) -> Result<WaterfallView> {
    calibration.validate()?;
    if min_hz == 0 || max_hz <= min_hz {
        return Err(Error::InvalidInput("signal waterfall frequency range"));
    }
    if matrix.is_empty() || matrix.len() > MAX_WATERFALL_DIM {
        return Err(Error::InvalidInput("signal waterfall row count"));
    }
    let width = matrix[0].len();
    if width == 0 || width > MAX_WATERFALL_DIM {
        return Err(Error::InvalidInput("signal waterfall bin count"));
    }
    if matrix.iter().any(|row| row.len() != width) {
        return Err(Error::InvalidInput("signal waterfall jagged rows"));
    }

    let mut min_val = i32::MAX;
    let mut max_val = i32::MIN;
    for row in matrix {
        for &val in row {
            min_val = min_val.min(val);
            max_val = max_val.max(val);
        }
    }
    let span = i128::from(max_val) - i128::from(min_val);
    let mut rows = Vec::with_capacity(matrix.len());
    for row in matrix {
        let mut line = String::with_capacity(width);
        for &val in row {
            let level = if span <= 0 {
                4_usize
            } else {
                let offset = i128::from(val) - i128::from(min_val);
                let idx = (offset * 9) / span;
                usize::try_from(idx.clamp(0, 9)).unwrap_or(0)
            };
            line.push(WATERFALL_RAMP[level]);
        }
        rows.push(line);
    }

    let units_label = calibration.units_label().to_owned();
    let legend = format!(
        "ramp=' .:-=+*#%@' | units={units_label} | span={min_val}..={max_val} milli-units | band={min_hz}..={max_hz} Hz"
    );
    Ok(WaterfallView {
        min_hz,
        max_hz,
        units_label,
        rows,
        legend,
    })
}

/// Inspect a captured receive-only frame (`<= 256` bytes), keeping RF packet occupancy strictly
/// distinct from decoded `LoRaWAN` MAC header identity.
///
/// # Errors
/// Fails closed if `frame` is empty or exceeds [`MAX_LORA_FRAME_BYTES`].
pub fn inspect_lora_frame(frame: &[u8]) -> Result<LoraFrameSummary> {
    if frame.is_empty() || frame.len() > MAX_LORA_FRAME_BYTES {
        return Err(Error::InvalidInput("signal lora frame size"));
    }
    let mhdr = frame[0];
    let mtype = mhdr >> 5;
    let rfu = (mhdr >> 2) & 0x07;
    let major = mhdr & 0x03;

    if major == 0 && rfu == 0 && (2..=5).contains(&mtype) && frame.len() >= 12 {
        let fopts_len = usize::from(frame[5] & 0x0f);
        if 12 + fopts_len <= frame.len() {
            let dev_addr = u32::from_le_bytes([frame[1], frame[2], frame[3], frame[4]]);
            let fcnt = u16::from_le_bytes([frame[6], frame[7]]);
            let mtype_label = match mtype {
                2 => "unconfirmed_data_up",
                3 => "unconfirmed_data_down",
                4 => "confirmed_data_up",
                5 => "confirmed_data_down",
                _ => "data_frame",
            }
            .to_owned();
            let dev_addr_hex = Some(format!("{dev_addr:08x}"));
            return Ok(LoraFrameSummary {
                occupancy_detected: true,
                decoded_identity: Some(format!("lorawan:{dev_addr:08x}:{fcnt}")),
                mtype_label,
                dev_addr_hex,
                fcnt: Some(fcnt),
                payload_bytes: frame.len(),
                notes: "LoRaWAN MAC header parsed read-only; payload decryption not claimed."
                    .to_owned(),
            });
        }
    }

    if major == 0 && rfu == 0 && mtype == 0 && frame.len() == 23 {
        return Ok(LoraFrameSummary {
            occupancy_detected: true,
            decoded_identity: None,
            mtype_label: "join_request".to_owned(),
            dev_addr_hex: None,
            fcnt: None,
            payload_bytes: frame.len(),
            notes: "LoRaWAN Join-Request framing without active DevAddr assignment.".to_owned(),
        });
    }

    Ok(LoraFrameSummary {
        occupancy_detected: true,
        decoded_identity: None,
        mtype_label: "unknown_or_proprietary".to_owned(),
        dev_addr_hex: None,
        fcnt: None,
        payload_bytes: frame.len(),
        notes: "RF occupancy observed without a valid LoRaWAN v1 data header.".to_owned(),
    })
}

/// Evaluate an ON-source / OFF-source cadence pair, modeling the BLC1 interference check:
/// - Mismatched duration (`> 2x`) or noise floor (`> 6 dB`) -> [`RfiVerdict::Inconclusive`].
/// - Significant excess SNR present in OFF-source reference -> [`RfiVerdict::LikelyTerrestrialRfi`].
/// - Clean OFF-source control with excess ON-source SNR -> [`RfiVerdict::CandidateRequiresRedetection`].
///
/// # Errors
/// Fails closed if frequencies or durations are zero.
pub fn rfi_cadence_check(
    on_source: &SignalCadenceSample,
    off_source: &SignalCadenceSample,
) -> Result<RfiCheckResult> {
    if on_source.center_freq_hz == 0
        || off_source.center_freq_hz == 0
        || on_source.duration_ms == 0
        || off_source.duration_ms == 0
    {
        return Err(Error::InvalidInput("signal cadence sample bounds"));
    }

    let mut reasons = Vec::new();
    let max_dur = on_source.duration_ms.max(off_source.duration_ms);
    let min_dur = on_source.duration_ms.min(off_source.duration_ms);
    if max_dur > min_dur.saturating_mul(MAX_DURATION_RATIO) {
        reasons.push(format!(
            "Observation durations mismatch by >{MAX_DURATION_RATIO}x ({} ms vs {} ms).",
            on_source.duration_ms, off_source.duration_ms
        ));
    }

    let floor_diff = on_source
        .noise_floor_milli_db
        .abs_diff(off_source.noise_floor_milli_db);
    if i32::try_from(floor_diff).unwrap_or(i32::MAX) > MAX_NOISE_FLOOR_DIFF_MILLI_DB {
        reasons.push(format!(
            "Noise floor difference {floor_diff} milli-dB exceeds {MAX_NOISE_FLOOR_DIFF_MILLI_DB} threshold."
        ));
    }

    if !reasons.is_empty() {
        return Ok(RfiCheckResult {
            verdict: RfiVerdict::Inconclusive,
            reasons,
            on_source: on_source.clone(),
            off_source: off_source.clone(),
        });
    }

    let on_snr = on_source
        .relative_power_milli_db
        .saturating_sub(on_source.noise_floor_milli_db);
    let off_snr = off_source
        .relative_power_milli_db
        .saturating_sub(off_source.noise_floor_milli_db);

    let verdict = if off_snr >= SNR_DETECTION_FLOOR_MILLI_DB {
        reasons.push(format!(
            "OFF-source control carries {off_snr} milli-dB over noise floor; matches terrestrial RFI pattern."
        ));
        RfiVerdict::LikelyTerrestrialRfi
    } else if on_snr < SNR_DETECTION_FLOOR_MILLI_DB {
        reasons.push(format!(
            "ON-source SNR {on_snr} milli-dB is below {SNR_DETECTION_FLOOR_MILLI_DB} threshold."
        ));
        RfiVerdict::Inconclusive
    } else {
        reasons.push(format!(
            "ON-source SNR {on_snr} milli-dB absent in matched OFF control; requires independent redetection."
        ));
        RfiVerdict::CandidateRequiresRedetection
    };

    Ok(RfiCheckResult {
        verdict,
        reasons,
        on_source: on_source.clone(),
        off_source: off_source.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waterfall_keeps_relative_units_and_bounds() -> Result<()> {
        let matrix = vec![vec![0, 500, 1000], vec![250, 750, 1000]];
        let view = render_ascii_waterfall(
            1_420_000_000,
            1_420_500_000,
            &CalibrationState::UncalibratedRelative,
            &matrix,
        )?;
        assert_eq!(view.units_label, "relative_counts");
        assert_eq!(view.rows.len(), 2);
        assert!(view.legend.contains("relative_counts"));
        assert!(!view.legend.contains("dBm"));
        Ok(())
    }

    #[test]
    fn lora_frame_separates_occupancy_from_decoded_identity() -> Result<()> {
        // Valid Unconfirmed Data Up (0x40), DevAddr 0x01020304, FCnt 7, MIC padded to 12 bytes.
        let valid = [
            0x40, 0x04, 0x03, 0x02, 0x01, 0x00, 0x07, 0x00, 0xaa, 0xbb, 0xcc, 0xdd,
        ];
        let parsed = inspect_lora_frame(&valid)?;
        assert!(parsed.occupancy_detected);
        assert_eq!(parsed.dev_addr_hex.as_deref(), Some("01020304"));
        assert_eq!(parsed.fcnt, Some(7));

        let unknown = [0xff, 0x01, 0x02, 0x03];
        let raw_only = inspect_lora_frame(&unknown)?;
        assert!(raw_only.occupancy_detected);
        assert!(raw_only.decoded_identity.is_none());
        assert_eq!(raw_only.mtype_label, "unknown_or_proprietary");
        Ok(())
    }

    #[test]
    fn blc1_rfi_counterexample_classifies_off_source_leak_and_mismatch() -> Result<()> {
        let on = SignalCadenceSample {
            label: "blc1-on".to_owned(),
            center_freq_hz: 982_002_000,
            drift_hz_per_s_milli: -90,
            relative_power_milli_db: -85_000,
            noise_floor_milli_db: -100_000,
            duration_ms: 1_800_000,
        };
        let off_rfi = SignalCadenceSample {
            label: "blc1-off".to_owned(),
            relative_power_milli_db: -91_000,
            ..on.clone()
        };
        assert_eq!(
            rfi_cadence_check(&on, &off_rfi)?.verdict,
            RfiVerdict::LikelyTerrestrialRfi
        );

        let mismatched = SignalCadenceSample {
            duration_ms: 100_000,
            ..off_rfi
        };
        assert_eq!(
            rfi_cadence_check(&on, &mismatched)?.verdict,
            RfiVerdict::Inconclusive
        );
        Ok(())
    }
}

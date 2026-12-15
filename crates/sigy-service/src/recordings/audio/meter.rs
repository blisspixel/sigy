//! Operation 37 metered PCM activity streams.
//!
//! Computes exact bounded RMS and peak activity frames directly from actual decoded
//! interleaved little-endian `f32` PCM samples. When playback is silent, paused, stopped,
//! or disconnected, [`MeterFrame::silent`] reports `active = false` and zero levels;
//! meters never fabricate motion or waveform activity without measured PCM samples.

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::{Error, Result};

/// Target metering integration window in milliseconds (20 updates per second at steady PCM).
pub const DEFAULT_WINDOW_MS: u32 = 50;

/// Scale factor for exact integer milli-units (`1000` == `0 dBFS` full scale).
pub const FULL_SCALE_MILLI: u16 = 1000;

/// One bounded measured PCM activity frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeterFrame {
    /// Monotonic frame sequence within one publisher lifetime (`0` before any audio).
    pub sequence: u64,
    /// True only while measured PCM frames are actively flowing; false on idle/stop.
    pub active: bool,
    /// Sample rate of the measured PCM stream (`0` when inactive).
    pub sample_rate_hz: u32,
    /// Channel count (`1` = mono, `2` = stereo, `0` when inactive).
    pub channels: u16,
    /// Number of audio frames integrated into this measurement window.
    pub frames_measured: u64,
    /// Combined RMS amplitude in `[0, 1000]` milli-units (`1000` == full scale `1.0`).
    pub rms_milli: u16,
    /// Combined peak amplitude in `[0, 1000]` milli-units (`1000` == full scale `1.0`).
    pub peak_milli: u16,
    /// Left (or mono) channel RMS amplitude in `[0, 1000]` milli-units.
    pub left_rms_milli: u16,
    /// Right (or mono copy) channel RMS amplitude in `[0, 1000]` milli-units.
    pub right_rms_milli: u16,
    /// Left (or mono) channel peak amplitude in `[0, 1000]` milli-units.
    pub left_peak_milli: u16,
    /// Right (or mono copy) channel peak amplitude in `[0, 1000]` milli-units.
    pub right_peak_milli: u16,
    /// Samples in this window whose absolute magnitude strictly exceeded `1.0`.
    pub clipped_samples: u64,
}

impl MeterFrame {
    /// Honest inactive zero-level frame emitted before playback starts and after stop/disconnect.
    #[must_use]
    pub const fn silent(sequence: u64) -> Self {
        Self {
            sequence,
            active: false,
            sample_rate_hz: 0,
            channels: 0,
            frames_measured: 0,
            rms_milli: 0,
            peak_milli: 0,
            left_rms_milli: 0,
            right_rms_milli: 0,
            left_peak_milli: 0,
            right_peak_milli: 0,
            clipped_samples: 0,
        }
    }
}

/// Non-blocking bounded latest-frame channel between an audio playback loop and UI observers.
///
/// Audio playback never waits on a slow UI: [`MeterPublisher::publish`] overwrites the latest
/// watch slot in O(1), and dropping [`MeterPublisher`] immediately publishes an inactive
/// [`MeterFrame::silent`] so no UI can display frozen bars after stop or disconnect.
#[derive(Debug)]
pub struct MeterChannel;

impl MeterChannel {
    /// Create a paired non-blocking publisher and subscriber initialized to silent (`active = false`).
    #[must_use]
    pub fn pair() -> (MeterPublisher, MeterSubscriber) {
        let (tx, rx) = watch::channel(MeterFrame::silent(0));
        (
            MeterPublisher {
                tx,
                next_sequence: 1,
                closed: false,
            },
            MeterSubscriber { rx },
        )
    }
}

/// Producer end of a bounded non-blocking PCM meter channel.
#[derive(Debug)]
pub struct MeterPublisher {
    tx: watch::Sender<MeterFrame>,
    next_sequence: u64,
    closed: bool,
}

impl MeterPublisher {
    /// Publish one measured PCM frame without ever blocking the caller.
    pub fn publish(&mut self, mut frame: MeterFrame) {
        if self.closed {
            return;
        }
        frame.sequence = self.next_sequence;
        self.next_sequence = self.next_sequence.saturating_add(1);
        let _ = self.tx.send_replace(frame);
    }

    /// Explicitly transition the meter to inactive silence (e.g., on pause, stop, or EOF).
    pub fn mark_inactive(&mut self) {
        if self.closed {
            return;
        }
        let seq = self.next_sequence;
        self.next_sequence = self.next_sequence.saturating_add(1);
        let _ = self.tx.send_replace(MeterFrame::silent(seq));
    }

    /// Close the publisher cleanly, emitting one final inactive silent frame.
    pub fn finish(mut self) {
        self.mark_inactive();
        self.closed = true;
    }

    /// Clone a new independent non-blocking subscriber observing this same stream.
    #[must_use]
    pub fn subscribe(&self) -> MeterSubscriber {
        MeterSubscriber {
            rx: self.tx.subscribe(),
        }
    }
}

impl Drop for MeterPublisher {
    fn drop(&mut self) {
        if !self.closed {
            self.mark_inactive();
            self.closed = true;
        }
    }
}

/// Consumer end of a bounded non-blocking PCM meter channel.
#[derive(Debug, Clone)]
pub struct MeterSubscriber {
    rx: watch::Receiver<MeterFrame>,
}

impl MeterSubscriber {
    /// Read the latest measured frame without blocking.
    #[must_use]
    pub fn latest(&self) -> MeterFrame {
        *self.rx.borrow()
    }

    /// Wait for the next updated frame, returning `None` if the publisher dropped.
    pub async fn next_frame(&mut self) -> Option<MeterFrame> {
        self.rx.changed().await.ok()?;
        Some(*self.rx.borrow_and_update())
    }
}

/// Exact streaming RMS/peak meter over interleaved little-endian `f32` mono or stereo PCM.
#[derive(Debug)]
pub struct PcmMeter {
    rate_hz: u32,
    channels: u16,
    window_frames: u32,
    frames_in_window: u32,
    left_sum_sq: f64,
    right_sum_sq: f64,
    left_peak: f64,
    right_peak: f64,
    clipped_samples: u64,
    sequence: u64,
}

impl PcmMeter {
    /// Construct a validated PCM meter for one negotiated stream format.
    ///
    /// # Errors
    /// Rejects unsupported sample rates (`< 8000` or `> 192000`), channel counts outside `1..=2`,
    /// or a zero metering window.
    pub fn new(rate_hz: u32, channels: u16, window_ms: u32) -> Result<Self> {
        if !(8_000..=192_000).contains(&rate_hz)
            || !(1..=2).contains(&channels)
            || window_ms == 0
            || window_ms > 5_000
        {
            return Err(Error::Acquisition("unsupported PCM meter format"));
        }
        let window_frames = u32::try_from(u64::from(rate_hz) * u64::from(window_ms) / 1_000)
            .map_err(|_| Error::Acquisition("PCM meter window overflow"))?
            .max(1);
        Ok(Self {
            rate_hz,
            channels,
            window_frames,
            frames_in_window: 0,
            left_sum_sq: 0.0,
            right_sum_sq: 0.0,
            left_peak: 0.0,
            right_peak: 0.0,
            clipped_samples: 0,
            sequence: 0,
        })
    }

    /// Feed frame-aligned interleaved little-endian `f32` PCM bytes and emit completed windows.
    ///
    /// # Errors
    /// Rejects misaligned buffers or non-finite (`NaN`/`Inf`) samples without fabricating output.
    pub fn ingest(
        &mut self,
        pcm_le_bytes: &[u8],
        mut on_frame: impl FnMut(MeterFrame),
    ) -> Result<()> {
        let frame_bytes = usize::from(self.channels) * 4;
        if !pcm_le_bytes.len().is_multiple_of(frame_bytes) {
            return Err(Error::Acquisition(
                "PCM meter received unaligned frame bytes",
            ));
        }
        if self.channels == 1 {
            for sample_bytes in pcm_le_bytes.as_chunks::<4>().0 {
                let value = f64::from(f32::from_le_bytes(*sample_bytes));
                if !value.is_finite() {
                    return Err(Error::Acquisition("PCM meter received non-finite sample"));
                }
                let abs = value.abs();
                if abs > 1.0 {
                    self.clipped_samples = self.clipped_samples.saturating_add(1);
                }
                self.left_sum_sq += value * value;
                self.right_sum_sq += value * value;
                if abs > self.left_peak {
                    self.left_peak = abs;
                    self.right_peak = abs;
                }
                self.frames_in_window = self.frames_in_window.saturating_add(1);
                if self.frames_in_window >= self.window_frames {
                    on_frame(self.emit_window());
                }
            }
        } else {
            for frame in pcm_le_bytes.as_chunks::<8>().0 {
                let left = f64::from(f32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]));
                let right = f64::from(f32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]));
                if !left.is_finite() || !right.is_finite() {
                    return Err(Error::Acquisition("PCM meter received non-finite sample"));
                }
                let abs_l = left.abs();
                let abs_r = right.abs();
                if abs_l > 1.0 {
                    self.clipped_samples = self.clipped_samples.saturating_add(1);
                }
                if abs_r > 1.0 {
                    self.clipped_samples = self.clipped_samples.saturating_add(1);
                }
                self.left_sum_sq += left * left;
                self.right_sum_sq += right * right;
                if abs_l > self.left_peak {
                    self.left_peak = abs_l;
                }
                if abs_r > self.right_peak {
                    self.right_peak = abs_r;
                }
                self.frames_in_window = self.frames_in_window.saturating_add(1);
                if self.frames_in_window >= self.window_frames {
                    on_frame(self.emit_window());
                }
            }
        }
        Ok(())
    }

    /// Flush any partial trailing window at end-of-stream. Returns `None` if zero frames remain.
    #[must_use]
    pub fn flush(&mut self) -> Option<MeterFrame> {
        if self.frames_in_window == 0 {
            return None;
        }
        Some(self.emit_window())
    }

    fn emit_window(&mut self) -> MeterFrame {
        let frames = self.frames_in_window;
        let denom = f64::from(frames);
        let left_rms = (self.left_sum_sq / denom).sqrt();
        let right_rms = (self.right_sum_sq / denom).sqrt();
        let combined_rms = ((self.left_sum_sq + self.right_sum_sq) / (2.0 * denom)).sqrt();
        let combined_peak = self.left_peak.max(self.right_peak);
        self.sequence = self.sequence.saturating_add(1);
        let frame = MeterFrame {
            sequence: self.sequence,
            active: true,
            sample_rate_hz: self.rate_hz,
            channels: self.channels,
            frames_measured: u64::from(frames),
            rms_milli: clamp_milli(combined_rms),
            peak_milli: clamp_milli(combined_peak),
            left_rms_milli: clamp_milli(left_rms),
            right_rms_milli: clamp_milli(right_rms),
            left_peak_milli: clamp_milli(self.left_peak),
            right_peak_milli: clamp_milli(self.right_peak),
            clipped_samples: self.clipped_samples,
        };
        self.frames_in_window = 0;
        self.left_sum_sq = 0.0;
        self.right_sum_sq = 0.0;
        self.left_peak = 0.0;
        self.right_peak = 0.0;
        self.clipped_samples = 0;
        frame
    }
}

fn clamp_milli(amplitude: f64) -> u16 {
    if !amplitude.is_finite() || amplitude <= 0.0 {
        return 0;
    }
    let target = amplitude.min(1.0) * f64::from(FULL_SCALE_MILLI);
    let mut lo = 0_u16;
    let mut hi = FULL_SCALE_MILLI;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if f64::from(mid) - 0.5 <= target {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn stereo_dc_and_clipping_produce_exact_milli_levels() -> TestResult {
        let mut meter = PcmMeter::new(48_000, 2, 10)?;
        // 10 ms @ 48 kHz = 480 frames. Left = 0.5, Right = -1.25 (clips every frame).
        let mut pcm = Vec::with_capacity(480 * 8);
        for _ in 0..480 {
            pcm.extend_from_slice(&0.5_f32.to_le_bytes());
            pcm.extend_from_slice(&(-1.25_f32).to_le_bytes());
        }
        let mut emitted = Vec::new();
        meter.ingest(&pcm, |frame| emitted.push(frame))?;
        assert_eq!(emitted.len(), 1);
        let frame = emitted[0];
        assert!(frame.active);
        assert_eq!(frame.frames_measured, 480);
        assert_eq!(frame.left_rms_milli, 500);
        assert_eq!(frame.left_peak_milli, 500);
        assert_eq!(frame.right_rms_milli, 1000);
        assert_eq!(frame.right_peak_milli, 1000);
        assert_eq!(frame.peak_milli, 1000);
        assert_eq!(frame.clipped_samples, 480);
        assert!(meter.flush().is_none());
        Ok(())
    }

    #[test]
    fn mono_silence_and_partial_flush_never_fabricate_energy() -> TestResult {
        let mut meter = PcmMeter::new(16_000, 1, 50)?;
        let pcm = vec![0_u8; 100 * 4];
        let mut emitted = Vec::new();
        meter.ingest(&pcm, |frame| emitted.push(frame))?;
        assert_eq!(emitted, Vec::new());
        let flushed = meter.flush().ok_or("expected partial flush")?;
        assert!(flushed.active);
        assert_eq!(flushed.frames_measured, 100);
        assert_eq!(flushed.rms_milli, 0);
        assert_eq!(flushed.peak_milli, 0);
        assert_eq!(flushed.clipped_samples, 0);
        Ok(())
    }

    #[test]
    fn meter_rejects_bad_profiles_misaligned_bytes_and_non_finite_samples() -> TestResult {
        assert!(PcmMeter::new(4_000, 2, 50).is_err());
        assert!(PcmMeter::new(48_000, 3, 50).is_err());
        assert!(PcmMeter::new(48_000, 2, 0).is_err());

        let mut mono = PcmMeter::new(48_000, 1, 50)?;
        assert!(mono.ingest(&[0, 0, 0], |_| {}).is_err());
        assert!(mono.ingest(&f32::NAN.to_le_bytes(), |_| {}).is_err());
        assert!(mono.ingest(&f32::INFINITY.to_le_bytes(), |_| {}).is_err());

        let mut stereo = PcmMeter::new(48_000, 2, 50)?;
        let mut bad = Vec::new();
        bad.extend_from_slice(&0.25_f32.to_le_bytes());
        bad.extend_from_slice(&f32::NEG_INFINITY.to_le_bytes());
        assert!(stereo.ingest(&bad, |_| {}).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn meter_channel_coalesces_without_blocking_and_zeros_on_drop() -> TestResult {
        let (mut publisher, mut subscriber) = MeterChannel::pair();
        assert!(!subscriber.latest().active);
        assert_eq!(subscriber.latest().rms_milli, 0);

        // Publish 100 frames without reading; must never block and subscriber sees latest.
        for idx in 1..=100_u16 {
            publisher.publish(MeterFrame {
                sequence: 0,
                active: true,
                sample_rate_hz: 48_000,
                channels: 2,
                frames_measured: 2400,
                rms_milli: idx * 5,
                peak_milli: idx * 8,
                left_rms_milli: idx * 5,
                right_rms_milli: idx * 5,
                left_peak_milli: idx * 8,
                right_peak_milli: idx * 8,
                clipped_samples: 0,
            });
        }
        let seen = subscriber.next_frame().await.ok_or("missing meter frame")?;
        assert!(seen.active);
        assert_eq!(seen.sequence, 100);
        assert_eq!(seen.rms_milli, 500);

        // Dropping publisher immediately resets observer state to inactive silence.
        drop(publisher);
        let ended = subscriber
            .next_frame()
            .await
            .ok_or("missing silence frame")?;
        assert!(!ended.active);
        assert_eq!(ended.rms_milli, 0);
        assert_eq!(ended.peak_milli, 0);
        assert!(subscriber.next_frame().await.is_none());
        Ok(())
    }
}
